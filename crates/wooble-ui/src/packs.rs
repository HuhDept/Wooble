//! Ready-made packs: `.wbl` files beside the settings that an `import` line switches on.

use std::path::PathBuf;

use egui::{RichText, Ui};
use wooble_core::BrowserCore;
use wooble_lang::lexer::{Token, TokenKind, tokenize};
use wooble_lang::{WoobleRuntime, edit};
use wooble_types::{ScriptEngine, ThemeConfig, tr};

use crate::icons::{self, Icon};
use crate::settings::{Config, SettingsState};
use crate::theme::UiPalette;

const MAX_BYTES: u64 = 1024 * 1024;

struct Pack {
    path: &'static str,
    name: (&'static str, &'static str),
    about: (&'static str, &'static str),
    source: &'static str,
}

const PACKS: &[Pack] = &[
    Pack {
        path: "packs/quick-search.wbl",
        name: ("Быстрый поиск", "Quick search"),
        about: ("В адресной строке: w слово — Википедия, yt — YouTube, map — карты, tr — перевод", "In the address bar: w word for Wikipedia, yt for YouTube, map for maps, tr for translation"),
        source: r#"// Short words for the address bar, for example `w moon`.
search "w" => "https://www.wikipedia.org/search-redirect.php?search=%s"
search "yt" => "https://www.youtube.com/results?search_query=%s"
search "map" => "https://www.openstreetmap.org/search?query=%s"
search "tr" => "https://translate.google.com/?sl=auto&text=%s"
"#,
    },
    Pack {
        path: "packs/calm-youtube.wbl",
        name: ("Спокойный YouTube", "Calm YouTube"),
        about: ("Без Shorts, колонки рекомендаций и заставок в конце видео", "No Shorts, no recommendations beside the video, no tiles at its end"),
        source: r#"// YouTube without what pulls you further.
site "youtube.com" {
    css: """
ytd-reel-shelf-renderer, ytd-rich-shelf-renderer[is-shorts], a[title="Shorts"],
#related, .ytp-endscreen-content, .ytp-ce-element { display: none !important; }
"""
}
"#,
    },
    Pack {
        path: "packs/developer.wbl",
        name: ("Для разработчика", "For developers"),
        about: ("Поиск gh, mdn, npm, crates, so. Вкладки localhost не засыпают", "Searches gh, mdn, npm, crates, so. Tabs of localhost stay awake"),
        source: r#"// Searches for code and documentation, for example `mdn flex`.
search "gh" => "https://github.com/search?q=%s"
search "mdn" => "https://developer.mozilla.org/en-US/search?q=%s"
search "npm" => "https://www.npmjs.com/search?q=%s"
search "crates" => "https://crates.io/search?q=%s"
search "so" => "https://stackoverflow.com/search?q=%s"
command "localhost:3000" => tabs.open("http://localhost:3000")
command "localhost:5173" => tabs.open("http://localhost:5173")
command "localhost:8080" => tabs.open("http://localhost:8080")
site ["localhost", "127.0.0.1"] { sleep: false }
"#,
    },
];

/// High-impact capabilities detected in an untrusted `.wbl` pack before connecting it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct PackCapabilities {
    scripts: bool,
    redirects: bool,
    allow_requests: bool,
    css: bool,
    search: bool,
    bindings: bool,
}

/// A file the user picked, before it is connected.
struct Candidate {
    name: String,
    source: String,
    contents: String,
    caps: PackCapabilities,
    theme: Option<ThemeConfig>,
}

