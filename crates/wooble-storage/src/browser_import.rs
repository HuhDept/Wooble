//! Auto-discovery and direct import of bookmarks and history from Chromium-family browsers
//! (Google Chrome, Microsoft Edge, Brave, Vivaldi, Opera, Chromium).
//!
//! Works safely even while Chrome/Edge is currently running by copying the locked `History`
//! SQLite database (plus any `-wal`/`-journal` sidecars) to an isolated temporary snapshot
//! before reading.

use std::fs::File;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::config::DbConfig;
use rusqlite::limits::Limit;
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use serde_json::Value;

use crate::Result;

/// WebKit/Chrome timestamp epoch offset: seconds between 1601-01-01 and 1970-01-01.
const WEBKIT_TO_UNIX_EPOCH_SECS: i64 = 11_644_473_600;
const MAX_HISTORY_DB_BYTES: u64 = 256 * 1024 * 1024;
const MAX_BOOKMARKS_FILE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_PREFERENCES_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_IMPORTED_VISIT_COUNT: i64 = 1_000_000_000;
const HISTORY_IMPORT_TIMEOUT: Duration = Duration::from_secs(10);
const HISTORY_IMPORT_PROGRESS_OPS: i32 = 10_000;
const HISTORY_IMPORT_MAX_TICKS: u64 = 10_000;
const HISTORY_SQLITE_MAX_LENGTH: i32 = 4 * 1024 * 1024;

/// A locally detected Chromium-family browser profile directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedBrowserProfile {
    pub browser_name: String,
    pub profile_name: String,
    pub path: PathBuf,
    pub has_bookmarks: bool,
    pub has_history: bool,
}

impl DetectedBrowserProfile {
    pub fn display_label(&self) -> String {
        if self.profile_name.eq_ignore_ascii_case("Default") || self.profile_name.is_empty() {
            self.browser_name.clone()
        } else {
            format!("{} ({})", self.browser_name, self.profile_name)
        }
    }
}

/// Counts imported during a single Chromium profile migration.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChromiumImportSummary {
    pub bookmarks_imported: usize,
    pub history_imported: usize,
}

/// Discover installed Chromium-family browser profiles on the current machine.
pub fn detect_chromium_profiles() -> Vec<DetectedBrowserProfile> {
    let mut roots: Vec<(&'static str, PathBuf)> = Vec::new();

    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            let base = PathBuf::from(local);
            roots.push(("Google Chrome", base.join("Google\\Chrome\\User Data")));
            roots.push(("Microsoft Edge", base.join("Microsoft\\Edge\\User Data")));
            roots.push((
                "Brave",
                base.join("BraveSoftware\\Brave-Browser\\User Data"),
            ));
            roots.push(("Vivaldi", base.join("Vivaldi\\User Data")));
            roots.push(("Chromium", base.join("Chromium\\User Data")));
            roots.push(("Yandex Browser", base.join("Yandex\\YandexBrowser\\User Data")));
        }
        if let Some(roaming) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            let base = PathBuf::from(roaming);
            roots.push(("Opera", base.join("Opera Software\\Opera Stable")));
            roots.push(("Opera GX", base.join("Opera Software\\Opera GX Stable")));
        }
    }

    #[cfg(not(windows))]
    {
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            let h = PathBuf::from(home);
            roots.push(("Google Chrome", h.join(".config/google-chrome")));
            roots.push(("Chromium", h.join(".config/chromium")));
            roots.push(("Brave", h.join(".config/BraveSoftware/Brave-Browser")));
            roots.push(("Microsoft Edge", h.join(".config/microsoft-edge")));
            roots.push(("Vivaldi", h.join(".config/vivaldi")));
        }
    }

    let mut profiles = Vec::new();
    for (browser_name, root) in roots {
        if !root.is_dir() {
            continue;
        }
        // Opera stores `Bookmarks`/`History` directly inside `Opera Stable`.
        if let Some(found) = inspect_profile_dir(browser_name, "Default", &root) {
            profiles.push(found);
            continue;
        }
        if let Some(found) = inspect_profile_dir(browser_name, "Default", &root.join("Default")) {
            profiles.push(found);
        }
        if let Ok(entries) = std::fs::read_dir(&root) {
            let mut subdirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_dir()
                        && p.file_name()
                            .and_then(|n| n.to_str())
                            .is_some_and(|name| name.starts_with("Profile "))
                })
                .collect();
            subdirs.sort();
            for dir in subdirs {
                let fallback = dir
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("Profile")
                    .to_string();
                let friendly = read_profile_display_name(&dir).unwrap_or(fallback);
                if let Some(found) = inspect_profile_dir(browser_name, &friendly, &dir) {
                    profiles.push(found);
                }
            }
        }
    }
    profiles
}

