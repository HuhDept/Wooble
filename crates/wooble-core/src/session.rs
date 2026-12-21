use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};
use std::time::{Duration, Instant};

use wooble_storage::{
    BookmarkDetails, BookmarkRecord, ChromiumImportSummary, HistoryEntry, HistoryRecord, Profile,
    Session, SessionTab, SessionWorkspace, SitePrefs, Storage,
};

use crate::{BrowserCore, HIBERNATED_TAB_RAM_MB, Tab, TabState, Workspace};

/// Default directory where Servo stores persistent cookies, localStorage, HSTS, and HTTP disk cache.
pub fn default_servo_profile_dir() -> PathBuf {
    let db = wooble_storage::database_path();
    match db.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join("servo"),
        _ => PathBuf::from("servo-profile"),
    }
}

const AUTOSAVE_INTERVAL: Duration = Duration::from_millis(500);

pub(super) struct SessionPersistence {
    storage: Storage,
    last_saved: Option<Session>,
    last_check: Instant,
    history_query: String,
    history_results: Vec<HistoryEntry>,
    pending_history: Option<Receiver<Vec<HistoryEntry>>>,
    bookmark_url: String,
    bookmarked: Option<BookmarkDetails>,
    pending_bookmark: Option<Receiver<Option<BookmarkDetails>>>,
    sites: HashMap<String, SitePrefs>,
    bookmark_transfer: Option<BookmarkTransfer>,
    chromium_import: Option<ChromiumImportTask>,
    start_bookmarks: Option<Vec<HistoryEntry>>,
    pending_start_bookmarks: Option<Receiver<Vec<HistoryEntry>>>,
    history_page_query: Option<String>,
    history_page_items: Vec<HistoryRecord>,
    pending_history_page: Option<Receiver<Vec<HistoryRecord>>>,
    bookmarks_page_query: Option<String>,
    bookmarks_page_items: Vec<BookmarkRecord>,
    pending_bookmarks_page: Option<Receiver<Vec<BookmarkRecord>>>,
}

struct BookmarkTransfer {
    import: bool,
    result: Receiver<Result<usize, String>>,
}

struct ChromiumImportTask {
    label: String,
    result: Receiver<Result<ChromiumImportSummary, String>>,
}

impl BrowserCore {
    /// Attach a profile to a fresh core. Returns true if a previous session was restored.
    pub fn open_profile(&mut self) -> bool {
        self.open_profile_at(&wooble_storage::database_path())
    }

    pub fn open_profile_at(&mut self, path: &Path) -> bool {
        if self.session.is_some() || !self.tabs.is_empty() {
            return false;
        }
        match Storage::open(path) {
            Ok((
                storage,
                Profile {
                    session: saved,
                    sites,
                },
            )) => {
                if let Some(session) = &saved {
                    self.restore_session(session);
                }
                let restored = saved.is_some();
                self.session = Some(SessionPersistence {
                    storage,
                    last_saved: saved,
                    last_check: Instant::now(),
                    history_query: String::new(),
                    history_results: Vec::new(),
                    pending_history: None,
                    bookmark_url: String::new(),
                    bookmarked: None,
                    pending_bookmark: None,
                    sites,
                    bookmark_transfer: None,
                    chromium_import: None,
                    start_bookmarks: None,
                    pending_start_bookmarks: None,
                    history_page_query: None,
                    history_page_items: Vec::new(),
                    pending_history_page: None,
                    bookmarks_page_query: None,
                    bookmarks_page_items: Vec::new(),
                    pending_bookmarks_page: None,
                });
                restored
            }
            Err(error) => {
                self.push_toast(format!("Could not open browser profile: {error}"));
                false
            }
        }
    }

    pub fn transfer_bookmarks(&mut self, path: PathBuf, import: bool) {
        let Some(profile) = &mut self.session else {
            self.push_toast("Browser profile is unavailable");
            return;
        };
        if profile.bookmark_transfer.is_some() {
            self.push_toast("A bookmark transfer is already in progress");
            return;
        }
        profile.bookmark_transfer = Some(BookmarkTransfer {
            import,
            result: profile.storage.transfer_bookmarks(path, import),
        });
    }