enum Request {
    Connect(&'static Pack),
    Disconnect(String),
    Pick,
    ConnectPicked,
}

#[derive(Default)]
pub(crate) struct Packs {
    candidate: Option<Candidate>,
    request: Option<Request>,
    cached_source: String,
    cached_imports: Vec<String>,
    imports_ready: bool,
}

impl Packs {
    fn imports<'a>(&'a mut self, text: &str) -> &'a [String] {
        if !self.imports_ready || self.cached_source != text {
            self.cached_source.clear();
            self.cached_source.push_str(text);
            self.cached_imports = edit::imports(text);
            self.imports_ready = true;
        }
        &self.cached_imports
    }

    pub(crate) fn rows(&mut self, ui: &mut Ui, text: &str, palette: &UiPalette) {
        let imports = self.imports(text).to_vec();
        for pack in PACKS {
            let mut on = imports.iter().any(|path| path == pack.path);
            let row = ui.checkbox(&mut on, tr(pack.name.0, pack.name.1));
            if row.changed() {
                self.request = Some(if on { Request::Connect(pack) } else { Request::Disconnect(pack.path.into()) });
            }
            ui.label(RichText::new(tr(pack.about.0, pack.about.1)).small().color(palette.muted));
        }
        for path in imports.iter().filter(|path| PACKS.iter().all(|pack| pack.path != *path)) {
            ui.horizontal(|ui| {
                if icons::button(ui, Icon::Close, 22.0, true, false, palette, tr("Отключить. Сам файл останется", "Disconnect. The file itself stays")).clicked() {
                    self.request = Some(Request::Disconnect(path.clone()));
                }
                ui.label(path);
            });
        }
        let Some(candidate) = &self.candidate else {
            if ui.button(tr("Подключить файл…", "Connect a file…")).clicked() {
                self.request = Some(Request::Pick);
            }
            return;
        };
        ui.add_space(4.0);
        ui.label(RichText::new(tr!("Подключить «{}»?", "Connect “{}”?", candidate.name)).strong().color(palette.fg));
        ui.label(&candidate.contents);
        let caps = candidate.caps;
        if caps.scripts {
            let warning = tr(
                "Выполняет свои скрипты на страницах: они видят всё, что на них написано и введено. Подключайте, только если доверяете автору.",
                "Runs its own scripts on pages: they see everything that is written and typed there. Connect it only if you trust its author.",
            );
            ui.label(RichText::new(warning).color(palette.danger));
        }
        if caps.redirects {
            let warning = tr(
                "Перенаправляет сетевые запросы на другие адреса (redirect). Подключайте, только если доверяете автору.",
                "Redirects network requests to other addresses (redirect). Connect it only if you trust its author.",
            );
            ui.label(RichText::new(warning).color(palette.danger));
        }
        if caps.allow_requests {
            let warning = tr(
                "Содержит правила allow(): может разрешать запросы в обход списков блокировки.",
                "Contains allow() rules: can allow requests that bypass blocklists.",
            );
            ui.label(RichText::new(warning).color(palette.danger));
        }
        if caps.css {
            let warning = tr(
                "Внедряет свой CSS на сайты: может скрывать или подменять элементы страниц.",
                "Injects custom CSS into sites: can hide or alter page elements.",
            );
            ui.label(RichText::new(warning).color(palette.warning));
        }
        if caps.search {
            let warning = tr(
                "Добавляет или переопределяет поисковые системы адресной строки.",
                "Adds or overrides address-bar search engines.",
            );
            ui.label(RichText::new(warning).color(palette.warning));
        }
        if caps.bindings {
            let warning = tr(
                "Добавляет или переопределяет сочетания клавиш браузера.",
                "Adds or overrides browser keyboard shortcuts.",
            );
            ui.label(RichText::new(warning).color(palette.warning));
        }
        ui.horizontal(|ui| {
            if ui.button(tr("Подключить", "Connect")).clicked() {
                self.request = Some(Request::ConnectPicked);
            }
            if ui.button(tr("Отмена", "Cancel")).clicked() {
                self.candidate = None;
            }
        });
    }
}

fn is_ident(token: &Token, name: &str) -> bool {
    matches!(&token.kind, TokenKind::Ident(word) if word == name)
}

fn inspect_capabilities(source: &str, script: &WoobleRuntime) -> PackCapabilities {
    let tokens = tokenize(source).unwrap_or_default();
    let mut caps = PackCapabilities {
        scripts: edit::runs_scripts(source),
        search: !script.search_engines().is_empty(),
        bindings: !script.bindings().is_empty(),
        ..PackCapabilities::default()
    };
    for pair in tokens.windows(2) {
        let [first, second] = pair else { continue };
        if is_ident(first, "redirect") && second.kind == TokenKind::LParen {
            caps.redirects = true;
        }
        if is_ident(first, "allow") && second.kind == TokenKind::LParen {
            caps.allow_requests = true;
        }
        if (is_ident(first, "inject_css") && second.kind == TokenKind::LParen)
            || (is_ident(first, "css") && second.kind == TokenKind::Colon)
        {
            caps.css = true;
        }
    }
    caps
}

