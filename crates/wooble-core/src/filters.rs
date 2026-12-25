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

struct UpdateOutcome {
    result: Result<Vec<PathBuf>, String>,
    partial_errors: Vec<String>,
}

/// Asynchronous filter-list download coordinator.
pub struct FilterUpdater {
    dir: PathBuf,
    pending: Option<Receiver<UpdateOutcome>>,
    last_errors: Vec<String>,
}

impl Default for FilterUpdater {
    fn default() -> Self {
        Self::new(default_filters_dir())
    }
}

impl FilterUpdater {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            pending: None,
            last_errors: Vec::new(),
        }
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

    /// Errors from individual lists that failed during an otherwise partial update.
    pub fn last_errors(&self) -> &[String] {
        &self.last_errors
    }

    /// Take and clear any partial-failure errors recorded by the last `poll()`.
    pub fn take_errors(&mut self) -> Vec<String> {
        std::mem::take(&mut self.last_errors)
    }

    /// Launch a background download of EasyList, EasyPrivacy, and Peter Lowe lists.
    pub fn start_update(&mut self) -> bool {
        if self.pending.is_some() {
            return false;
        }
        self.last_errors.clear();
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
            Ok(outcome) => {
                self.pending = None;
                self.last_errors = outcome.partial_errors;
                Some(outcome.result)
            }
            Err(TryRecvError::Disconnected) => {
                self.pending = None;
                self.last_errors.clear();
                Some(Err("Filter update worker stopped unexpectedly".into()))
            }
            Err(TryRecvError::Empty) => None,
        }
    }
}

fn download_all_lists(dir: &Path) -> UpdateOutcome {
    if let Err(err) = fs::create_dir_all(dir) {
        return UpdateOutcome {
            result: Err(format!("Cannot create filters dir: {err}")),
            partial_errors: Vec::new(),
        };
    }
    let config = ureq::Agent::config_builder()
        .user_agent("Wooble/0.2")
        .https_only(true)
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
        UpdateOutcome {
            result: Err(errors.join("; ")),
            partial_errors: Vec::new(),
        }
    } else {
        UpdateOutcome {
            result: Ok(installed_filter_files(dir)),
            partial_errors: errors,
        }
    }
}

fn fetch_to_file(agent: &ureq::Agent, url: &str, dest: &Path) -> Result<(), String> {
    let mut response = agent.get(url).call().map_err(|err| err.to_string())?;
    let temp = dest.with_extension(format!("txt.{}.tmp", std::process::id()));
    let write_res: io::Result<()> = (|| {
        let mut reader = response.body_mut().as_reader();
        let mut file = io::BufWriter::new(fs::File::create(&temp)?);
        copy_validated_filter_list(&mut reader, &mut file)?;
        file.flush()?;
        drop(file);
        fs::rename(&temp, dest)
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&temp);
    }
    write_res.map_err(|err| err.to_string())
}

