//! SQLite persistence for the browser profile.

mod bookmarks;
mod browser_import;
mod logins;

pub use browser_import::{
    ChromiumImportSummary, DetectedBrowserProfile, detect_chromium_profiles,
};
pub use logins::Login;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const SESSION_DEBOUNCE: Duration = Duration::from_millis(500);
const MAX_SESSION_DEBOUNCE: Duration = Duration::from_millis(2500);
const MAX_LIKE_QUERY_CHARS: usize = 256;
const WAL_CHECKPOINT_RETRIES: usize = 5;
const WAL_CHECKPOINT_RETRY_DELAY: Duration = Duration::from_millis(25);
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Session {
    pub active_workspace: usize,
    pub primary: Option<u64>,
    pub split: Option<u64>,
    pub workspaces: Vec<SessionWorkspace>,
    pub tabs: Vec<SessionTab>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionWorkspace {
    pub id: usize,
    pub name: String,
    pub badge: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionTab {
    pub id: u64,
    pub workspace_id: usize,
    pub url: String,
    pub title: String,
    pub pinned: bool,
    pub js_enabled: bool,
    pub zoom_percent: u16,
    pub scroll_y: i32,
    pub history: Vec<String>,
    pub history_index: usize,
}

pub struct Storage {
    updates: Option<Sender<Command>>,
    worker: Option<JoinHandle<()>>,
}

#[derive(Debug, Clone)]
pub struct HistoryEntry {
    pub url: String,
    pub title: String,
    pub bookmarked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryRecord {
    pub url: String,
    pub title: String,
    pub visit_count: i64,
    pub last_visited: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookmarkRecord {
    pub url: String,
    pub title: String,
    pub folder: String,
    pub tags: String,
}

#[derive(Clone, Default)]
pub struct BookmarkDetails {
    pub folder: String,
    pub tags: String,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct SitePrefs {
    pub js_enabled: Option<bool>,
    pub zoom_percent: Option<u16>,
    pub keep_alive: bool,
}

pub struct Profile {
    pub session: Option<Session>,
    pub sites: HashMap<String, SitePrefs>,
    pub logins: Vec<Login>,
    /// Sites whose passwords are never offered to be saved.
    pub never_logins: Vec<String>,
}

enum Command {
    Save(Session),
    Visit {
        url: String,
        title: String,
    },
    Search {
        query: String,
        reply: Sender<Vec<HistoryEntry>>,
    },
    Bookmark {
        url: String,
        title: String,
        toggle: bool,
        reply: Sender<Option<BookmarkDetails>>,
    },
    EditBookmark {
        url: String,
        details: BookmarkDetails,
        reply: Sender<Option<BookmarkDetails>>,
    },
    SitePrefs {
        host: String,
        prefs: SitePrefs,
    },
    TransferBookmarks {
        path: PathBuf,
        import: bool,
        reply: Sender<std::result::Result<usize, String>>,
    },
    ListHistory {
        query: String,
        limit: usize,
        reply: Sender<Vec<HistoryRecord>>,
    },
    DeleteHistory {
        url: String,
    },
    ClearHistory,
    ListBookmarks {
        query: String,
        reply: Sender<Vec<BookmarkRecord>>,
    },
    DeleteBookmark {
        url: String,
    },
    SaveLogin {
        login: Login,
        password: String,
        reply: Sender<std::result::Result<(), String>>,
    },
    LoginPassword {
        login: Login,
        reply: Sender<Option<String>>,
    },
    DeleteLogin(Login),
    NeverSaveLogins {
        origin: String,
        never: bool,
    },
    ImportChromium {
        profile_dir: PathBuf,
        import_bookmarks: bool,
        import_history: bool,
        reply: Sender<std::result::Result<ChromiumImportSummary, String>>,
    },
}

pub fn database_path() -> PathBuf {
    if cfg!(windows) {
        if let Some(dir) = std::env::var_os("LOCALAPPDATA").filter(|dir| !dir.is_empty()) {
            return PathBuf::from(dir).join("Wooble").join("profile.sqlite3");
        }
    } else {
        if let Some(dir) = std::env::var_os("XDG_DATA_HOME").filter(|dir| !dir.is_empty()) {
            return PathBuf::from(dir).join("wooble").join("profile.sqlite3");
        }
        if let Some(dir) = std::env::var_os("HOME").filter(|dir| !dir.is_empty()) {
            return PathBuf::from(dir).join(".local/share/wooble/profile.sqlite3");
        }
    }
    PathBuf::from("profile.sqlite3")
}

impl Storage {
    pub fn open(path: &Path) -> Result<(Self, Profile)> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            create_profile_dir(parent)?;
        }
        prepare_database_file(path)?;
        let mut db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(2))?;
        db.execute_batch(
            "PRAGMA auto_vacuum = INCREMENTAL;
             PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA cache_size = -2000;
             PRAGMA secure_delete = ON;
             PRAGMA foreign_keys = ON;",
        )?;
        restrict_database_permissions(path)?;
        migrate(&mut db)?;
        let (session, sites, logins, never_logins) = {
            let tx = db.transaction_with_behavior(TransactionBehavior::Deferred)?;
            let session = load_session(&tx)?;
            let sites = load_site_prefs(&tx)?;
            let (logins, never_logins) = logins::list(&tx)?;
            tx.commit()?;
            (session, sites, logins, never_logins)
        };
        let (sender, receiver) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("wooble-storage".into())
            .spawn(move || write_sessions(db, receiver))?;
        Ok((
            Self {
                updates: Some(sender),
                worker: Some(worker),
            },
            Profile { session, sites, logins, never_logins },
        ))
    }

    pub fn save_session(&self, session: Session) {
        self.send(Command::Save(session));
    }

    pub fn record_visit(&self, url: String, title: String) {
        self.send(Command::Visit { url, title });
    }

    pub fn search_history(&self, query: String) -> Receiver<Vec<HistoryEntry>> {
        let (reply, results) = mpsc::channel();
        self.send(Command::Search { query, reply });
        results
    }

    pub fn bookmark(
        &self,
        url: String,
        title: String,
        toggle: bool,
    ) -> Receiver<Option<BookmarkDetails>> {
        let (reply, result) = mpsc::channel();
        self.send(Command::Bookmark {
            url,
            title,
            toggle,
            reply,
        });
        result
    }

    pub fn edit_bookmark(
        &self,
        url: String,
        details: BookmarkDetails,
    ) -> Receiver<Option<BookmarkDetails>> {
        let (reply, result) = mpsc::channel();
        self.send(Command::EditBookmark {
            url,
            details,
            reply,
        });
        result
    }

    pub fn save_site_prefs(&self, host: String, prefs: SitePrefs) {
        self.send(Command::SitePrefs { host, prefs });
    }

    pub fn transfer_bookmarks(
        &self,
        path: PathBuf,
        import: bool,
    ) -> Receiver<std::result::Result<usize, String>> {
        let (reply, result) = mpsc::channel();
        self.send(Command::TransferBookmarks {
            path,
            import,
            reply,
        });
        result
    }

    pub fn list_history(&self, query: String, limit: usize) -> Receiver<Vec<HistoryRecord>> {
        let (reply, result) = mpsc::channel();
        self.send(Command::ListHistory {
            query,
            limit,
            reply,
        });
        result
    }

    pub fn delete_history_entry(&self, url: String) {
        self.send(Command::DeleteHistory { url });
    }

    pub fn clear_history(&self) {
        self.send(Command::ClearHistory);
    }

    pub fn list_bookmarks(&self, query: String) -> Receiver<Vec<BookmarkRecord>> {
        let (reply, result) = mpsc::channel();
        self.send(Command::ListBookmarks { query, reply });
        result
    }

    pub fn delete_bookmark(&self, url: String) {
        self.send(Command::DeleteBookmark { url });
    }

    pub fn save_login(&self, login: Login, password: String) -> Receiver<std::result::Result<(), String>> {
        let (reply, result) = mpsc::channel();
        self.send(Command::SaveLogin { login, password, reply });
        result
    }

    pub fn login_password(&self, login: Login) -> Receiver<Option<String>> {
        let (reply, result) = mpsc::channel();
        self.send(Command::LoginPassword { login, reply });
        result
    }

    pub fn delete_login(&self, login: Login) {
        self.send(Command::DeleteLogin(login));
    }

    pub fn never_save_logins(&self, origin: String, never: bool) {
        self.send(Command::NeverSaveLogins { origin, never });
    }

    pub fn import_chromium_profile(
        &self,
        profile_dir: PathBuf,
        import_bookmarks: bool,
        import_history: bool,
    ) -> Receiver<std::result::Result<ChromiumImportSummary, String>> {
        let (reply, result) = mpsc::channel();
        self.send(Command::ImportChromium {
            profile_dir,
            import_bookmarks,
            import_history,
            reply,
        });
        result
    }

    fn send(&self, command: Command) {
        if let Some(updates) = &self.updates
            && let Err(error) = updates.send(command)
        {
            eprintln!("Wooble session writer stopped: {error}");
        }
    }
}

impl Drop for Storage {
    fn drop(&mut self) {
        self.updates.take();
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            eprintln!("Wooble session writer panicked");
        }
    }
}

fn create_profile_dir(parent: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(parent)
    }
}