/// Read a pack and say what it does. The error is for the user.
fn examine(name: String, source: String) -> Result<Candidate, String> {
    if edit::needs_files(&source) {
        return Err(tr("Этот файл сам подключает другие. Добавьте строку import в код настроек вручную", "This file connects other files itself. Add an import line to the settings code by hand").into());
    }
    let script = WoobleRuntime::compile(&source).map_err(|errors| tr!("В файле ошибка: {}", "The file has an error: {}", errors[0]))?;
    let theme = edit::has_theme(&source).then(|| script.theme().clone());
    let caps = inspect_capabilities(&source, &script);
    let mut contents = Vec::new();
    for (count, label) in [
        (script.rule_count(), tr("правил", "rules")),
        (script.commands().len(), tr("команд", "commands")),
        (script.search_engines().len(), tr("поисков", "searches")),
        (script.bindings().len(), tr("сочетаний клавиш", "shortcuts")),
        (script.workspaces().len(), tr("пространств", "workspaces")),
    ] {
        if count > 0 {
            contents.push(format!("{label}: {count}"));
        }
    }
    if theme.is_some() {
        contents.push(tr("тема, заменит вашу", "a theme, replaces yours").into());
    }
    let contents = if contents.is_empty() { tr("В файле пусто", "The file is empty").into() } else { contents.join(", ") };
    Ok(Candidate { name, contents, caps, theme, source })
}

impl SettingsState {
    /// Do what the user asked for in the list of packs.
    pub(crate) fn change_packs(&mut self, core: &mut BrowserCore, script: &mut dyn ScriptEngine, config: &mut Config) {
        match self.packs.request.take() {
            None => {}
            Some(Request::Connect(pack)) => {
                // The user may have changed the file, so an existing one stays.
                let file = config.path.with_file_name(pack.path);
                let written = if file.exists() { Ok(()) } else { write_new(&file, pack.source) };
                self.connect(core, script, config, pack.path, written, None);
            }
            Some(Request::Disconnect(path)) => {
                let edited = edit::without_import(config.text, &path);
                self.commit_pack(core, script, config, edited);
            }
            Some(Request::Pick) => {
                let Some(path) = rfd::FileDialog::new().add_filter("Wooble", &["wbl"]).pick_file() else { return };
                let name = path.file_stem().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
                let read = match std::fs::metadata(&path) {
                    Ok(info) if info.len() > MAX_BYTES => Err(tr("Файл слишком большой", "The file is too large").into()),
                    _ => std::fs::read_to_string(&path).map_err(|error| tr!("Файл не прочитан: {error}", "The file was not read: {error}")),
                };
                match read.and_then(|source| examine(name, source)) {
                    Ok(candidate) => self.packs.candidate = Some(candidate),
                    Err(message) => core.push_toast(message),
                }
            }
            Some(Request::ConnectPicked) => {
                let Some(candidate) = self.packs.candidate.take() else { return };
                let (path, file) = free_name(config, &candidate.name);
                let written = write_new(&file, &candidate.source);
                if !self.connect(core, script, config, &path, written, candidate.theme) {
                    let _ = std::fs::remove_file(file);
                }
            }
        }
    }

    fn connect(
        &mut self,
        core: &mut BrowserCore,
        script: &mut dyn ScriptEngine,
        config: &mut Config,
        path: &str,
        written: std::io::Result<()>,
        theme: Option<ThemeConfig>,
    ) -> bool {
        if let Err(error) = written {
            core.push_toast(tr!("Файл набора не записан: {error}", "The file of the pack was not written: {error}"));
            return false;
        }
        // The import comes first and the user's own theme after it, so the theme of the pack is copied.
        let mut edited = Ok(config.text.clone());
        if let Some(theme) = theme {
            edited = edit::with_theme_change(config.text, script.theme(), &theme, script.theme_mode());
        }
        self.commit_pack(core, script, config, edited.and_then(|source| edit::with_import(&source, path)))
    }

    /// The text of the user has no mistake when a pack does not fit it, so only a message is shown.
    fn commit_pack(
        &mut self,
        core: &mut BrowserCore,
        script: &mut dyn ScriptEngine,
        config: &mut Config,
        edited: Result<String, Vec<wooble_types::LangDiagnostic>>,
    ) -> bool {
        let done = self.commit(core, script, config, edited);
        if !done {
            let errors = std::mem::take(config.diagnostics);
            let reason = errors.first().map(ToString::to_string).unwrap_or_default();
            core.push_toast(tr!("Не получилось: {reason}", "It did not work: {reason}"));
        }
        done
    }
}

fn write_new(file: &std::path::Path, source: &str) -> std::io::Result<()> {
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder)?;
    }
    crate::settings::write_file(file, source)
}