/// Stream a filter list from `reader` into `writer`, rejecting empty responses,
/// captive-portal HTML responses (even after UTF-8 BOM or multi-chunk whitespace),
/// and files exceeding the 16 MiB safety cap.
fn copy_validated_filter_list(reader: &mut impl Read, writer: &mut impl Write) -> io::Result<()> {
    const UTF8_BOM: &[u8; 3] = b"\xEF\xBB\xBF";
    const MAX_LIST_BYTES: usize = 16 * 1024 * 1024;

    let mut buf = [0u8; 32 * 1024];
    let mut total = 0usize;
    let mut bom_prefix = [0u8; 3];
    let mut bom_len = 0usize;
    let mut bom_resolved = false;
    let mut saw_non_ws = false;

    let check_bytes = |slice: &[u8], saw_non_ws: &mut bool| -> io::Result<()> {
        if *saw_non_ws {
            return Ok(());
        }
        for &b in slice {
            if b.is_ascii_whitespace() {
                continue;
            }
            if b == b'<' {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "the answer is not a filter list",
                ));
            }
            *saw_non_ws = true;
            break;
        }
        Ok(())
    };

    loop {
        let n = reader.read(&mut buf)?;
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

        let chunk = &buf[..n];
        if !bom_resolved {
            let take = (3 - bom_len).min(chunk.len());
            bom_prefix[bom_len..bom_len + take].copy_from_slice(&chunk[..take]);
            bom_len += take;
            let rest = &chunk[take..];

            if !UTF8_BOM[..bom_len].eq(&bom_prefix[..bom_len]) {
                // Prefix cannot be a UTF-8 BOM; inspect buffered bytes + rest.
                bom_resolved = true;
                check_bytes(&bom_prefix[..bom_len], &mut saw_non_ws)?;
                check_bytes(rest, &mut saw_non_ws)?;
            } else if bom_len == 3 {
                // Matched full UTF-8 BOM; skip it when checking the first non-whitespace byte.
                bom_resolved = true;
                check_bytes(rest, &mut saw_non_ws)?;
            }
        } else {
            check_bytes(chunk, &mut saw_non_ws)?;
        }

        writer.write_all(chunk)?;
    }

    if !bom_resolved && bom_len > 0 {
        check_bytes(&bom_prefix[..bom_len], &mut saw_non_ws)?;
    }
    if !saw_non_ws {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the answer is not a filter list",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct OneByteReader<'a> {
        data: &'a [u8],
        pos: usize,
    }

    impl Read for OneByteReader<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.pos >= self.data.len() || buf.is_empty() {
                return Ok(0);
            }
            buf[0] = self.data[self.pos];
            self.pos += 1;
            Ok(1)
        }
    }

    #[test]
    fn filter_list_validation_rejects_bom_and_chunked_html_and_empty() {
        for bad in [
            &b""[..],
            b"   \r\n\t  ",
            b"\xEF\xBB\xBF",
            b"\xEF\xBB\xBF   \n",
            b"<html><body>Sign in</body></html>",
            b"\xEF\xBB\xBF<html><body>Captive portal</body></html>",
            b"\xEF\xBB\xBF  \r\n\t<!DOCTYPE html>",
        ] {
            let mut reader = OneByteReader { data: bad, pos: 0 };
            let mut out = Vec::new();
            let err = copy_validated_filter_list(&mut reader, &mut out).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidData, "input: {bad:?}");
        }

        for good in [
            &b"! Title: EasyList\n||ads.example^\n"[..],
            b"\xEF\xBB\xBF! Title: EasyList\n||ads.example^\n",
            b"\xEF\xBB\xBF   \n||ads.example^\n",
        ] {
            let mut reader = OneByteReader { data: good, pos: 0 };
            let mut out = Vec::new();
            copy_validated_filter_list(&mut reader, &mut out).expect("valid filter list");
            assert_eq!(out, good);
        }
    }

    #[test]
    fn filter_updater_surfaces_partial_failures() {
        let mut updater = FilterUpdater::new(PathBuf::from("nonexistent"));
        let (tx, rx) = mpsc::channel();
        updater.pending = Some(rx);
        tx.send(UpdateOutcome {
            result: Ok(vec![PathBuf::from("easylist.txt")]),
            partial_errors: vec!["peterlowe.txt: HTTP 503".into()],
        })
        .unwrap();

        let files = updater.poll().expect("outcome").expect("partial ok");
        assert_eq!(files, vec![PathBuf::from("easylist.txt")]);
        assert_eq!(updater.last_errors(), &["peterlowe.txt: HTTP 503"]);
        assert_eq!(updater.take_errors(), vec!["peterlowe.txt: HTTP 503"]);
        assert!(updater.last_errors().is_empty());
    }

    #[test]
    fn https_only_agent_rejects_plain_http_filter_list() {
        let config = ureq::Agent::config_builder()
            .user_agent("Wooble/0.2")
            .https_only(true)
            .build();
        let agent = ureq::Agent::new_with_config(config);
        let dest = std::env::temp_dir().join(format!("wooble_filter_http_{}.txt", std::process::id()));
        let err = fetch_to_file(&agent, "http://127.0.0.1:1/easylist.txt", &dest).unwrap_err();
        assert!(!err.is_empty());
        assert!(!dest.exists());
    }
}
