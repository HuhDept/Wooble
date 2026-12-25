use std::cell::RefCell;
use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::{BufReader, Read as _, Write as _};
use std::path::Path;

use html5ever::tokenizer::{
    BufferQueue, CharacterTokens, EndTag, StartTag, TagToken, Token, TokenSink, TokenSinkResult,
    Tokenizer,
};
use rusqlite::{Connection, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::Result;

const MAX_BOOKMARKS_FILE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Deserialize, Serialize)]
struct Bookmark {
    url: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    folder: String,
    #[serde(default)]
    tags: String,
}

pub(super) fn import(db: &mut Connection, file: &Path) -> Result<usize> {
    let mut entries: Vec<Bookmark> = if is_json(file) {
        let opened = std::fs::File::open(file)?;
        if opened.metadata()?.len() > MAX_BOOKMARKS_FILE_BYTES {
            return Err("Bookmark file exceeds maximum allowed size".into());
        }
        let mut reader = BufReader::new(opened.take(MAX_BOOKMARKS_FILE_BYTES + 1));
        let parsed: Vec<Bookmark> = serde_json::from_reader(&mut reader)?;
        if reader.get_ref().limit() == 0 {
            return Err("Bookmark file exceeds maximum allowed size".into());
        }
        parsed
    } else {
        let opened = std::fs::File::open(file)?;
        if opened.metadata()?.len() > MAX_BOOKMARKS_FILE_BYTES {
            return Err("Bookmark file exceeds maximum allowed size".into());
        }
        let mut html = String::new();
        opened
            .take(MAX_BOOKMARKS_FILE_BYTES + 1)
            .read_to_string(&mut html)?;
        if html.len() as u64 > MAX_BOOKMARKS_FILE_BYTES {
            return Err("Bookmark file exceeds maximum allowed size".into());
        }
        parse_html(&html)
    };
    entries.retain(|entry| {
        url::Url::parse(&entry.url).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
    });
    for entry in &mut entries {
        let trimmed = entry.title.trim();
        entry.title = if trimmed.is_empty() {
            entry.url.clone()
        } else {
            trimmed.to_owned()
        };
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut distinct = HashSet::with_capacity(entries.len());
    for entry in &entries {
        tx.execute(
            "INSERT INTO bookmarks(url, title, folder, tags) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(url) DO UPDATE SET
               title = CASE WHEN length(excluded.title) > 0 THEN excluded.title ELSE bookmarks.title END,
               folder = CASE WHEN length(excluded.folder) > 0 THEN excluded.folder ELSE bookmarks.folder END,
               tags = CASE WHEN length(excluded.tags) > 0 THEN excluded.tags ELSE bookmarks.tags END",
            params![entry.url, entry.title, entry.folder, entry.tags],
        )?;
        distinct.insert(entry.url.as_str());
    }
    tx.commit()?;
    Ok(distinct.len())
}

pub(super) fn export(db: &Connection, file: &Path) -> Result<usize> {
    let mut entries = db
        .prepare("SELECT url, title, folder, tags FROM bookmarks ORDER BY id")?
        .query_map([], |row| {
            Ok(Bookmark {
                url: row.get(0)?,
                title: row.get(1)?,
                folder: row.get(2)?,
                tags: row.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    entries.sort_by(|a, b| folder_components(&a.folder).cmp(folder_components(&b.folder)));
    let bytes = if is_json(file) {
        serde_json::to_vec_pretty(&entries)?
    } else {
        export_html(&entries).into_bytes()
    };
    write_atomic(file, &bytes)?;
    Ok(entries.len())
}

fn folder_components(folder: &str) -> impl Iterator<Item = &str> {
    folder.split('/').filter(|name| !name.is_empty())
}

fn write_atomic(target: &Path, bytes: &[u8]) -> Result<()> {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(target).map_err(|error| error.error)?;
    Ok(())
}

fn is_json(file: &Path) -> bool {
    file.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
}

#[derive(Default)]
struct NetscapeBookmarks {
    bookmarks: Vec<Bookmark>,
    folders: Vec<String>,
    folder_name: String,
    reading_folder: bool,
    next_folder: Option<String>,
    current: Option<Bookmark>,
    ignored_tag: Option<&'static str>,
}

impl NetscapeBookmarks {
    fn finish_current(&mut self) {
        if let Some(mut bookmark) = self.current.take() {
            let title = bookmark.title.trim();
            bookmark.title = if title.is_empty() {
                bookmark.url.clone()
            } else {
                title.to_owned()
            };
            self.bookmarks.push(bookmark);
        }
    }
}

struct NetscapeSink(RefCell<NetscapeBookmarks>);

impl TokenSink for NetscapeSink {
    type Handle = ();

    fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
        let mut parser = self.0.borrow_mut();
        match token {
            TagToken(tag) => {
                let name = tag.name.as_ref();
                if let Some(ignored) = parser.ignored_tag {
                    if tag.kind == EndTag && name == ignored {
                        parser.ignored_tag = None;
                    }
                    return TokenSinkResult::Continue;
                }
                match (tag.kind, name) {
                    (StartTag, "script") => {
                        parser.ignored_tag = Some("script");
                    }
                    (StartTag, "style") => {
                        parser.ignored_tag = Some("style");
                    }
                    (StartTag, "h3") => {
                        parser.finish_current();
                        parser.folder_name.clear();
                        parser.reading_folder = true;
                    }
                    (EndTag, "h3") => {
                        parser.reading_folder = false;
                        parser.next_folder = Some(parser.folder_name.trim().to_owned());
                    }
                    (StartTag, "dl") => {
                        parser.finish_current();
                        parser.reading_folder = false;
                        let folder = parser.next_folder.take().unwrap_or_default();
                        parser.folders.push(folder);
                    }
                    (EndTag, "dl") => {
                        parser.finish_current();
                        parser.reading_folder = false;
                        parser.next_folder = None;
                        parser.folders.pop();
                    }
                    (StartTag, "a") => {
                        parser.finish_current();
                        parser.reading_folder = false;
                        parser.next_folder = None;
                        let attr = |attr_name| {
                            tag.attrs
                                .iter()
                                .find(|attr| &*attr.name.local == attr_name)
                                .map(|attr| attr.value.to_string())
                                .unwrap_or_default()
                        };
                        parser.current = Some(Bookmark {
                            url: attr("href"),
                            title: String::new(),
                            folder: parser
                                .folders
                                .iter()
                                .filter(|name| !name.is_empty())
                                .cloned()
                                .collect::<Vec<_>>()
                                .join("/"),
                            tags: attr("tags"),
                        });
                    }
                    (EndTag, "a") => {
                        parser.finish_current();
                    }
                    _ => {}
                }
            }
            CharacterTokens(text) => {
                if parser.ignored_tag.is_some() {
                    return TokenSinkResult::Continue;
                }
                if parser.reading_folder {
                    parser.folder_name.push_str(&text);
                } else if let Some(bookmark) = &mut parser.current {
                    bookmark.title.push_str(&text);
                }
            }
            _ => {}
        }
        TokenSinkResult::Continue
    }
}

fn parse_html(html: &str) -> Vec<Bookmark> {
    let input = BufferQueue::default();
    input.push_back(html.into());
    let tokenizer = Tokenizer::new(NetscapeSink(RefCell::default()), Default::default());
    let _ = tokenizer.feed(&input);
    tokenizer.end();
    let mut inner = tokenizer.sink.0.into_inner();
    inner.finish_current();
    inner.bookmarks
}

fn export_html(entries: &[Bookmark]) -> String {
    let mut html = String::from(
        "<!DOCTYPE NETSCAPE-Bookmark-file-1>\n<META HTTP-EQUIV=\"Content-Type\" CONTENT=\"text/html; charset=UTF-8\">\n<TITLE>Bookmarks</TITLE>\n<H1>Bookmarks</H1>\n<DL><p>\n",
    );
    let mut open_folders: Vec<&str> = Vec::new();
    for entry in entries {
        let folders: Vec<_> = entry
            .folder
            .split('/')
            .filter(|name| !name.is_empty())
            .collect();
        let common = open_folders
            .iter()
            .zip(&folders)
            .take_while(|(old, new)| old == new)
            .count();
        for _ in common..open_folders.len() {
            html.push_str("</DL><p>\n");
        }
        for folder in &folders[common..] {
            let _ = writeln!(html, "<DT><H3>{}</H3>\n<DL><p>", escape(folder));
        }
        let _ = writeln!(
            html,
            "<DT><A HREF=\"{}\" TAGS=\"{}\">{}</A>",
            escape(&entry.url),
            escape(&entry.tags),
            escape(&entry.title),
        );
        open_folders = folders;
    }
    for _ in 0..=open_folders.len() {
        html.push_str("</DL><p>\n");
    }
    html
}

fn escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Storage;

    #[test]
    fn html_export_sorts_folders_hierarchically_without_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("profile.sqlite3");
        let (storage, _) = Storage::open(&db_path).unwrap();

        let json_in = dir.path().join("in.json");
        std::fs::write(
            &json_in,
            r#"[
                {"url": "https://work2.test/", "title": "Work 2 item", "folder": "Work 2"},
                {"url": "https://work.test/", "title": "Work root", "folder": "Work"},
                {"url": "https://sub.test/", "title": "Work sub", "folder": "Work/Sub"}
            ]"#,
        )
        .unwrap();
        assert_eq!(storage.transfer_bookmarks(json_in, true).recv().unwrap().unwrap(), 3);

        let html_out = dir.path().join("out.html");
        std::fs::write(&html_out, "stale").unwrap();
        assert_eq!(storage.transfer_bookmarks(html_out.clone(), false).recv().unwrap().unwrap(), 3);

        let exported = std::fs::read_to_string(&html_out).unwrap();
        assert_eq!(exported.matches("<H3>Work</H3>").count(), 1, "{exported}");
        assert_eq!(exported.matches("<H3>Sub</H3>").count(), 1, "{exported}");
        assert_eq!(exported.matches("<H3>Work 2</H3>").count(), 1, "{exported}");

        let reparsed = parse_html(&exported);
        assert_eq!(reparsed.len(), 3);
        assert!(reparsed.iter().any(|b| b.url == "https://work.test/" && b.folder == "Work"));
        assert!(reparsed.iter().any(|b| b.url == "https://sub.test/" && b.folder == "Work/Sub"));
        assert!(reparsed.iter().any(|b| b.url == "https://work2.test/" && b.folder == "Work 2"));
    }

    #[test]
    fn json_import_defaults_missing_title_preserves_metadata_and_deduplicates_count() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("profile.sqlite3");
        let (storage, _) = Storage::open(&db_path).unwrap();

        let first = dir.path().join("first.json");
        std::fs::write(
            &first,
            r#"[
                {"url": "https://a.test/", "title": "Site A", "folder": "Dev", "tags": "rust"},
                {"url": "https://a.test/", "title": "   ", "folder": "", "tags": ""}
            ]"#,
        )
        .unwrap();
        assert_eq!(storage.transfer_bookmarks(first, true).recv().unwrap().unwrap(), 1);

        let second = dir.path().join("second.json");
        std::fs::write(
            &second,
            r#"[
                {"url": "https://a.test/"},
                {"url": "https://notitle.test/", "folder": "News"}
            ]"#,
        )
        .unwrap();
        assert_eq!(storage.transfer_bookmarks(second, true).recv().unwrap().unwrap(), 2);

        let bookmarks = storage.list_bookmarks(String::new()).recv().unwrap();
        let a = bookmarks.iter().find(|b| b.url == "https://a.test/").unwrap();
        assert_eq!(a.folder, "Dev");
        assert_eq!(a.tags, "rust");
        let no_title = bookmarks.iter().find(|b| b.url == "https://notitle.test/").unwrap();
        assert_eq!(no_title.title, "https://notitle.test/");
        assert_eq!(no_title.folder, "News");
    }

    #[test]
    fn netscape_parser_ignores_script_style_flushes_eof_and_clears_orphan_folder() {
        let html = r#"
            <DL>
                <DT><H3>Orphan</H3>
                <DT><A HREF="https://orphan.test/">Direct<script>alert("x")</script><style>a{color:red}</style></A>
                <DL><DT><A HREF="https://nested.test/">Nested</A></DL>
                <DT><A HREF="https://unclosed.test/">Unclosed title"#;
        let parsed = parse_html(html);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].url, "https://orphan.test/");
        assert_eq!(parsed[0].title, "Direct");
        assert_eq!(parsed[0].folder, "");
        assert_eq!(parsed[1].url, "https://nested.test/");
        assert_eq!(parsed[1].folder, "");
        assert_eq!(parsed[2].url, "https://unclosed.test/");
        assert_eq!(parsed[2].title, "Unclosed title");
    }
}