fn prepare_database_file(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        let _ = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .open(path)?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn restrict_database_permissions(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let perms = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(path, perms.clone())?;
        for suffix in ["-wal", "-shm"] {
            let mut sidecar = path.as_os_str().to_os_string();
            sidecar.push(suffix);
            let sidecar_path = PathBuf::from(sidecar);
            if sidecar_path.exists() {
                let _ = std::fs::set_permissions(&sidecar_path, perms.clone());
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

fn load_site_prefs(db: &Connection) -> rusqlite::Result<HashMap<String, SitePrefs>> {
    db.prepare("SELECT host, js_enabled, zoom_percent, keep_alive FROM site_prefs")?
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                SitePrefs {
                    js_enabled: row.get(1)?,
                    zoom_percent: row.get(2)?,
                    keep_alive: row.get(3)?,
                },
            ))
        })?
        .collect()
}

fn migrate(db: &mut Connection) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version = tx.query_row("PRAGMA user_version", [], |row| row.get::<_, u32>(0))?;
    match version {
        0 => tx.execute_batch(
            "CREATE TABLE workspaces (
                 id INTEGER PRIMARY KEY, name TEXT NOT NULL, badge TEXT NOT NULL
             );
             CREATE TABLE session_tabs (
                 id INTEGER PRIMARY KEY,
                 workspace_id INTEGER NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
                 position INTEGER NOT NULL, url TEXT NOT NULL, title TEXT NOT NULL,
                 pinned INTEGER NOT NULL, js_enabled INTEGER NOT NULL, zoom_percent INTEGER NOT NULL
             );
             CREATE TABLE session_state (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 active_workspace INTEGER NOT NULL REFERENCES workspaces(id),
                 primary_tab INTEGER REFERENCES session_tabs(id),
                 split_tab INTEGER REFERENCES session_tabs(id)
             );
             PRAGMA user_version = 1;",
        )?,
        1..=7 => {}
        _ => return Err(format!("Unsupported Wooble database version {version}").into()),
    }
    if version < 2 {
        tx.execute_batch(
            "CREATE TABLE history (
                 id INTEGER PRIMARY KEY, url TEXT NOT NULL UNIQUE, title TEXT NOT NULL,
                 visit_count INTEGER NOT NULL, last_visited INTEGER NOT NULL
             );
             CREATE VIRTUAL TABLE history_fts USING fts5(url, title, content='history', content_rowid='id');
             CREATE TRIGGER history_insert AFTER INSERT ON history BEGIN
                 INSERT INTO history_fts(rowid, url, title) VALUES(new.id, new.url, new.title);
             END;
             CREATE TRIGGER history_title AFTER UPDATE OF title ON history
             WHEN old.title != new.title BEGIN
                 INSERT INTO history_fts(history_fts, rowid, url, title) VALUES('delete', old.id, old.url, old.title);
                 INSERT INTO history_fts(rowid, url, title) VALUES(new.id, new.url, new.title);
             END;
             CREATE TRIGGER history_delete AFTER DELETE ON history BEGIN
                 INSERT INTO history_fts(history_fts, rowid, url, title) VALUES('delete', old.id, old.url, old.title);
             END;
             PRAGMA user_version = 2;",
        )?;
    }
    if version < 3 {
        tx.execute_batch(
            "CREATE TABLE bookmarks (
                 id INTEGER PRIMARY KEY, url TEXT NOT NULL UNIQUE, title TEXT NOT NULL,
                 folder TEXT NOT NULL DEFAULT '', tags TEXT NOT NULL DEFAULT ''
             );
             CREATE VIRTUAL TABLE bookmarks_fts USING fts5(url, title, folder, tags, content='bookmarks', content_rowid='id');
             CREATE TRIGGER bookmarks_insert AFTER INSERT ON bookmarks BEGIN
                 INSERT INTO bookmarks_fts(rowid, url, title, folder, tags)
                 VALUES(new.id, new.url, new.title, new.folder, new.tags);
             END;
             CREATE TRIGGER bookmarks_delete AFTER DELETE ON bookmarks BEGIN
                 INSERT INTO bookmarks_fts(bookmarks_fts, rowid, url, title, folder, tags)
                 VALUES('delete', old.id, old.url, old.title, old.folder, old.tags);
             END;
             CREATE TRIGGER bookmarks_update AFTER UPDATE ON bookmarks BEGIN
                 INSERT INTO bookmarks_fts(bookmarks_fts, rowid, url, title, folder, tags)
                 VALUES('delete', old.id, old.url, old.title, old.folder, old.tags);
                 INSERT INTO bookmarks_fts(rowid, url, title, folder, tags)
                 VALUES(new.id, new.url, new.title, new.folder, new.tags);
             END;
             PRAGMA user_version = 3;",
        )?;
    }
    if version < 4 {
        tx.execute_batch(
            "CREATE TABLE site_prefs (
                 host TEXT PRIMARY KEY, js_enabled INTEGER, zoom_percent INTEGER,
                 keep_alive INTEGER NOT NULL DEFAULT 0
             );
             PRAGMA user_version = 4;",
        )?;
    }
    if version < 5 {
        tx.execute_batch(
            "DROP TABLE history_fts;
             CREATE VIRTUAL TABLE history_fts USING fts5(
                 url, title, content='history', content_rowid='id', prefix='2 3 4 5 6 7 8'
             );
             INSERT INTO history_fts(history_fts) VALUES('rebuild');
             DROP TABLE bookmarks_fts;
             CREATE VIRTUAL TABLE bookmarks_fts USING fts5(
                 url, title, folder, tags, content='bookmarks', content_rowid='id', prefix='2 3 4 5 6 7 8'
             );
             INSERT INTO bookmarks_fts(bookmarks_fts) VALUES('rebuild');
             PRAGMA user_version = 5;",
        )?;
    }
    if version < 6 {
        tx.execute_batch(
            "ALTER TABLE session_tabs ADD COLUMN scroll_y INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE session_tabs ADD COLUMN history_entries TEXT NOT NULL DEFAULT '';
             ALTER TABLE session_tabs ADD COLUMN history_index INTEGER NOT NULL DEFAULT 0;
             PRAGMA user_version = 6;",
        )?;
    }
    if version < 7 {
        tx.execute_batch(logins::TABLES)?;
    }
    tx.commit()?;
    Ok(())
}

