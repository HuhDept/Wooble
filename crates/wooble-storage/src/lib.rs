//! SQLite persistence for the browser profile.

mod bookmarks;
mod browser_import;
mod logins;

pub use browser_import::{
    ChromiumImportSummary, DetectedBrowserProfile, detect_chromium_profiles,
};
pub use logins::Login;

use rusqlite::{Connection, OptionalExtension, params};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const SESSION_DEBOUNCE: Duration = Duration::from_millis(500);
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
            std::fs::create_dir_all(parent)?;
        }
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
        migrate(&mut db)?;
        let session = load_session(&db)?;
        let sites = db
            .prepare("SELECT host, js_enabled, zoom_percent, keep_alive FROM site_prefs")?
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
            .collect::<rusqlite::Result<_>>()?;
        let (logins, never_logins) = logins::list(&db)?;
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

fn migrate(db: &mut Connection) -> Result<()> {
    let tx = db.transaction()?;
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
            let history: Vec<String> = if raw_history.is_empty() {
                vec![url.clone()]
            } else {
                raw_history
                    .lines()
                    .filter(|line| !line.is_empty())
                    .map(ToOwned::to_owned)
                    .collect()
            };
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

fn write_sessions(mut db: Connection, receiver: Receiver<Command>) {
    let mut pending: Option<(Session, Instant)> = None;
    loop {
        let command = match &pending {
            Some((_, deadline)) => {
                receiver.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            }
            None => receiver.recv().map_err(|_| RecvTimeoutError::Disconnected),
        };
        let disconnected = matches!(command, Err(RecvTimeoutError::Disconnected));
        match command {
            Ok(Command::Save(session)) => pending = Some((session, Instant::now() + SESSION_DEBOUNCE)),
            Ok(Command::Visit { url, title }) => {
                if let Err(error) = db.execute(
                    "INSERT INTO history (url, title, visit_count, last_visited) VALUES(?1, ?2, 1, unixepoch())
                     ON CONFLICT(url) DO UPDATE SET title = excluded.title,
                     visit_count = visit_count + 1, last_visited = excluded.last_visited",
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
                }
            }
            Ok(Command::ClearHistory) => {
                // VACUUM and the checkpoint remove the old copies of the rows from the files.
                if let Err(error) = db.execute_batch(
                    "DELETE FROM history;
                     INSERT INTO history_fts(history_fts) VALUES('delete-all');
                     VACUUM;
                     PRAGMA wal_checkpoint(TRUNCATE);",
                ) {
                    eprintln!("Wooble could not clear history: {error}");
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
                }
            }
            Ok(Command::SaveLogin { login, password, reply }) => {
                let _ = reply.send(logins::save(&db, &login, &password));
            }
            Ok(Command::LoginPassword { login, reply }) => {
                let _ = reply.send(logins::password(&db, &login));
            }
            Ok(Command::DeleteLogin(login)) => {
                if let Err(error) = logins::delete(&db, &login) {
                    eprintln!("Wooble could not delete a saved password: {error}");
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
        if let Some((_, deadline)) = &pending
            && (Instant::now() >= *deadline || disconnected)
            && let Some((session, _)) = pending.take()
            && let Err(error) = write_session(&mut db, &session)
        {
            eprintln!("Wooble could not save its session: {error}");
        }
        if disconnected {
            break;
        }
    }
    if let Err(error) = db.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)") {
        eprintln!("Wooble could not checkpoint its database: {error}");
    }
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
        let like = format!("%{trimmed}%");
        return db
            .prepare_cached(
                "SELECT url, title, visit_count, last_visited
                 FROM history
                 WHERE url LIKE ?1 OR title LIKE ?1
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
        let like = format!("%{trimmed}%");
        return db
            .prepare_cached(
                "SELECT url, title, folder, tags
                 FROM bookmarks
                 WHERE url LIKE ?1 OR title LIKE ?1 OR folder LIKE ?1 OR tags LIKE ?1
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
                 h.visit_count * 1.0 / (1 + (unixepoch() - h.last_visited) / 86400.0) AS score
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
    let tx = db.transaction()?;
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
}