fn inspect_profile_dir(
    browser_name: &str,
    profile_name: &str,
    dir: &Path,
) -> Option<DetectedBrowserProfile> {
    if !dir.is_dir() {
        return None;
    }
    let has_bookmarks = dir.join("Bookmarks").is_file();
    let has_history = dir.join("History").is_file();
    if !has_bookmarks && !has_history {
        return None;
    }
    Some(DetectedBrowserProfile {
        browser_name: browser_name.to_string(),
        profile_name: profile_name.to_string(),
        path: dir.to_path_buf(),
        has_bookmarks,
        has_history,
    })
}

fn read_to_string_limited(path: &Path, max_bytes: u64) -> Result<String> {
    let file = File::open(path)?;
    if file.metadata()?.len() > max_bytes {
        return Err(format!("File {} exceeds maximum allowed size", path.display()).into());
    }
    let mut text = String::new();
    file.take(max_bytes + 1).read_to_string(&mut text)?;
    if text.len() as u64 > max_bytes {
        return Err(format!("File {} exceeds maximum allowed size", path.display()).into());
    }
    Ok(text)
}

fn copy_file_limited(src: &Path, dst: &Path, max_bytes: u64) -> Result<()> {
    let src_file = File::open(src)?;
    if src_file.metadata()?.len() > max_bytes {
        return Err(format!("File {} exceeds maximum allowed size", src.display()).into());
    }
    let mut dst_file = File::create(dst)?;
    let copied = io::copy(&mut src_file.take(max_bytes + 1), &mut dst_file)?;
    if copied > max_bytes {
        return Err(format!("File {} exceeds maximum allowed size", src.display()).into());
    }
    Ok(())
}

fn read_profile_display_name(profile_dir: &Path) -> Option<String> {
    let text = read_to_string_limited(&profile_dir.join("Preferences"), MAX_PREFERENCES_FILE_BYTES).ok()?;
    let json: Value = serde_json::from_str(&text).ok()?;
    let name = json
        .get("profile")
        .and_then(|p| p.get("name"))
        .and_then(Value::as_str)?
        .trim();
    if name.is_empty() {
        None
    } else {
        Some(name.to_string())
    }
}