fn load_session(db: &Connection) -> rusqlite::Result<Option<Session>> {
    let state = db
        .query_row(
            "SELECT active_workspace, primary_tab, split_tab FROM session_state WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((active_workspace, primary, split)) = state else {
        return Ok(None);
    };
    let workspaces = db
        .prepare("SELECT id, name, badge FROM workspaces ORDER BY id")?
        .query_map([], |row| {
            Ok(SessionWorkspace {
                id: row.get(0)?,
                name: row.get(1)?,
                badge: row.get(2)?,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    let tabs = db
        .prepare(
            "SELECT id, workspace_id, url, title, pinned, js_enabled, zoom_percent, scroll_y, history_entries, history_index
         FROM session_tabs ORDER BY position",
        )?
        .query_map([], |row| {
            let url: String = row.get(2)?;
            let raw_history: String = row.get(8)?;
            let mut history: Vec<String> = raw_history
                .lines()
                .filter(|line| !line.is_empty())
                .map(ToOwned::to_owned)
                .collect();
            if history.is_empty() {
                history.push(url.clone());
            }
            let raw_index: usize = row.get(9)?;
            let history_index = raw_index.min(history.len().saturating_sub(1));
            Ok(SessionTab {
                id: row.get(0)?,
                workspace_id: row.get(1)?,
                url,
                title: row.get(3)?,
                pinned: row.get(4)?,
                js_enabled: row.get(5)?,
                zoom_percent: row.get(6)?,
                scroll_y: row.get(7)?,
                history,
                history_index,
            })
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Some(Session {
        active_workspace,
        primary,
        split,
        workspaces,
        tabs,
    }))
}

struct PendingSession {
    session: Session,
    first_pending: Instant,
    deadline: Instant,
}

fn next_session_deadline(now: Instant, first_pending: Instant) -> Instant {
    (now + SESSION_DEBOUNCE).min(first_pending + MAX_SESSION_DEBOUNCE)
}

fn checkpoint_wal(db: &Connection, truncate: bool) {
    let pragma = if truncate {
        "PRAGMA wal_checkpoint(TRUNCATE)"
    } else {
        "PRAGMA wal_checkpoint(PASSIVE)"
    };
    let attempts = if truncate { WAL_CHECKPOINT_RETRIES } else { 1 };
    for attempt in 0..attempts {
        match db.query_row(pragma, [], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        }) {
            Ok((0, _, _)) => return,
            Ok((busy, log, checkpointed)) => {
                if attempt + 1 < attempts {
                    thread::sleep(WAL_CHECKPOINT_RETRY_DELAY);
                } else if truncate {
                    eprintln!(
                        "Wooble WAL truncate checkpoint stayed busy (busy={busy}, log={log}, checkpointed={checkpointed})"
                    );
                }
            }
            Err(error) => {
                eprintln!("Wooble could not checkpoint its database: {error}");
                return;
            }
        }
    }
}

fn reclaim_pages(db: &Connection) {
    if let Err(error) = db.execute_batch("PRAGMA incremental_vacuum(64);") {
        eprintln!("Wooble could not reclaim database pages: {error}");
    }
}

fn write_sessions(mut db: Connection, receiver: Receiver<Command>) {
    let mut pending: Option<PendingSession> = None;
    loop {
        let command = match &pending {
            Some(state) => {
                receiver.recv_timeout(state.deadline.saturating_duration_since(Instant::now()))
            }
            None => receiver.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let disconnected = matches!(command, Err(RecvTimeoutError::Disconnected));
        match command {
            Ok(Command::Save(session)) => {
                let now = Instant::now();
                let first_pending = pending.as_ref().map_or(now, |state| state.first_pending);
                let deadline = next_session_deadline(now, first_pending);
                pending = Some(PendingSession {
                    session,
                    first_pending,
                    deadline,
                });
            }
            Ok(Command::Visit { url, title }) => {
                if let Err(error) = db.execute(
                    "INSERT INTO history (url, title, visit_count, last_visited) VALUES(?1, ?2, 1, unixepoch())
                     ON CONFLICT(url) DO UPDATE SET title = excluded.title,
                     visit_count = CASE WHEN visit_count < 9000000000000000000 THEN visit_count + 1 ELSE visit_count END,
                     last_visited = excluded.last_visited",
                    params![url, title],
                ) {
                    eprintln!("Wooble could not record a visit: {error}");
                }
            }
            Ok(Command::Search { query, reply }) => {
                let results = search_history(&db, &query).unwrap_or_else(|error| {
                    eprintln!("Wooble history search failed: {error}");
                    Vec::new()
                });
                let _ = reply.send(results);
            }
            Ok(Command::Bookmark { url, title, toggle, reply }) => {
                match bookmark(&mut db, &url, &title, toggle) {
                    Ok(saved) => { let _ = reply.send(saved); }
                    Err(error) => eprintln!("Wooble bookmark update failed: {error}"),
                }
            }
            Ok(Command::EditBookmark { url, details, reply }) => {
                match db.execute(
                    "UPDATE bookmarks SET folder = ?1, tags = ?2 WHERE url = ?3",
                    params![details.folder, details.tags, url],
                ) {
                    Ok(updated) => { let _ = reply.send((updated > 0).then_some(details)); }
                    Err(error) => eprintln!("Wooble bookmark update failed: {error}"),
                }
            }
            Ok(Command::SitePrefs { host, prefs }) => {
                if let Err(error) = db.execute(
                    "INSERT INTO site_prefs(host, js_enabled, zoom_percent, keep_alive) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(host) DO UPDATE SET js_enabled = excluded.js_enabled,
                     zoom_percent = excluded.zoom_percent, keep_alive = excluded.keep_alive",
                    params![host, prefs.js_enabled, prefs.zoom_percent, prefs.keep_alive],
                ) {
                    eprintln!("Wooble could not save site preferences: {error}");
                }
            }
            Ok(Command::TransferBookmarks { path, import, reply }) => {
                let outcome = if import {
                    bookmarks::import(&mut db, &path)
                } else {
                    bookmarks::export(&db, &path)
                };
                let _ = reply.send(outcome.map_err(|error| error.to_string()));
            }
            Ok(Command::ListHistory {
                query,
                limit,
                reply,
            }) => {
                let rows = list_history_records(&db, &query, limit).unwrap_or_else(|error| {
                    eprintln!("Wooble history listing failed: {error}");
                    Vec::new()
                });
                let _ = reply.send(rows);
            }
            Ok(Command::DeleteHistory { url }) => {
                if let Err(error) = db.execute("DELETE FROM history WHERE url = ?1", [url]) {
                    eprintln!("Wooble could not delete history entry: {error}");
                } else {
                    reclaim_pages(&db);
                    checkpoint_wal(&db, false);
                }
            }
            Ok(Command::ClearHistory) => {
                // Cancel any debounced session write so pre-clear tab history is not flushed back.
                pending = None;
                // VACUUM and the truncate checkpoint remove the old copies of the rows from the files.
                if let Err(error) = db.execute_batch(
                    "DELETE FROM history;
                     INSERT INTO history_fts(history_fts) VALUES('delete-all');
                     UPDATE session_tabs SET history_entries = '', history_index = 0;
                     VACUUM;",
                ) {
                    eprintln!("Wooble could not clear history: {error}");
                } else {
                    checkpoint_wal(&db, true);
                }
            }
            Ok(Command::ListBookmarks { query, reply }) => {
                let rows = list_bookmark_records(&db, &query).unwrap_or_else(|error| {
                    eprintln!("Wooble bookmark listing failed: {error}");
                    Vec::new()
                });
                let _ = reply.send(rows);
            }
            Ok(Command::DeleteBookmark { url }) => {
                if let Err(error) = db.execute("DELETE FROM bookmarks WHERE url = ?1", [url]) {
                    eprintln!("Wooble could not delete bookmark: {error}");
                } else {
                    reclaim_pages(&db);
                    checkpoint_wal(&db, false);
                }
            }
            Ok(Command::SaveLogin { login, password, reply }) => {
                let outcome = logins::save(&db, &login, &password);
                logins::wipe_string(password);
                let _ = reply.send(outcome);
            }
            Ok(Command::LoginPassword { login, reply }) => {
                let _ = reply.send(logins::password(&db, &login));
            }
            Ok(Command::DeleteLogin(login)) => {
                if let Err(error) = logins::delete(&db, &login) {
                    eprintln!("Wooble could not delete a saved password: {error}");
                } else {
                    reclaim_pages(&db);
                    checkpoint_wal(&db, true);
                }
            }
            Ok(Command::NeverSaveLogins { origin, never }) => {
                if let Err(error) = logins::set_never(&db, &origin, never) {
                    eprintln!("Wooble could not save a password setting: {error}");
                }
            }
            Ok(Command::ImportChromium {
                profile_dir,
                import_bookmarks,
                import_history,
                reply,
            }) => {
                let outcome = browser_import::import_chromium_profile(
                    &mut db,
                    &profile_dir,
                    import_bookmarks,
                    import_history,
                );
                let _ = reply.send(outcome.map_err(|error| error.to_string()));
            }
            Err(_) => {}
        }
        if let Some(state) = &pending
            && (Instant::now() >= state.deadline || disconnected)
            && let Some(state) = pending.take()
            && let Err(error) = write_session(&mut db, &state.session)
        {
            eprintln!("Wooble could not save its session: {error}");
        }
        if disconnected {
            break;
        }
    }
    reclaim_pages(&db);
    checkpoint_wal(&db, true);
}

fn escape_like_pattern(query: &str) -> String {
    let mut pattern = String::with_capacity(query.len().min(MAX_LIKE_QUERY_CHARS) + 2);
    pattern.push('%');
    for ch in query.chars().take(MAX_LIKE_QUERY_CHARS) {
        if matches!(ch, '\\' | '%' | '_') {
            pattern.push('\\');
        }
        pattern.push(ch);
    }
    pattern.push('%');
    pattern
}

fn fts_terms(query: &str) -> String {
    query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|term| !term.is_empty())
        .take(8)
        .map(|term| format!("\"{term}\"*"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn list_history_records(
    db: &Connection,
    query: &str,
    limit: usize,
) -> rusqlite::Result<Vec<HistoryRecord>> {
    let cap = limit.clamp(1, 500) as i64;
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return db
            .prepare_cached(
                "SELECT url, title, visit_count, last_visited
                 FROM history
                 ORDER BY last_visited DESC, id DESC
                 LIMIT ?1",
            )?
            .query_map([cap], |row| {
                Ok(HistoryRecord {
                    url: row.get(0)?,
                    title: row.get(1)?,
                    visit_count: row.get(2)?,
                    last_visited: row.get(3)?,
                })
            })?
            .collect();
    }
    let terms = fts_terms(trimmed);
    if terms.is_empty() {
        let like = escape_like_pattern(trimmed);
        return db
            .prepare_cached(
                "SELECT url, title, visit_count, last_visited
                 FROM history
                 WHERE url LIKE ?1 ESCAPE '\\' OR title LIKE ?1 ESCAPE '\\'
                 ORDER BY last_visited DESC, id DESC
                 LIMIT ?2",
            )?
            .query_map(params![like, cap], |row| {
                Ok(HistoryRecord {
                    url: row.get(0)?,
                    title: row.get(1)?,
                    visit_count: row.get(2)?,
                    last_visited: row.get(3)?,
                })
            })?
            .collect();
    }
    db.prepare_cached(
        "SELECT h.url, h.title, h.visit_count, h.last_visited
         FROM history_fts f JOIN history h ON h.id = f.rowid
         WHERE history_fts MATCH ?1
         ORDER BY h.last_visited DESC, h.id DESC
         LIMIT ?2",
    )?
    .query_map(params![terms, cap], |row| {
        Ok(HistoryRecord {
            url: row.get(0)?,
            title: row.get(1)?,
            visit_count: row.get(2)?,
            last_visited: row.get(3)?,
        })
    })?
    .collect()
}

fn list_bookmark_records(db: &Connection, query: &str) -> rusqlite::Result<Vec<BookmarkRecord>> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return db
            .prepare_cached(
                "SELECT url, title, folder, tags
                 FROM bookmarks
                 ORDER BY folder COLLATE NOCASE ASC, id DESC
                 LIMIT 2000",
            )?
            .query_map([], |row| {
                Ok(BookmarkRecord {
                    url: row.get(0)?,
                    title: row.get(1)?,
                    folder: row.get(2)?,
                    tags: row.get(3)?,
                })
            })?
            .collect();
    }
    let terms = fts_terms(trimmed);
    if terms.is_empty() {
        let like = escape_like_pattern(trimmed);
        return db
            .prepare_cached(
                "SELECT url, title, folder, tags
                 FROM bookmarks
                 WHERE url LIKE ?1 ESCAPE '\\' OR title LIKE ?1 ESCAPE '\\'
                    OR folder LIKE ?1 ESCAPE '\\' OR tags LIKE ?1 ESCAPE '\\'
                 ORDER BY folder COLLATE NOCASE ASC, id DESC
                 LIMIT 500",
            )?
            .query_map([like], |row| {
                Ok(BookmarkRecord {
                    url: row.get(0)?,
                    title: row.get(1)?,
                    folder: row.get(2)?,
                    tags: row.get(3)?,
                })
            })?
            .collect();
    }
    db.prepare_cached(
        "SELECT b.url, b.title, b.folder, b.tags
         FROM bookmarks_fts f JOIN bookmarks b ON b.id = f.rowid
         WHERE bookmarks_fts MATCH ?1
         ORDER BY b.folder COLLATE NOCASE ASC, b.id DESC
         LIMIT 500",
    )?
    .query_map([terms], |row| {
        Ok(BookmarkRecord {
            url: row.get(0)?,
            title: row.get(1)?,
            folder: row.get(2)?,
            tags: row.get(3)?,
        })
    })?
    .collect()
}

fn search_history(db: &Connection, query: &str) -> rusqlite::Result<Vec<HistoryEntry>> {
    let query = query.trim();
    if query.is_empty() {
        return db
            .prepare_cached("SELECT url, title FROM bookmarks ORDER BY id DESC LIMIT 12")?
            .query_map([], |row| {
                Ok(HistoryEntry {
                    url: row.get(0)?,
                    title: row.get(1)?,
                    bookmarked: true,
                })
            })?
            .collect();
    }
    let terms = fts_terms(query);
    if terms.is_empty() {
        let page = |url, title, bookmarked| HistoryEntry { url, title, bookmarked };
        let bookmarks = list_bookmark_records(db, query)?.into_iter().map(|b| page(b.url, b.title, true));
        let history = list_history_records(db, query, 12)?.into_iter().map(|h| page(h.url, h.title, false));
        let mut found: Vec<HistoryEntry> = Vec::new();
        for entry in bookmarks.chain(history) {
            if found.len() < 12 && !found.iter().any(|known| known.url == entry.url) {
                found.push(entry);
            }
        }
        return Ok(found);
    }
    db.prepare_cached(
        "WITH matching_bookmarks AS (
             SELECT rowid FROM bookmarks_fts WHERE bookmarks_fts MATCH ?1 ORDER BY rowid DESC LIMIT 64
         ), matching_history AS (
             SELECT h.id, h.url, h.title,
                 h.visit_count * 1.0 / (1.0 + MAX(0, unixepoch() - h.last_visited) / 86400.0) AS score
             FROM history_fts f JOIN history h ON h.id = f.rowid
             WHERE history_fts MATCH ?1 ORDER BY score DESC LIMIT 128
         )
         SELECT url, title, bookmarked FROM (
         SELECT b.url AS url, b.title AS title, 1 AS bookmarked, 0.0 AS score, b.id AS tie
         FROM matching_bookmarks m JOIN bookmarks b ON b.id = m.rowid
         UNION ALL
         SELECT h.url, h.title, 0, h.score, h.id
         FROM matching_history h
         WHERE NOT EXISTS (SELECT 1 FROM bookmarks WHERE url = h.url)
         )
         ORDER BY bookmarked DESC, score DESC, tie DESC
         LIMIT 12",
    )?
    .query_map([terms], |row| {
        Ok(HistoryEntry {
            url: row.get(0)?,
            title: row.get(1)?,
                bookmarked: row.get(2)?,
        })
    })?
    .collect()
}

fn bookmark(
    db: &mut Connection,
    url: &str,
    title: &str,
    toggle: bool,
) -> rusqlite::Result<Option<BookmarkDetails>> {
    if !toggle {
        return db
            .query_row(
                "SELECT folder, tags FROM bookmarks WHERE url = ?1",
                [url],
                |row| {
                    Ok(BookmarkDetails {
                        folder: row.get(0)?,
                        tags: row.get(1)?,
                    })
                },
            )
            .optional();
    }
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let removed = tx.execute("DELETE FROM bookmarks WHERE url = ?1", [url])? > 0;
    if !removed {
        tx.execute(
            "INSERT INTO bookmarks(url, title) VALUES (?1, ?2)",
            params![url, title],
        )?;
    }
    tx.commit()?;
    Ok((!removed).then(BookmarkDetails::default))
}

fn write_session(db: &mut Connection, session: &Session) -> rusqlite::Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.execute_batch("DELETE FROM session_state; DELETE FROM workspaces;")?;
    for workspace in &session.workspaces {
        tx.execute(
            "INSERT INTO workspaces (id, name, badge) VALUES (?1, ?2, ?3)",
            params![workspace.id, workspace.name, workspace.badge],
        )?;
    }
    for (position, tab) in session.tabs.iter().enumerate() {
        let history_encoded = tab
            .history
            .iter()
            .map(|entry| entry.replace(['\r', '\n'], ""))
            .collect::<Vec<_>>()
            .join("\n");
        tx.execute(
            "INSERT INTO session_tabs (id, workspace_id, position, url, title, pinned, js_enabled, zoom_percent, scroll_y, history_entries, history_index)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                tab.id,
                tab.workspace_id,
                position,
                tab.url,
                tab.title,
                tab.pinned,
                tab.js_enabled,
                tab.zoom_percent,
                tab.scroll_y,
                history_encoded,
                tab.history_index,
            ],
        )?;
    }
    tx.execute(
        "INSERT INTO session_state (id, active_workspace, primary_tab, split_tab) VALUES (1, ?1, ?2, ?3)",
        params![session.active_workspace, session.primary, session.split],
    )?;
    tx.commit()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flushes_latest_session_and_searches_persisted_profile() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("profile.sqlite3");
        let (storage, initial) = Storage::open(&database).unwrap();
        assert!(initial.session.is_none());
        let mut session = Session {
            active_workspace: 0,
            primary: Some(8),
            split: None,
            workspaces: vec![SessionWorkspace {
                id: 0,
                name: "Main".into(),
                badge: "1".into(),
            }],
            tabs: vec![SessionTab {
                id: 8,
                workspace_id: 0,
                url: "https://servo.org/".into(),
                title: "Servo".into(),
                pinned: true,
                js_enabled: true,
                zoom_percent: 110,
                scroll_y: 420,
                history: vec!["https://example.org/".into(), "https://servo.org/".into()],
                history_index: 1,
            }],
        };
        storage.save_session(session.clone());
        session.tabs[0].title = "Servo documentation".into();
        storage.save_session(session.clone());
        storage.record_visit("https://servo.org/".into(), "Servo documentation".into());
        storage.save_site_prefs(
            "servo.org".into(),
            SitePrefs {
                keep_alive: true,
                ..Default::default()
            },
        );
        drop(storage);

        let (storage, profile) = Storage::open(&database).unwrap();
        assert_eq!(profile.session, Some(session));
        assert!(profile.sites["servo.org"].keep_alive);
        let search = |query: &str| {
            storage
                .search_history(query.into())
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
        };
        let results = search("servo doc");
        assert_eq!(results.len(), 1);
        assert!(!results[0].bookmarked);

        let html = dir.path().join("bookmarks.html");
        std::fs::write(&html,
            r#"<DL><p><DT><H3>Dev &amp; Research</H3><DL><p><DT><A HREF="https://servo.org/" TAGS="browser">Servo &amp; Rust</A></DL></DL>"#,
        ).unwrap();
        let transfer = |path, import| {
            storage
                .transfer_bookmarks(path, import)
                .recv_timeout(Duration::from_secs(2))
                .unwrap()
                .unwrap()
        };
        assert_eq!(transfer(html.clone(), true), 1);
        let results = search("browser research");
        assert_eq!(results.len(), 1);
        assert!(results[0].bookmarked);
        assert_eq!(results[0].title, "Servo & Rust");
        let json = dir.path().join("bookmarks.json");
        assert_eq!(transfer(json.clone(), false), 1);
        assert_eq!(transfer(html.clone(), false), 1);
        assert!(
            std::fs::read_to_string(html)
                .unwrap()
                .contains("Dev &amp; Research")
        );
        assert!(
            std::fs::read_to_string(json)
                .unwrap()
                .contains("Dev & Research")
        );
    }

    #[test]
    fn suggestions_prefer_frequent_pages_and_cleared_history_leaves_the_files() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("profile.sqlite3");
        let (storage, _) = Storage::open(&database).unwrap();
        for _ in 0..50 {
            storage.record_visit("https://popular.test/".into(), "Rust forum".into());
        }
        for i in 0..200 {
            storage.record_visit(format!("https://once.test/{i}"), "Rust page".into());
        }
        let found = storage.search_history("rust".into()).recv().unwrap();
        assert_eq!(found[0].url, "https://popular.test/");
        assert!(storage.search_history("---".into()).recv().unwrap().is_empty());
        assert_eq!(storage.search_history("://".into()).recv().unwrap().len(), 12);

        storage.clear_history();
        assert!(storage.search_history("rust".into()).recv().unwrap().is_empty());
        for suffix in ["", "-wal"] {
            let bytes = std::fs::read(format!("{}{suffix}", database.display())).unwrap_or_default();
            assert!(!bytes.windows(12).any(|part| part == b"popular.test"), "left in {suffix:?}");
        }
        storage.record_visit("https://popular.test/".into(), "Rust forum".into());
        assert_eq!(storage.search_history("rust".into()).recv().unwrap().len(), 1);
    }

    #[test]
    fn imports_chromium_bookmarks_and_history_and_manages_records() {
        let dir = tempfile::tempdir().unwrap();
        let chrome_profile = dir.path().join("Default");
        std::fs::create_dir_all(&chrome_profile).unwrap();

        // 1. Write synthetic Chromium Bookmarks JSON with nested folders + non-HTTP entries to skip.
        let bookmarks_json = r#"{
            "roots": {
                "bookmark_bar": {
                    "type": "folder",
                    "name": "Bookmarks bar",
                    "children": [
                        { "type": "url", "name": "Servo Engine", "url": "https://servo.org/" },
                        {
                            "type": "folder",
                            "name": "Rust",
                            "children": [
                                { "type": "url", "name": "docs.rs", "url": "https://docs.rs/" },
                                { "type": "url", "name": "Chrome Settings", "url": "chrome://settings" }
                            ]
                        }
                    ]
                },
                "other": {
                    "type": "folder",
                    "name": "Other bookmarks",
                    "children": [
                        { "type": "url", "name": "Rust Lang", "url": "https://www.rust-lang.org/" }
                    ]
                }
            }
        }"#;
        std::fs::write(chrome_profile.join("Bookmarks"), bookmarks_json).unwrap();

        // 2. Write synthetic Chromium History SQLite database with WebKit microsecond timestamps.
        let chrome_history_path = chrome_profile.join("History");
        let chrome_db = Connection::open(&chrome_history_path).unwrap();
        chrome_db
            .execute_batch(
                "CREATE TABLE urls (
                    id INTEGER PRIMARY KEY,
                    url LONGVARCHAR,
                    title LONGVARCHAR,
                    visit_count INTEGER DEFAULT 0 NOT NULL,
                    typed_count INTEGER DEFAULT 0 NOT NULL,
                    last_visit_time INTEGER NOT NULL,
                    hidden INTEGER DEFAULT 0 NOT NULL
                 );",
            )
            .unwrap();
        // 2026-01-01 00:00:00 UTC = 1767225600 Unix -> (1767225600 + 11644473600) * 1_000_000
        let webkit_ts: i64 = (1_767_225_600 + 11_644_473_600) * 1_000_000;
        chrome_db
            .execute(
                "INSERT INTO urls (url, title, visit_count, last_visit_time, hidden)
                 VALUES ('https://github.com/servo/servo', 'servo/servo', 7, ?1, 0),
                        ('https://news.ycombinator.com/', 'Hacker News', 3, ?2, 0),
                        ('chrome://extensions/', 'Extensions', 5, ?1, 0),
                        ('https://hidden.example/', 'Hidden', 1, ?1, 1)",
                params![webkit_ts, webkit_ts - 3_600_000_000],
            )
            .unwrap();
        drop(chrome_db);

        let wooble_db = dir.path().join("wooble.sqlite3");
        let (storage, _) = Storage::open(&wooble_db).unwrap();
        let summary = storage
            .import_chromium_profile(chrome_profile, true, true)
            .recv_timeout(Duration::from_secs(3))
            .unwrap()
            .unwrap();
        assert_eq!(summary.bookmarks_imported, 3);
        assert_eq!(summary.history_imported, 2);

        let bookmarks = storage
            .list_bookmarks(String::new())
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        assert_eq!(bookmarks.len(), 3);
        assert!(bookmarks.iter().any(|b| b.url == "https://docs.rs/" && b.folder == "Bookmarks Bar/Rust"));
        assert!(bookmarks.iter().any(|b| b.url == "https://servo.org/" && b.folder == "Bookmarks Bar"));
        assert!(bookmarks.iter().any(|b| b.url == "https://www.rust-lang.org/" && b.folder == "Other Bookmarks"));

        let filtered_bm = storage
            .list_bookmarks("Rust".into())
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        assert_eq!(filtered_bm.len(), 2);

        let history = storage
            .list_history(String::new(), 50)
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].url, "https://github.com/servo/servo");
        assert_eq!(history[0].visit_count, 7);
        assert_eq!(history[0].last_visited, 1_767_225_600);

        storage.delete_history_entry("https://github.com/servo/servo".into());
        let after_del = storage
            .list_history(String::new(), 50)
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        assert_eq!(after_del.len(), 1);
        assert_eq!(after_del[0].url, "https://news.ycombinator.com/");

        storage.clear_history();
        let after_clear = storage
            .list_history(String::new(), 50)
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        assert!(after_clear.is_empty());

        storage.delete_bookmark("https://docs.rs/".into());
        let after_bm_del = storage
            .list_bookmarks(String::new())
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        assert_eq!(after_bm_del.len(), 2);
    }

    #[test]
    fn clear_history_wipes_session_tab_history_and_cancels_pending_save() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("profile.sqlite3");

        let make_session = |history: Vec<String>| Session {
            active_workspace: 0,
            primary: Some(1),
            split: None,
            workspaces: vec![SessionWorkspace {
                id: 0,
                name: "Main".into(),
                badge: "1".into(),
            }],
            tabs: vec![SessionTab {
                id: 1,
                workspace_id: 0,
                url: "https://current.test/".into(),
                title: "Current".into(),
                pinned: false,
                js_enabled: true,
                zoom_percent: 100,
                scroll_y: 0,
                history,
                history_index: 1,
            }],
        };

        // 1. Persist a session with committed back-history.
        {
            let (storage, _) = Storage::open(&database).unwrap();
            storage.save_session(make_session(vec![
                "https://committed-secret.test/".into(),
                "https://current.test/".into(),
            ]));
        }

        // 2. Queue a new debounced Save with pending back-history, then immediately ClearHistory.
        {
            let (storage, _) = Storage::open(&database).unwrap();
            storage.save_session(make_session(vec![
                "https://pending-secret.test/".into(),
                "https://current.test/".into(),
            ]));
            storage.clear_history();
            let _ = storage.list_history(String::new(), 10).recv().unwrap();
        }

        // Verify neither committed nor pending secret URLs remain in session or files.
        let (_, profile) = Storage::open(&database).unwrap();
        let restored = profile.session.unwrap();
        assert_eq!(restored.tabs[0].history, vec!["https://current.test/"]);
        assert_eq!(restored.tabs[0].history_index, 0);

        for suffix in ["", "-wal"] {
            let bytes = std::fs::read(format!("{}{suffix}", database.display())).unwrap_or_default();
            assert!(
                !bytes.windows(b"committed-secret.test".len()).any(|w| w == b"committed-secret.test"),
                "committed secret left in {suffix:?}"
            );
            assert!(
                !bytes.windows(b"pending-secret.test".len()).any(|w| w == b"pending-secret.test"),
                "pending secret left in {suffix:?}"
            );
        }
    }

    #[test]
    fn like_escapes_wildcards_future_timestamps_rank_and_whitespace_and_newline_edge_cases() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("profile.sqlite3");
        {
            let (storage, _) = Storage::open(&database).unwrap();
            storage.record_visit("https://plain.test/a".into(), "Plain page".into());
            storage.record_visit("https://percent.test/100%25".into(), "Discount 50%".into());
            storage.record_visit("https://under.test/foo_bar".into(), "Snake_case".into());
            let _ = storage
                .bookmark("https://bm-plain.test/".into(), "Bookmark Plain".into(), true)
                .recv()
                .unwrap();
            let _ = storage
                .bookmark("https://bm-wild.test/a_b%c".into(), "50% off_sale".into(), true)
                .recv()
                .unwrap();

            // Literal `%` and `_` should not act as SQL LIKE wildcards.
            let pct_hist = storage.list_history("%".into(), 50).recv().unwrap();
            assert_eq!(pct_hist.len(), 1);
            assert_eq!(pct_hist[0].url, "https://percent.test/100%25");

            let under_hist = storage.list_history("_".into(), 50).recv().unwrap();
            assert_eq!(under_hist.len(), 1);
            assert_eq!(under_hist[0].url, "https://under.test/foo_bar");

            let pct_bm = storage.list_bookmarks("%".into()).recv().unwrap();
            assert_eq!(pct_bm.len(), 1);
            assert_eq!(pct_bm[0].url, "https://bm-wild.test/a_b%c");

            let under_bm = storage.list_bookmarks("_".into()).recv().unwrap();
            assert_eq!(under_bm.len(), 1);
            assert_eq!(under_bm[0].url, "https://bm-wild.test/a_b%c");

            // Overly long punctuation query must not fail with SQLITE "LIKE pattern too complex".
            let long_punct = "%_\\".repeat(500);
            assert!(storage.list_history(long_punct.clone(), 50).recv().unwrap().is_empty());
            assert!(storage.list_bookmarks(long_punct).recv().unwrap().is_empty());

            // Whitespace-only search_history must match empty query fast path (bookmarks only).
            let empty_res = storage.search_history(String::new()).recv().unwrap();
            let space_res = storage.search_history("   \t ".into()).recv().unwrap();
            assert_eq!(empty_res.len(), space_res.len());
            assert!(space_res.iter().all(|entry| entry.bookmarked));
        }

        // Future timestamps (including exactly +1 day where unixepoch()-last_visited == -86400)
        // must not divide by zero or produce NULL/negative scores.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        {
            let db = Connection::open(&database).unwrap();
            db.execute(
                "INSERT INTO history (url, title, visit_count, last_visited)
                 VALUES ('https://future-exact.test/', 'FutureToken exact', 10, ?1),
                        ('https://future-far.test/', 'FutureToken far', 20, ?2),
                        ('https://past.test/', 'FutureToken past', 5, ?3)",
                params![now + 86_400, now + 864_000, now - 86_400],
            )
            .unwrap();
            // Also seed a newline-only history_entries row in session_tabs.
            db.execute_batch(
                "INSERT INTO workspaces (id, name, badge) VALUES (0, 'Main', '1');
                 INSERT INTO session_tabs (id, workspace_id, position, url, title, pinned, js_enabled, zoom_percent, scroll_y, history_entries, history_index)
                 VALUES (1, 0, 0, 'https://fallback.test/', 'Fallback', 0, 1, 100, 0, '\n\r\n', 5);
                 INSERT INTO session_state (id, active_workspace, primary_tab, split_tab) VALUES (1, 0, 1, NULL);",
            )
            .unwrap();
        }

        let (storage, profile) = Storage::open(&database).unwrap();
        let tab = &profile.session.unwrap().tabs[0];
        assert_eq!(tab.history, vec!["https://fallback.test/"]);
        assert_eq!(tab.history_index, 0);

        let ranked = storage.search_history("FutureToken".into()).recv().unwrap();
        assert_eq!(ranked.len(), 3);
        assert_eq!(ranked[0].url, "https://future-far.test/");
        assert_eq!(ranked[1].url, "https://future-exact.test/");
        assert_eq!(ranked[2].url, "https://past.test/");
    }

    #[test]
    fn session_debounce_caps_starvation_at_max_debounce() {
        let start = Instant::now();
        assert_eq!(next_session_deadline(start, start), start + SESSION_DEBOUNCE);
        let late = start + MAX_SESSION_DEBOUNCE - Duration::from_millis(100);
        assert_eq!(next_session_deadline(late, start), start + MAX_SESSION_DEBOUNCE);
        let overdue = start + MAX_SESSION_DEBOUNCE + Duration::from_secs(1);
        assert_eq!(next_session_deadline(overdue, start), start + MAX_SESSION_DEBOUNCE);
    }
}