    pub(super) fn poll_bookmark_transfer(&mut self) {
        let Some(profile) = &mut self.session else {
            return;
        };
        let Some(transfer) = &profile.bookmark_transfer else {
            return;
        };
        let message = match transfer.result.try_recv() {
            Ok(Ok(count)) => {
                if transfer.import {
                    profile.bookmark_url.clear();
                    profile.history_query.clear();
                    profile.history_results.clear();
                    profile.pending_history = None;
                    profile.start_bookmarks = None;
                    profile.pending_start_bookmarks = None;
                    profile.bookmarks_page_query = None;
                    profile.pending_bookmarks_page = None;
                    format!("Imported {count} bookmark(s)")
                } else {
                    format!("Exported {count} bookmark(s)")
                }
            }
            Ok(Err(error)) => format!("Bookmark transfer failed: {error}"),
            Err(TryRecvError::Disconnected) => "Bookmark transfer was interrupted".into(),
            Err(TryRecvError::Empty) => return,
        };
        profile.bookmark_transfer = None;
        self.push_toast(message);
    }

    pub fn import_chromium_profile(
        &mut self,
        label: String,
        profile_dir: PathBuf,
        import_bookmarks: bool,
        import_history: bool,
    ) {
        let Some(profile) = &mut self.session else {
            self.push_toast("Browser profile is unavailable (private mode)");
            return;
        };
        if profile.chromium_import.is_some() {
            self.push_toast("A browser import is already in progress");
            return;
        }
        profile.chromium_import = Some(ChromiumImportTask {
            label: label.clone(),
            result: profile
                .storage
                .import_chromium_profile(profile_dir, import_bookmarks, import_history),
        });
        self.push_toast(format!("Importing bookmarks & history from {label}…"));
    }