/// Import bookmarks and/or history from a Chromium profile directory into Wooble's SQLite DB.
pub(super) fn import_chromium_profile(
    db: &mut Connection,
    profile_dir: &Path,
    import_bookmarks: bool,
    import_history: bool,
) -> Result<ChromiumImportSummary> {
    if !import_bookmarks && !import_history {
        return Ok(ChromiumImportSummary::default());
    }

    let bookmarks_file = import_bookmarks
        .then(|| profile_dir.join("Bookmarks"))
        .filter(|path| path.is_file());
    let history_file = import_history
        .then(|| profile_dir.join("History"))
        .filter(|path| path.is_file());

    if bookmarks_file.is_none() && history_file.is_none() {
        return Err(format!(
            "No requested Chrome/Edge Bookmarks or History files found in {}",
            profile_dir.display()
        )
        .into());
    }

    // Parse both sources before opening a write transaction on Wooble's database so a failure
    // partway through (e.g. corrupt History DB) never commits partial bookmark changes.
    let bookmarks = match bookmarks_file {
        Some(path) => read_chromium_bookmarks(&path)?,
        None => Vec::new(),
    };
    let history = match history_file {
        Some(path) => read_chromium_history(&path)?,
        None => Vec::new(),
    };

    if bookmarks.is_empty() && history.is_empty() {
        return Ok(ChromiumImportSummary::default());
    }

    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for (url, title, folder) in &bookmarks {
        tx.execute(
            "INSERT INTO bookmarks(url, title, folder, tags) VALUES (?1, ?2, ?3, '')
             ON CONFLICT(url) DO UPDATE SET
               title = CASE WHEN length(excluded.title) > 0 THEN excluded.title ELSE bookmarks.title END,
               folder = CASE WHEN length(bookmarks.folder) = 0 THEN excluded.folder ELSE bookmarks.folder END",
            params![url, title, folder],
        )?;
    }
    for (url, title, visits, last_visited) in &history {
        tx.execute(
            "INSERT INTO history (url, title, visit_count, last_visited)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(url) DO UPDATE SET
               title = CASE WHEN excluded.last_visited >= history.last_visited AND length(excluded.title) > 0
                       THEN excluded.title ELSE history.title END,
               visit_count = MAX(history.visit_count, excluded.visit_count),
               last_visited = MAX(history.last_visited, excluded.last_visited)",
            params![url, title, visits, last_visited],
        )?;
    }
    tx.commit()?;

    Ok(ChromiumImportSummary {
        bookmarks_imported: bookmarks.len(),
        history_imported: history.len(),
    })
}

fn read_chromium_bookmarks(bookmarks_file: &Path) -> Result<Vec<(String, String, String)>> {
    let text = read_to_string_limited(bookmarks_file, MAX_BOOKMARKS_FILE_BYTES)?;
    let root: Value = serde_json::from_str(&text)?;
    let mut collected = Vec::new();
    if let Some(roots) = root.get("roots").and_then(Value::as_object) {
        for (key, node) in roots {
            let root_folder = match key.as_str() {
                "bookmark_bar" => "Bookmarks Bar",
                "other" => "Other Bookmarks",
                "synced" => "Mobile Bookmarks",
                other => other,
            };
            collect_bookmark_nodes(node, root_folder, &mut collected);
        }
    }
    Ok(collected)
}

fn collect_bookmark_nodes(node: &Value, folder_path: &str, out: &mut Vec<(String, String, String)>) {
    let node_type = node.get("type").and_then(Value::as_str).unwrap_or("");
    if node_type == "url" {
        if let Some(raw_url) = node.get("url").and_then(Value::as_str)
            && url::Url::parse(raw_url).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
        {
            let title = node
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(raw_url);
            out.push((
                raw_url.to_string(),
                title.to_string(),
                folder_path.to_string(),
            ));
        }
        return;
    }

    if let Some(children) = node.get("children").and_then(Value::as_array) {
        let next_folder = if node_type == "folder" {
            let name = node
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if name.is_empty()
                || name.eq_ignore_ascii_case(folder_path)
                || (folder_path == "Bookmarks Bar"
                    && matches!(name, "Bookmarks bar" | "Favorites bar" | "Панель закладок"))
                || (folder_path == "Other Bookmarks"
                    && matches!(name, "Other bookmarks" | "Other favorites" | "Другие закладки"))
                || (folder_path == "Mobile Bookmarks"
                    && matches!(name, "Mobile bookmarks" | "Mobile favorites" | "Мобильные закладки"))
            {
                folder_path.to_string()
            } else if folder_path.is_empty() {
                name.to_string()
            } else {
                format!("{folder_path}/{name}")
            }
        } else {
            folder_path.to_string()
        };
        for child in children {
            collect_bookmark_nodes(child, &next_folder, out);
        }
    }
}

fn read_chromium_history(history_file: &Path) -> Result<Vec<(String, String, i64, i64)>> {
    read_chromium_history_in(history_file, &std::env::temp_dir())
}