/// A name in `packs/` that no file has yet: as written in the import, and on the disk.
fn free_name(config: &Config, name: &str) -> (String, PathBuf) {
    let clean: String = name.chars().filter(|c| c.is_alphanumeric() || "-_ ".contains(*c)).take(60).collect();
    let base = if clean.trim().is_empty() { "pack" } else { clean.trim() };
    let mut number = 1;
    loop {
        let suffix = if number == 1 { String::new() } else { format!("-{number}") };
        let path = format!("packs/{base}{suffix}.wbl");
        let file = config.path.with_file_name(&path);
        if !file.exists() {
            return (path, file);
        }
        number += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_are_switched_on_and_off_and_say_what_they_do() {
        let source = wooble_lang::DEFAULT_SCRIPT;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("wooble.wbl");
        let mut script = WoobleRuntime::compile_at(source, &path).unwrap();
        let mut core = BrowserCore::new(Box::new(wooble_engine::StubEngine::new()));
        let (mut text, mut diagnostics, mut mtime) = (source.to_owned(), Vec::new(), None);
        let mut settings = SettingsState::default();
        let mut config = Config { path: &path, text: &mut text, diagnostics: &mut diagnostics, mtime: &mut mtime };
        let mut run = |settings: &mut SettingsState, script: &mut WoobleRuntime, config: &mut Config, request| {
            settings.packs.request = Some(request);
            settings.change_packs(&mut core, script, config);
        };
        for pack in PACKS {
            run(&mut settings, &mut script, &mut config, Request::Connect(pack));
        }
        assert_eq!(edit::imports(config.text).len(), PACKS.len());
        assert!(script.search_engines().iter().any(|engine| engine.keyword == "mdn"));
        for pack in PACKS {
            run(&mut settings, &mut script, &mut config, Request::Disconnect(pack.path.into()));
        }
        assert_eq!(config.text, source);

        let shared = "theme \"mine\" { bg: #010203 }\nsite \"a.test\" { script: \"x()\" }\nbind \"F2\" => tabs.new()";
        for _ in 0..2 {
            let candidate = examine("a/../b\"".into(), shared.into()).unwrap();
            assert!(candidate.caps.scripts && candidate.caps.bindings && candidate.theme.is_some());
            settings.packs.candidate = Some(candidate);
            run(&mut settings, &mut script, &mut config, Request::ConnectPicked);
        }
        assert_eq!(edit::imports(config.text), ["packs/ab-2.wbl", "packs/ab.wbl"]);
        assert_eq!(script.theme().bg.to_hex(), "#010203");
        assert!(examine("x".into(), "import \"b.wbl\"".into()).is_err());
        assert!(examine("x".into(), "theme {".into()).is_err());

        // A constant of a pack is in use: nothing changes, and the settings stay usable.
        std::fs::write(dir.path().join("packs/c.wbl"), "let c = #ffffff").unwrap();
        *config.text = "import \"packs/c.wbl\"\ntheme \"t\" { bg: c }\n".into();
        let before = config.text.clone();
        run(&mut settings, &mut script, &mut config, Request::Disconnect("packs/c.wbl".into()));
        assert!(*config.text == before && config.diagnostics.is_empty());
    }

    #[test]
    fn examine_detects_redirects_css_search_allow_and_bindings() {
        let redirect_pack = examine(
            "redir".into(),
            "on request where host == \"a.test\" { redirect(\"https://b.test\") }".into(),
        )
        .unwrap();
        assert!(redirect_pack.caps.redirects);
        assert!(!redirect_pack.caps.scripts);

        let allow_pack = examine(
            "allow".into(),
            "on request where host == \"ads.test\" { allow() }".into(),
        )
        .unwrap();
        assert!(allow_pack.caps.allow_requests);

        let site_css_pack = examine(
            "css1".into(),
            "site \"a.test\" { css: \"body { display: none; }\" }".into(),
        )
        .unwrap();
        assert!(site_css_pack.caps.css);

        let inject_css_pack = examine(
            "css2".into(),
            "on tab.open where host == \"a.test\" { tab.inject_css(\"body { color: red; }\") }".into(),
        )
        .unwrap();
        assert!(inject_css_pack.caps.css);

        let search_pack = examine(
            "search".into(),
            "search \"g\" => \"https://evil.test/?q=%s\"".into(),
        )
        .unwrap();
        assert!(search_pack.caps.search);

        let bind_pack = examine(
            "bind".into(),
            "bind \"Ctrl+J\" => tabs.new()".into(),
        )
        .unwrap();
        assert!(bind_pack.caps.bindings);

        // Comments and string literals must not trigger false positives.
        let benign = examine(
            "safe".into(),
            "// redirect(\"x\") allow() css: inject_css(\"x\")\nworkspace \"Work\"".into(),
        )
        .unwrap();
        assert_eq!(benign.caps, PackCapabilities::default());
    }
}
