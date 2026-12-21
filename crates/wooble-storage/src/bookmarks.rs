use std::cell::RefCell;
use std::fmt::Write as _;
use std::path::Path;

use html5ever::tokenizer::{
    BufferQueue, CharacterTokens, EndTag, StartTag, TagToken, Token, TokenSink, TokenSinkResult,
    Tokenizer,
};
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};

use crate::Result;

#[derive(Debug, Deserialize, Serialize)]
struct Bookmark {
    url: String,
    title: String,
    #[serde(default)]
    folder: String,
    #[serde(default)]
    tags: String,
}

pub(super) fn import(db: &mut Connection, file: &Path) -> Result<usize> {
    let mut entries: Vec<Bookmark> = if is_json(file) {
        serde_json::from_reader(std::fs::File::open(file)?)?
    } else {
        parse_html(&std::fs::read_to_string(file)?)
    };
    entries.retain(|entry| {
        url::Url::parse(&entry.url).is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
    });
    let tx = db.transaction()?;
    for entry in &entries {
        tx.execute(
            "INSERT INTO bookmarks(url, title, folder, tags) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(url) DO UPDATE SET title = excluded.title, folder = excluded.folder, tags = excluded.tags",
            params![entry.url, entry.title, entry.folder, entry.tags],
        )?;
    }
    tx.commit()?;
    Ok(entries.len())
}

pub(super) fn export(db: &Connection, file: &Path) -> Result<usize> {
    let entries = db
        .prepare("SELECT url, title, folder, tags FROM bookmarks ORDER BY folder, id")?
        .query_map([], |row| {
            Ok(Bookmark {
                url: row.get(0)?,
                title: row.get(1)?,
                folder: row.get(2)?,
                tags: row.get(3)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if is_json(file) {
        std::fs::write(file, serde_json::to_vec_pretty(&entries)?)?;
    } else {
        std::fs::write(file, export_html(&entries))?;
    }
    Ok(entries.len())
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
}

struct NetscapeSink(RefCell<NetscapeBookmarks>);

impl TokenSink for NetscapeSink {
    type Handle = ();

    fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
        let mut parser = self.0.borrow_mut();
        match token {
            TagToken(tag) => match (tag.kind, tag.name.as_ref()) {
                (StartTag, "h3") => {
                    parser.folder_name.clear();
                    parser.reading_folder = true;
                }
                (EndTag, "h3") => {
                    parser.reading_folder = false;
                    parser.next_folder = Some(parser.folder_name.trim().to_owned());
                }
                (StartTag, "dl") => {
                    let folder = parser.next_folder.take().unwrap_or_default();
                    parser.folders.push(folder);
                }
                (EndTag, "dl") => {
                    parser.folders.pop();
                }
                (StartTag, "a") => {
                    let attr = |name| {
                        tag.attrs
                            .iter()
                            .find(|attr| &*attr.name.local == name)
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
                    if let Some(mut bookmark) = parser.current.take() {
                        let title = bookmark.title.trim();
                        bookmark.title = if title.is_empty() {
                            bookmark.url.clone()
                        } else {
                            title.to_owned()
                        };
                        parser.bookmarks.push(bookmark);
                    }
                }
                _ => {}
            },
            CharacterTokens(text) => {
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
    tokenizer.sink.0.into_inner().bookmarks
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