fn read_chromium_history_in(
    history_file: &Path,
    temp_root: &Path,
) -> Result<Vec<(String, String, i64, i64)>> {
    // Copy to an exclusive, unpredictable temp directory cleaned up on Drop even on panic/error.
    let temp_dir = tempfile::Builder::new()
        .prefix("wooble-chrome-import-")
        .tempdir_in(temp_root)?;
    let snapshot = temp_dir.path().join("History");
    copy_file_limited(history_file, &snapshot, MAX_HISTORY_DB_BYTES)?;

    for suffix in ["-wal", "-journal"] {
        let mut sidecar = history_file.as_os_str().to_os_string();
        sidecar.push(suffix);
        let sidecar_path = PathBuf::from(sidecar);
        let mut dst = snapshot.as_os_str().to_os_string();
        dst.push(suffix);
        match File::open(&sidecar_path) {
            Ok(src_file) => {
                if src_file.metadata()?.len() > MAX_HISTORY_DB_BYTES {
                    return Err(format!(
                        "Sidecar file {} exceeds maximum allowed size",
                        sidecar_path.display()
                    )
                    .into());
                }
                let mut dst_file = File::create(PathBuf::from(dst))?;
                let copied = io::copy(&mut src_file.take(MAX_HISTORY_DB_BYTES + 1), &mut dst_file)?;
                if copied > MAX_HISTORY_DB_BYTES {
                    return Err(format!(
                        "Sidecar file {} exceeds maximum allowed size",
                        sidecar_path.display()
                    )
                    .into());
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }

    // Open read-write on our private snapshot so hot rollback journals can recover cleanly,
    // then lock down the connection before querying the untrusted database.
    let src = Connection::open_with_flags(
        &snapshot,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    src.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    src.set_limit(Limit::SQLITE_LIMIT_LENGTH, HISTORY_SQLITE_MAX_LENGTH)?;
    src.execute_batch("PRAGMA trusted_schema = OFF;")?;

    let deadline = Instant::now() + HISTORY_IMPORT_TIMEOUT;
    let mut ticks = 0u64;
    src.progress_handler(
        HISTORY_IMPORT_PROGRESS_OPS,
        Some(move || {
            ticks = ticks.saturating_add(1);
            ticks > HISTORY_IMPORT_MAX_TICKS || Instant::now() >= deadline
        }),
    )?;

    // Trigger any pending hot-journal recovery on our private copy before enabling query_only.
    let _: i64 = src.query_row("PRAGMA schema_version", [], |row| row.get(0))?;
    src.execute_batch("PRAGMA query_only = ON;")?;

    let mut stmt = src.prepare(
        "SELECT url, title, visit_count, last_visit_time
         FROM urls
         WHERE hidden = 0 AND visit_count > 0
         ORDER BY last_visit_time DESC
         LIMIT 25000",
    )?;
    let rows = stmt.query_map([], |row| {
        let url: Option<String> = row.get(0)?;
        let title: String = row.get::<_, Option<String>>(1)?.unwrap_or_default();
        let visit_count: i64 = row.get::<_, i64>(2)?.clamp(1, MAX_IMPORTED_VISIT_COUNT);
        let webkit_us: i64 = row.get(3)?;
        Ok((url, title, visit_count, webkit_time_to_unix_secs(webkit_us)))
    })?;

    let mut entries = Vec::new();
    for item in rows {
        let (raw_url, title, visits, unix_ts) = item?;
        if let Some(raw_url) = raw_url
            && url::Url::parse(&raw_url).is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
        {
            let clean_title = if title.trim().is_empty() {
                raw_url.clone()
            } else {
                title
            };
            entries.push((raw_url, clean_title, visits, unix_ts));
        }
    }
    drop(stmt);
    drop(src);
    Ok(entries)
}

/// Convert Chrome/WebKit timestamp (microseconds since 1601-01-01 UTC) to Unix seconds.
pub(crate) fn webkit_time_to_unix_secs(webkit_micros: i64) -> i64 {
    if webkit_micros <= 0 {
        return 0;
    }
    let unix = (webkit_micros / 1_000_000) - WEBKIT_TO_UNIX_EPOCH_SECS;
    unix.max(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Storage;

    fn webkit_ts(unix_secs: i64) -> i64 {
        (unix_secs + WEBKIT_TO_UNIX_EPOCH_SECS) * 1_000_000
    }

    #[test]
    fn recursive_cte_urls_view_aborts_instead_of_hanging_and_cleans_temp_dir() {
        let dir = tempfile::tempdir().unwrap();
        let chrome_profile = dir.path().join("Default");
        std::fs::create_dir_all(&chrome_profile).unwrap();

        let history_path = chrome_profile.join("History");
        let src = Connection::open(&history_path).unwrap();
        src.execute_batch(
            "CREATE VIEW urls AS
             WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r)
             SELECT 'https://loop.test/' || n AS url,
                    'Loop' AS title,
                    1 AS visit_count,
                    13411785600000000 AS last_visit_time,
                    0 AS hidden
             FROM r;",
        )
        .unwrap();
        drop(src);

        let wooble_db = dir.path().join("profile.sqlite3");
        let (storage, _) = Storage::open(&wooble_db).unwrap();
        let result = storage
            .import_chromium_profile(chrome_profile, false, true)
            .recv_timeout(Duration::from_secs(15))
            .unwrap();
        assert!(result.is_err(), "expected interrupt error, got {result:?}");

        // Verify temporary snapshot directory is always removed on error.
        let scratch = dir.path().join("tmp");
        std::fs::create_dir_all(&scratch).unwrap();
        assert!(read_chromium_history_in(&history_path, &scratch).is_err());
        assert_eq!(std::fs::read_dir(&scratch).unwrap().count(), 0);
    }

    #[test]
    fn visit_count_i64_max_is_clamped_and_revisit_never_breaks_history_listing() {
        let dir = tempfile::tempdir().unwrap();
        let chrome_profile = dir.path().join("Default");
        std::fs::create_dir_all(&chrome_profile).unwrap();

        let history_path = chrome_profile.join("History");
        let src = Connection::open(&history_path).unwrap();
        src.execute_batch(
            "CREATE TABLE urls (
                id INTEGER PRIMARY KEY,
                url LONGVARCHAR,
                title LONGVARCHAR,
                visit_count INTEGER DEFAULT 0 NOT NULL,
                last_visit_time INTEGER NOT NULL,
                hidden INTEGER DEFAULT 0 NOT NULL
             );",
        )
        .unwrap();
        src.execute(
            "INSERT INTO urls (url, title, visit_count, last_visit_time, hidden)
             VALUES ('https://max.test/', 'Max Visits', ?1, ?2, 0)",
            params![i64::MAX, webkit_ts(1_767_225_600)],
        )
        .unwrap();
        drop(src);

        let wooble_db = dir.path().join("profile.sqlite3");
        let (storage, _) = Storage::open(&wooble_db).unwrap();
        let summary = storage
            .import_chromium_profile(chrome_profile, false, true)
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert_eq!(summary.history_imported, 1);

        storage.record_visit("https://max.test/".into(), "Max Visits".into());
        let rows = storage.list_history(String::new(), 10).recv().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].visit_count, MAX_IMPORTED_VISIT_COUNT + 1);
        drop(storage);

        // Even if an existing DB row already contains i64::MAX directly, revisiting must not promote it to REAL.
        Connection::open(&wooble_db)
            .unwrap()
            .execute(
                "UPDATE history SET visit_count = ?1 WHERE url = 'https://max.test/'",
                [i64::MAX],
            )
            .unwrap();
        let (storage, _) = Storage::open(&wooble_db).unwrap();
        storage.record_visit("https://max.test/".into(), "Max Visits Again".into());
        let rows = storage.list_history(String::new(), 10).recv().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].visit_count, i64::MAX);
    }

    #[test]
    fn imports_history_with_hot_rollback_journal_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let live_dir = dir.path().join("Live");
        let snapshot_profile = dir.path().join("SnapshotProfile");
        std::fs::create_dir_all(&live_dir).unwrap();
        std::fs::create_dir_all(&snapshot_profile).unwrap();

        let live_history = live_dir.join("History");
        let mut live_db = Connection::open(&live_history).unwrap();
        live_db
            .execute_batch(
                "PRAGMA journal_mode = DELETE;
                 CREATE TABLE urls (
                    id INTEGER PRIMARY KEY,
                    url LONGVARCHAR,
                    title LONGVARCHAR,
                    visit_count INTEGER DEFAULT 0 NOT NULL,
                    last_visit_time INTEGER NOT NULL,
                    hidden INTEGER DEFAULT 0 NOT NULL
                 );",
            )
            .unwrap();
        live_db
            .execute(
                "INSERT INTO urls (url, title, visit_count, last_visit_time, hidden)
                 VALUES ('https://committed.test/', 'Committed', 2, ?1, 0)",
                [webkit_ts(1_767_225_600)],
            )
            .unwrap();

        // Start a write transaction and flush dirty pages so a hot `-journal` file is created on disk.
        let tx = live_db.transaction().unwrap();
        for i in 0..200 {
            tx.execute(
                "INSERT INTO urls (url, title, visit_count, last_visit_time, hidden)
                 VALUES (?1, 'Uncommitted', 1, ?2, 0)",
                params![format!("https://uncommitted.test/{i}"), webkit_ts(1_767_225_700)],
            )
            .unwrap();
        }
        let live_journal = live_dir.join("History-journal");
        assert!(live_journal.is_file(), "expected hot rollback journal on disk");

        // Snapshot both History and its hot -journal before tx finishes, simulating a running browser.
        std::fs::copy(&live_history, snapshot_profile.join("History")).unwrap();
        std::fs::copy(&live_journal, snapshot_profile.join("History-journal")).unwrap();
        drop(tx);
        drop(live_db);

        let wooble_db = dir.path().join("profile.sqlite3");
        let (storage, _) = Storage::open(&wooble_db).unwrap();
        let summary = storage
            .import_chromium_profile(snapshot_profile, false, true)
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert_eq!(summary.history_imported, 1);

        let history = storage.list_history(String::new(), 50).recv().unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].url, "https://committed.test/");
    }

    #[test]
    fn missing_requested_file_errors_and_partial_failure_does_not_commit_bookmarks() {
        let dir = tempfile::tempdir().unwrap();
        let chrome_profile = dir.path().join("Default");
        std::fs::create_dir_all(&chrome_profile).unwrap();

        let bookmarks_json = r#"{
            "roots": {
                "synced": {
                    "type": "folder",
                    "name": "Мобильные закладки",
                    "children": [
                        { "type": "url", "name": "Mobile", "url": "https://mobile.test/" }
                    ]
                }
            }
        }"#;
        std::fs::write(chrome_profile.join("Bookmarks"), bookmarks_json).unwrap();

        let wooble_db = dir.path().join("profile.sqlite3");
        let (storage, _) = Storage::open(&wooble_db).unwrap();

        // History requested, only Bookmarks exists -> must return Err.
        let missing = storage
            .import_chromium_profile(chrome_profile.clone(), false, true)
            .recv()
            .unwrap();
        assert!(missing.is_err());

        // Corrupt History alongside valid Bookmarks -> whole call fails without committing bookmarks.
        std::fs::write(chrome_profile.join("History"), b"not a valid sqlite database").unwrap();
        let failed = storage
            .import_chromium_profile(chrome_profile.clone(), true, true)
            .recv()
            .unwrap();
        assert!(failed.is_err());
        assert!(storage.list_bookmarks(String::new()).recv().unwrap().is_empty());

        // Bookmarks-only succeeds and deduplicates Russian "Мобильные закладки".
        let summary = storage
            .import_chromium_profile(chrome_profile, true, false)
            .recv()
            .unwrap()
            .unwrap();
        assert_eq!(summary.bookmarks_imported, 1);
        let bookmarks = storage.list_bookmarks(String::new()).recv().unwrap();
        assert_eq!(bookmarks.len(), 1);
        assert_eq!(bookmarks[0].folder, "Mobile Bookmarks");
    }
}
