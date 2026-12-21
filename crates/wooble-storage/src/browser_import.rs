//! Auto-discovery and direct import of bookmarks and history from Chromium-family browsers
//! (Google Chrome, Microsoft Edge, Brave, Vivaldi, Opera, Chromium).
//!
//! Works safely even while Chrome/Edge is currently running by copying the locked `History`
//! SQLite database (plus any `-wal`/`-shm` sidecars) to a temporary snapshot before reading.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, params};
use serde_json::Value;

use crate::Result;

/// WebKit/Chrome timestamp epoch offset: seconds between 1601-01-01 and 1970-01-01.
const WEBKIT_TO_UNIX_EPOCH_SECS: i64 = 11_644_473_600;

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

fn read_profile_display_name(profile_dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(profile_dir.join("Preferences")).ok()?;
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
    let mut summary = ChromiumImportSummary::default();
    if import_bookmarks {
        let bookmarks_file = profile_dir.join("Bookmarks");
        if bookmarks_file.is_file() {
            summary.bookmarks_imported = import_chromium_bookmarks(db, &bookmarks_file)?;
        }
    }
    if import_history {
        let history_file = profile_dir.join("History");
        if history_file.is_file() {
            summary.history_imported = import_chromium_history(db, &history_file)?;
        }
    }
    if summary.bookmarks_imported == 0 && summary.history_imported == 0 {
        if !profile_dir.join("Bookmarks").is_file() && !profile_dir.join("History").is_file() {
            return Err(format!(
                "No Chrome/Edge Bookmarks or History files found in {}",
                profile_dir.display()
            )
            .into());
        }
    }
    Ok(summary)
}

fn import_chromium_bookmarks(db: &mut Connection, bookmarks_file: &Path) -> Result<usize> {
    let text = std::fs::read_to_string(bookmarks_file)?;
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
    if collected.is_empty() {
        return Ok(0);
    }
    let tx = db.transaction()?;
    for (url, title, folder) in &collected {
        tx.execute(
            "INSERT INTO bookmarks(url, title, folder, tags) VALUES (?1, ?2, ?3, '')
             ON CONFLICT(url) DO UPDATE SET
               title = CASE WHEN length(excluded.title) > 0 THEN excluded.title ELSE bookmarks.title END,
               folder = CASE WHEN length(bookmarks.folder) = 0 THEN excluded.folder ELSE bookmarks.folder END",
            params![url, title, folder],
        )?;
    }
    tx.commit()?;
    Ok(collected.len())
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

fn import_chromium_history(db: &mut Connection, history_file: &Path) -> Result<usize> {
    // Copy to an isolated temp file so we never fail when Chrome/Edge holds a write lock.
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let temp_dir = std::env::temp_dir().join(format!(
        "wooble-chrome-import-{}-{stamp}",
        std::process::id()
    ));
    std::fs::create_dir_all(&temp_dir)?;
    let snapshot = temp_dir.join("History");
    let copy_result = (|| -> Result<usize> {
        std::fs::copy(history_file, &snapshot)?;
        for suffix in ["-wal", "-shm"] {
            let mut sidecar = history_file.as_os_str().to_os_string();
            sidecar.push(suffix);
            let sidecar_path = PathBuf::from(sidecar);
            if sidecar_path.is_file() {
                let mut dst = snapshot.as_os_str().to_os_string();
                dst.push(suffix);
                let _ = std::fs::copy(&sidecar_path, PathBuf::from(dst));
            }
        }

        let src = Connection::open_with_flags(
            &snapshot,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        let mut stmt = src.prepare(
            "SELECT url, title, visit_count, last_visit_time
             FROM urls
             WHERE hidden = 0 AND visit_count > 0
             ORDER BY last_visit_time DESC
             LIMIT 25000",
        )?;
        let rows = stmt.query_map([], |row| {
            let url: String = row.get(0)?;
            let title: String = row.get::<_, Option<String>>(1)?.unwrap_or_default();
            let visit_count: i64 = row.get::<_, i64>(2)?.max(1);
            let webkit_us: i64 = row.get(3)?;
            Ok((url, title, visit_count, webkit_time_to_unix_secs(webkit_us)))
        })?;

        let mut entries = Vec::new();
        for item in rows {
            if let Ok((raw_url, title, visits, unix_ts)) = item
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

        if entries.is_empty() {
            return Ok(0);
        }

        let tx = db.transaction()?;
        for (url, title, visits, last_visited) in &entries {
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
        Ok(entries.len())
    })();

    let _ = std::fs::remove_dir_all(&temp_dir);
    copy_result
}

/// Convert Chrome/WebKit timestamp (microseconds since 1601-01-01 UTC) to Unix seconds.
pub(crate) fn webkit_time_to_unix_secs(webkit_micros: i64) -> i64 {
    if webkit_micros <= 0 {
        return 0;
    }
    let unix = (webkit_micros / 1_000_000) - WEBKIT_TO_UNIX_EPOCH_SECS;
    unix.max(0)
}
