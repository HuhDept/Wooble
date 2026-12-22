//! Background streaming Adblock filter list manager (EasyList + EasyPrivacy + Peter Lowe).
//!
//! Downloads standard filter lists into `<profile>/filters/` without blocking the UI thread,
//! then hot-loads them into `wooble-lang`'s compact `.wooble-cache` v3 engine (~4.2 MiB RAM).

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;
use std::time::Duration;

/// Managed filter lists downloaded on user request into `<profile>/filters/`.
const MANAGED_LISTS: &[(&str, &str)] = &[
    ("easylist.txt", "https://easylist.to/easylist/easylist.txt"),
    (
        "easyprivacy.txt",
        "https://easylist.to/easylist/easyprivacy.txt",
    ),
    (
        "peterlowe.txt",
        "https://pgl.yoyo.org/adservers/serverlist.php?hostformat=hosts&showintro=0&mimetype=plaintext",
    ),
];

/// Default managed filters directory beside the browser profile database.
pub fn default_filters_dir() -> PathBuf {
    let db = wooble_storage::database_path();
    match db.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join("filters"),
        _ => PathBuf::from("filters"),
    }
}

/// Discover all already-downloaded `.txt` filter lists inside `dir`.
pub fn installed_filter_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
        })
        .collect();
    files.sort();
    files
}

/// Asynchronous filter-list download coordinator.
pub struct FilterUpdater {
    dir: PathBuf,
    pending: Option<Receiver<Result<Vec<PathBuf>, String>>>,
}

impl Default for FilterUpdater {
    fn default() -> Self {
        Self::new(default_filters_dir())
    }
}

impl FilterUpdater {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir, pending: None }
    }

    pub fn set_dir(&mut self, dir: PathBuf) {
        self.dir = dir;
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn is_updating(&self) -> bool {
        self.pending.is_some()
    }

    /// Return paths to filter files already stored locally on disk.
    pub fn installed_files(&self) -> Vec<PathBuf> {
        installed_filter_files(&self.dir)
    }

    /// Launch a background download of EasyList, EasyPrivacy, and Peter Lowe lists.
    pub fn start_update(&mut self) -> bool {
        if self.pending.is_some() {
            return false;
        }
        let dir = self.dir.clone();
        let (tx, rx) = mpsc::channel();
        self.pending = Some(rx);
        let _ = thread::Builder::new()
            .name("wooble-filter-update".into())
            .spawn(move || {
                let outcome = download_all_lists(&dir);
                let _ = tx.send(outcome);
            });
        true
    }

    /// Poll for completion of an active background update.
    pub fn poll(&mut self) -> Option<Result<Vec<PathBuf>, String>> {
        let rx = self.pending.as_ref()?;
        match rx.try_recv() {
            Ok(result) => {
                self.pending = None;
                Some(result)
            }
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                Some(Err("Filter update worker stopped unexpectedly".into()))
            }
            Err(TryRecvError::Empty) => None,
        }
    }
}

fn download_all_lists(dir: &Path) -> Result<Vec<PathBuf>, String> {
    fs::create_dir_all(dir).map_err(|err| format!("Cannot create filters dir: {err}"))?;
    let config = ureq::Agent::config_builder()
        .user_agent("Wooble/0.2")
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(25)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .build();
    let agent = ureq::Agent::new_with_config(config);

    let mut updated = Vec::new();
    let mut errors = Vec::new();
    for &(filename, url) in MANAGED_LISTS {
        let dest = dir.join(filename);
        match fetch_to_file(&agent, url, &dest) {
            Ok(()) => updated.push(dest),
            Err(err) => errors.push(format!("{filename}: {err}")),
        }
    }

    if updated.is_empty() {
        Err(errors.join("; "))
    } else {
        Ok(installed_filter_files(dir))
    }
}

fn fetch_to_file(agent: &ureq::Agent, url: &str, dest: &Path) -> Result<(), String> {
    let mut response = agent.get(url).call().map_err(|err| err.to_string())?;
    let temp = dest.with_extension(format!("txt.{}.tmp", std::process::id()));
    let write_res: io::Result<()> = (|| {
        let mut reader = response.body_mut().as_reader();
        let mut file = io::BufWriter::new(fs::File::create(&temp)?);
        let mut buf = [0u8; 32 * 1024];
        let mut total = 0usize;
        // Safety cap: 16 MiB per filter list.
        const MAX_LIST_BYTES: usize = 16 * 1024 * 1024;
        loop {
            let n = reader.read(&mut buf)?;
            // A hotel or office network may answer with its sign-in page instead of the list.
            if total == 0 && (n == 0 || buf[..n].trim_ascii_start().starts_with(b"<")) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "the answer is not a filter list"));
            }
            if n == 0 {
                break;
            }
            total = total.saturating_add(n);
            if total > MAX_LIST_BYTES {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "filter list exceeded 16 MiB safety limit",
                ));
            }
            file.write_all(&buf[..n])?;
        }
        file.flush()?;
        drop(file);
        fs::rename(&temp, dest)
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&temp);
    }
    write_res.map_err(|err| err.to_string())
}