    pub fn is_importing_chromium(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|profile| profile.chromium_import.is_some())
    }

    pub(super) fn poll_chromium_import(&mut self) {
        let Some(profile) = &mut self.session else {
            return;
        };
        let Some(task) = &profile.chromium_import else {
            return;
        };
        let label = task.label.clone();
        let message = match task.result.try_recv() {
            Ok(Ok(summary)) => {
                profile.bookmark_url.clear();
                profile.history_query.clear();
                profile.history_results.clear();
                profile.pending_history = None;
                profile.start_bookmarks = None;
                profile.pending_start_bookmarks = None;
                profile.history_page_query = None;
                profile.pending_history_page = None;
                profile.bookmarks_page_query = None;
                profile.pending_bookmarks_page = None;
                format!(
                    "Imported from {label}: {} bookmarks & {} history items",
                    summary.bookmarks_imported, summary.history_imported
                )
            }
            Ok(Err(error)) => format!("Import from {label} failed: {error}"),
            Err(TryRecvError::Disconnected) => format!("Import from {label} was interrupted"),
            Err(TryRecvError::Empty) => return,
        };
        profile.chromium_import = None;
        self.push_toast(message);
    }

    /// Poll records for the native `wooble://history` page.
    pub fn history_page_items(&mut self, query: &str) -> (&[HistoryRecord], bool) {
        let Some(profile) = &mut self.session else {
            return (&[], false);
        };
        let trimmed = query.trim();
        if profile.history_page_query.as_deref() != Some(trimmed) {
            profile.history_page_query = Some(trimmed.to_owned());
            profile.pending_history_page = Some(profile.storage.list_history(trimmed.to_owned(), 200));
        }
        if let Some(rx) = &profile.pending_history_page {
            match rx.try_recv() {
                Ok(items) => {
                    profile.history_page_items = items;
                    profile.pending_history_page = None;
                }
                Err(TryRecvError::Disconnected) => profile.pending_history_page = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        (
            &profile.history_page_items,
            profile.pending_history_page.is_some(),
        )
    }

    pub fn delete_history_entry(&mut self, url: &str) {
        let Some(profile) = &mut self.session else {
            return;
        };
        profile.storage.delete_history_entry(url.to_string());
        profile.history_page_items.retain(|item| item.url != url);
        profile.history_query.clear();
        profile.history_results.clear();
        profile.pending_history = None;
    }

    pub fn clear_all_history(&mut self) {
        let Some(profile) = &mut self.session else {
            return;
        };
        profile.storage.clear_history();
        profile.history_page_items.clear();
        profile.history_query.clear();
        profile.history_results.clear();
        profile.pending_history = None;
        self.push_toast("Browsing history cleared");
    }

    /// Poll records for the native `wooble://bookmarks` page.
    pub fn bookmarks_page_items(&mut self, query: &str) -> (&[BookmarkRecord], bool) {
        let Some(profile) = &mut self.session else {
            return (&[], false);
        };
        let trimmed = query.trim();
        if profile.bookmarks_page_query.as_deref() != Some(trimmed) {
            profile.bookmarks_page_query = Some(trimmed.to_owned());
            profile.pending_bookmarks_page = Some(profile.storage.list_bookmarks(trimmed.to_owned()));
        }
        if let Some(rx) = &profile.pending_bookmarks_page {
            match rx.try_recv() {
                Ok(items) => {
                    profile.bookmarks_page_items = items;
                    profile.pending_bookmarks_page = None;
                }
                Err(TryRecvError::Disconnected) => profile.pending_bookmarks_page = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        (
            &profile.bookmarks_page_items,
            profile.pending_bookmarks_page.is_some(),
        )
    }

    pub fn delete_bookmark_entry(&mut self, url: &str) {
        let Some(profile) = &mut self.session else {
            return;
        };
        profile.storage.delete_bookmark(url.to_string());
        profile.bookmarks_page_items.retain(|item| item.url != url);
        if profile.bookmark_url == url {
            profile.bookmarked = None;
        }
        profile.start_bookmarks = None;
        profile.pending_start_bookmarks = None;
        profile.history_query.clear();
        profile.history_results.clear();
    }

    pub fn edit_bookmark_entry(&mut self, url: &str, details: BookmarkDetails) {
        let Some(profile) = &mut self.session else {
            return;
        };
        let _ = profile.storage.edit_bookmark(url.to_string(), details.clone());
        if let Some(item) = profile
            .bookmarks_page_items
            .iter_mut()
            .find(|item| item.url == url)
        {
            item.folder = details.folder.clone();
            item.tags = details.tags.clone();
        }
        if profile.bookmark_url == url {
            profile.bookmarked = Some(details);
        }
        profile.start_bookmarks = None;
        profile.pending_start_bookmarks = None;
        profile.history_query.clear();
        profile.history_results.clear();
    }

    pub fn invalidate_library_pages(&mut self) {
        if let Some(profile) = &mut self.session {
            profile.history_page_query = None;
            profile.pending_history_page = None;
            profile.bookmarks_page_query = None;
            profile.pending_bookmarks_page = None;
            profile.start_bookmarks = None;
            profile.pending_start_bookmarks = None;
        }
    }

    pub(super) fn site_prefs(&self, host: &str) -> SitePrefs {
        self.session
            .as_ref()
            .and_then(|profile| profile.sites.get(host).copied())
            .unwrap_or_default()
    }

    pub(super) fn update_site_prefs(&mut self, host: String, update: impl FnOnce(&mut SitePrefs)) {
        let Some(profile) = &mut self.session else {
            return;
        };
        if host.is_empty() {
            return;
        }
        let prefs = profile.sites.entry(host.clone()).or_default();
        update(prefs);
        profile.storage.save_site_prefs(host, *prefs);
    }

    pub fn site_keeps_alive(&self, tab_id: u64) -> bool {
        self.tab(tab_id)
            .is_some_and(|tab| self.site_prefs(&tab.host()).keep_alive)
    }

    pub fn toggle_site_keep_alive(&mut self, tab_id: u64) {
        if self.is_tab_private(tab_id) {
            return;
        }
        if let Some(tab) = self.tab(tab_id)
            && (tab.url.starts_with("https://") || tab.url.starts_with("http://"))
        {
            self.update_site_prefs(tab.host(), |prefs| prefs.keep_alive = !prefs.keep_alive);
        }
    }

    pub(super) fn record_visit(&mut self, tab_id: u64) {
        if self.is_tab_private(tab_id) {
            return;
        }
        if let Some(profile) = &mut self.session
            && let Some(tab) = self.tabs.iter().find(|t| t.id == tab_id)
            && (tab.url.starts_with("https://") || tab.url.starts_with("http://"))
        {
            profile
                .storage
                .record_visit(tab.url.clone(), tab.title.clone());
            profile.history_page_query = None;
        }
    }

    /// Poll asynchronous history suggestions for the current query.
    pub fn history_matches(&mut self, query: &str) -> (&[HistoryEntry], bool) {
        let Some(profile) = &mut self.session else {
            return (&[], false);
        };
        let query = query.trim();
        if query != profile.history_query {
            profile.history_query = query.to_owned();
            profile.history_results.clear();
            profile.pending_history =
                (!query.is_empty()).then(|| profile.storage.search_history(query.to_owned()));
        }
        if let Some(receiver) = &profile.pending_history {
            match receiver.try_recv() {
                Ok(entries) => {
                    profile.history_results = entries;
                    profile.pending_history = None;
                }
                Err(TryRecvError::Disconnected) => profile.pending_history = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        (&profile.history_results, profile.pending_history.is_some())
    }

    pub fn active_bookmark(&mut self, toggle: bool) -> Option<(Option<BookmarkDetails>, bool)> {
        let tab = self
            .tabs
            .iter()
            .find(|tab| Some(tab.id) == self.active_tab_id)?;
        if !tab.url.starts_with("https://") && !tab.url.starts_with("http://") {
            return None;
        }
        let profile = self.session.as_mut()?;
        if profile.bookmark_url != tab.url || toggle {
            if profile.bookmark_url != tab.url {
                profile.bookmark_url.clone_from(&tab.url);
                profile.bookmarked = None;
            }
            profile.pending_bookmark = Some(profile.storage.bookmark(
                tab.url.clone(),
                tab.title.clone(),
                toggle,
            ));
            if toggle {
                profile.history_query.clear();
                profile.history_results.clear();
                profile.pending_history = None;
                profile.start_bookmarks = None;
                profile.pending_start_bookmarks = None;
                profile.bookmarks_page_query = None;
                profile.pending_bookmarks_page = None;
            }
        }
        if let Some(receiver) = &profile.pending_bookmark {
            match receiver.try_recv() {
                Ok(bookmarked) => {
                    profile.bookmarked = bookmarked;
                    profile.pending_bookmark = None;
                }
                Err(TryRecvError::Disconnected) => profile.pending_bookmark = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        Some((
            profile.bookmarked.clone(),
            profile.pending_bookmark.is_some(),
        ))
    }

    pub fn edit_active_bookmark(&mut self, details: BookmarkDetails) {
        if let Some(profile) = &mut self.session
            && profile.bookmarked.is_some()
        {
            profile.pending_bookmark = Some(
                profile
                    .storage
                    .edit_bookmark(profile.bookmark_url.clone(), details),
            );
            profile.history_query.clear();
            profile.history_results.clear();
            profile.pending_history = None;
        }
    }

    pub fn start_bookmarks(&mut self) -> (&[HistoryEntry], bool) {
        let Some(profile) = &mut self.session else {
            return (&[], false);
        };
        if profile.start_bookmarks.is_none() && profile.pending_start_bookmarks.is_none() {
            profile.pending_start_bookmarks = Some(profile.storage.search_history(String::new()));
        }
        if let Some(receiver) = &profile.pending_start_bookmarks {
            match receiver.try_recv() {
                Ok(items) => {
                    profile.start_bookmarks = Some(items);
                    profile.pending_start_bookmarks = None;
                }
                Err(TryRecvError::Disconnected) => {
                    profile.start_bookmarks = Some(Vec::new());
                    profile.pending_start_bookmarks = None;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        (
            profile.start_bookmarks.as_deref().unwrap_or(&[]),
            profile.pending_start_bookmarks.is_some(),
        )
    }

    fn restore_session(&mut self, session: &Session) {
        self.workspaces = session
            .workspaces
            .iter()
            .map(|workspace| Workspace {
                id: workspace.id,
                name: workspace.name.clone(),
                badge: workspace.badge.clone(),
                private: false,
            })
            .collect();
        self.active_workspace = session.active_workspace;
        self.tabs = session
            .tabs
            .iter()
            .map(|saved| {
                let mut tab = Tab::new(
                    saved.id,
                    saved.workspace_id,
                    saved.url.clone(),
                    saved.title.clone(),
                );
                tab.pinned = saved.pinned;
                tab.js_enabled = saved.js_enabled;
                tab.zoom_percent = saved.zoom_percent;
                if !saved.history.is_empty() {
                    tab.history = saved.history.clone();
                    tab.history_index = saved.history_index.min(tab.history.len().saturating_sub(1));
                }
                tab.state = TabState::Hibernated {
                    saved_scroll_y: saved.scroll_y as f32,
                };
                tab.estimated_ram_mb = HIBERNATED_TAB_RAM_MB;
                tab
            })
            .collect();
        self.next_tab_id = self.tabs.iter().map(|tab| tab.id).max().unwrap_or(0) + 1;
        if let Some(primary) = session.primary {
            self.activate_tab(primary);
            self.set_split_tab(session.split);
        }
    }

    pub(super) fn autosave_session(&mut self) {
        if let Some(persistence) = &mut self.session
            && persistence.last_check.elapsed() >= AUTOSAVE_INTERVAL
        {
            persistence.last_check = Instant::now();
            self.save_session();
        }
    }

    fn save_session(&mut self) {
        let workspaces: Vec<SessionWorkspace> = self
            .workspaces
            .iter()
            .filter(|workspace| !workspace.private)
            .map(|workspace| SessionWorkspace {
                id: workspace.id,
                name: workspace.name.clone(),
                badge: workspace.badge.clone(),
            })
            .collect();
        if workspaces.is_empty() {
            return;
        }
        let tabs: Vec<SessionTab> = self
            .tabs
            .iter()
            .filter(|tab| !self.is_workspace_private(tab.workspace_id))
            .map(|tab| {
                let scroll_y = match tab.state {
                    TabState::Hibernated { saved_scroll_y } => saved_scroll_y.round() as i32,
                    _ => self.engine.cached_scroll_y(tab.id).round() as i32,
                };
                SessionTab {
                    id: tab.id,
                    workspace_id: tab.workspace_id,
                    url: tab.url.clone(),
                    title: tab.title.clone(),
                    pinned: tab.pinned,
                    js_enabled: tab.js_enabled,
                    zoom_percent: tab.zoom_percent,
                    scroll_y,
                    history: tab.history.clone(),
                    history_index: tab.history_index,
                }
            })
            .collect();
        let active_workspace = if !self.is_workspace_private(self.active_workspace)
            && workspaces.iter().any(|w| w.id == self.active_workspace)
        {
            self.active_workspace
        } else {
            workspaces[0].id
        };
        let primary = self
            .active_tab_id
            .filter(|id| tabs.iter().any(|t| t.id == *id))
            .or_else(|| tabs.iter().find(|t| t.workspace_id == active_workspace).map(|t| t.id))
            .or_else(|| tabs.first().map(|t| t.id));
        let split = self
            .split_tab_id
            .filter(|id| Some(*id) != primary && tabs.iter().any(|t| t.id == *id));

        let Some(persistence) = &mut self.session else {
            return;
        };
        let session = Session {
            active_workspace,
            primary,
            split,
            workspaces,
            tabs,
        };
        if persistence.last_saved.as_ref() != Some(&session) {
            persistence.storage.save_session(session.clone());
            persistence.last_saved = Some(session);
        }
    }
}

impl Drop for BrowserCore {
    fn drop(&mut self) {
        self.save_session();
    }
}
