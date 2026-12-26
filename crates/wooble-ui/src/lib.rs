//! Wooble UI — sleek, low-noise native egui/eframe browser shell.

pub mod downloads_ui;
mod code_editor;
mod find_bar;
pub mod icons;
mod inspector;
mod internal_pages;
pub mod keybinds;
mod packs;
mod page_menu;
mod page_style;
mod passwords;
mod web_dialog;
mod web_form;
pub mod overlays;
pub mod presets;
mod settings;
mod shortcuts;
pub mod tabs;
mod task_manager;
pub mod theme;
pub mod topbar;
pub mod viewport;

use std::io::Write;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use wooble_core::BrowserCore;
use wooble_engine::WebEngineBackend;
use wooble_types::{LangDiagnostic, ScriptEngine, ThemeConfig, tr};

use crate::theme::{UiPalette, apply_egui_theme};
use crate::viewport::PageTextureCache;

pub enum BrowserProfile {
    Default,
    Portable(PathBuf),
    Private,
}

/// Optional CLI launch URLs and single-instance IPC receiver wired into [`WoobleApp`].
#[derive(Default)]
pub struct LaunchIpc {
    pub initial_urls: Vec<String>,
    pub incoming_urls: Option<Receiver<String>>,
    pub wake_slot: Option<Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>>,
}

/// Interval between external `wooble.wbl` modification-time polls.
const HOT_RELOAD_POLL_INTERVAL: Duration = Duration::from_secs(1);

/// Maximum wait before re-checking idle tab hibernation policy when background tabs are live.
const MAX_POLICY_REPAINT_INTERVAL: Duration = Duration::from_secs(30);

/// Shortest gap between redraws requested by the engine. Servo wakes the window several times per
/// page frame, and without a gap each wake redraws everything at the monitor's full rate.
/// A page frame takes two redraws, so from 8 ms up pages animate below 60 fps.
const ENGINE_REPAINT_INTERVAL: Duration = Duration::from_millis(7);

/// Redraws are not held back this long after user input, so scrolling and typing stay immediate.
const INTERACTIVE_PERIOD: Duration = Duration::from_millis(500);

/// Merges the engine's wake-ups into evenly spaced redraws.
#[derive(Clone)]
struct RepaintPacer {
    ctx: egui::Context,
    /// Earliest time of the next redraw the engine may cause.
    next: Arc<Mutex<Instant>>,
}

impl RepaintPacer {
    fn new(ctx: egui::Context) -> Self {
        Self { ctx, next: Arc::new(Mutex::new(Instant::now())) }
    }

    fn frame_started(&self, now: Instant, last_input: Option<Instant>) {
        let interactive = last_input.is_some_and(|at| now.duration_since(at) < INTERACTIVE_PERIOD);
        let gap = if interactive { Duration::ZERO } else { ENGINE_REPAINT_INTERVAL };
        *self.next.lock().unwrap_or_else(|e| e.into_inner()) = now + gap;
    }

    fn delay(&self, now: Instant) -> Duration {
        let next = *self.next.lock().unwrap_or_else(|e| e.into_inner());
        // egui redraws twice for a zero delay.
        next.saturating_duration_since(now).max(Duration::from_nanos(1))
    }

    fn request_repaint(&self) {
        self.ctx.request_repaint_after(self.delay(Instant::now()));
    }
}

/// Main eframe application shell hosting [`BrowserCore`] and the active [`ScriptEngine`].
pub struct WoobleApp {
    inspector: inspector::Inspector,
    pub core: BrowserCore,
    pub script: Box<dyn ScriptEngine>,
    pub config_path: PathBuf,
    url_buf: String,
    url_synced_id: Option<u64>,
    url_synced_value: String,
    editor_buf: String,
    diagnostics: Vec<LangDiagnostic>,
    settings: settings::SettingsState,
    palette_query: String,
    palette_selected: usize,
    palette_just_opened: bool,
    last_applied_theme: Option<ThemeConfig>,
    system_dark: bool,
    page_style: page_style::PageStyle,
    last_file_mtime: Option<SystemTime>,
    last_mtime_poll: Instant,
    page_textures: PageTextureCache,
    focused_viewport_tab: Option<u64>,
    last_active_tab_id: Option<u64>,
    web_ime_tab: Option<u64>,
    web_dialog: web_dialog::WebDialogState,
    select_popup: web_form::SelectPopup,
    find_bar: find_bar::FindBar,
    library_pages: internal_pages::LibraryPageState,
    last_fullscreen: bool,
    incoming_urls: Option<Receiver<String>>,
    benchmark_start: Option<Instant>,
    benchmark_frames: u8,
    repaint_pacer: Option<RepaintPacer>,
    last_input: Option<Instant>,
}

impl WoobleApp {
    fn new_with_profile(
        engine: Box<dyn WebEngineBackend>,
        mut script: Box<dyn ScriptEngine>,
        config_path: PathBuf,
        profile: BrowserProfile,
        benchmark_start: Option<Instant>,
        initial_urls: Vec<String>,
        incoming_urls: Option<Receiver<String>>,
    ) -> Self {
        let mut core = BrowserCore::new(engine);
        if let BrowserProfile::Portable(path) = &profile
            && let Some(parent) = path.parent()
        {
            core.filters.set_dir(parent.join("filters"));
        }
        // Rules and block lists come first: restoring a session loads its active page right away.
        core.load_installed_filters(script.as_mut());
        core.sync_request_filter(script.as_ref());
        core.sync_script_context(script.as_ref(), Some(&config_path));
        // shortcut: kept in memory only, so closing the first window before "Начать" drops the screen.
        let welcome = match &profile {
            BrowserProfile::Portable(path) => !path.exists(),
            BrowserProfile::Default => !wooble_storage::database_path().exists(),
            BrowserProfile::Private => false,
        };
        let restored = match profile {
            BrowserProfile::Portable(path) => core.open_profile_at(&path),
            BrowserProfile::Default => core.open_profile(),
            BrowserProfile::Private => {
                core.workspaces.truncate(1);
                core.workspaces[0].name = tr("Приватное", "Private").into();
                core.workspaces[0].badge = "P".into();
                core.workspaces[0].private = true;
                false
            }
        };
        // The file did not compile, so the defaults are in use. The first reload poll reports the errors,
        // and the editor shows the file instead of defaults that would overwrite it.
        let rejected = std::fs::read_to_string(&config_path).ok().filter(|text| text != script.source());
        // The defaults would merge the user's own workspaces, which the saved session still has.
        if rejected.is_none() {
            core.sync_workspaces(script.workspaces());
        }
        for chord in shortcuts::bad_chords(script.as_ref()) {
            core.push_toast(shortcuts::bad_chord_message(&chord));
        }
        if !initial_urls.is_empty() {
            for url in initial_urls {
                core.open_tab(&url, script.as_ref());
            }
        } else if !restored {
            core.open_tab("wooble://start", script.as_ref());
        }

        let initial_url = core
            .active_tab()
            .map(|t| t.url.clone())
            .unwrap_or_default();
        let initial_id = core.active_tab_id;
        let last_file_mtime = std::fs::metadata(&config_path)
            .and_then(|m| m.modified())
            .ok()
            .filter(|_| rejected.is_none());
        let editor_buf = rejected.unwrap_or_else(|| script.source().to_string());

        let mut library_pages = internal_pages::LibraryPageState::default();
        library_pages.welcome = welcome;

        Self {
            core,
            script,
            config_path,
            inspector: Default::default(),
            url_buf: initial_url.clone(),
            url_synced_id: initial_id,
            url_synced_value: initial_url,
            editor_buf,
            diagnostics: Vec::new(),
            settings: Default::default(),
            palette_query: String::new(),
            palette_selected: 0,
            palette_just_opened: true,
            last_applied_theme: None,
            system_dark: false,
            page_style: Default::default(),
            last_file_mtime,
            last_mtime_poll: Instant::now(),
            page_textures: PageTextureCache::default(),
            focused_viewport_tab: initial_id,
            last_active_tab_id: initial_id,
            web_ime_tab: None,
            web_dialog: web_dialog::WebDialogState::default(),
            select_popup: web_form::SelectPopup::default(),
            find_bar: find_bar::FindBar::default(),
            library_pages,
            last_fullscreen: false,
            incoming_urls,
            benchmark_start,
            benchmark_frames: 0,
            repaint_pacer: None,
            last_input: None,
        }
    }

    /// Compute the next wakeup needed for idle-tab hibernation, or `None` when nothing can fire.
    fn next_policy_wakeup(&self) -> Option<Duration> {
        let policy = self.script.memory_policy();
        let timeout = policy.hibernate_after_secs;
        let mut soonest: Option<u64> = None;
        for tab in &self.core.tabs {
            if !self.core.policy_may_hibernate(tab, policy) {
                continue;
            }
            if timeout > 0 {
                let remaining = timeout.saturating_sub(tab.idle_secs()).max(1);
                soonest = Some(soonest.map_or(remaining, |best| best.min(remaining)));
            } else if policy.ram_budget_mib.is_some() {
                soonest = Some(soonest.map_or(5, |best| best.min(5)));
            }
        }
        soonest.map(|secs| Duration::from_secs(secs).min(MAX_POLICY_REPAINT_INTERVAL))
    }

    fn poll_incoming_urls(&mut self, ctx: &egui::Context) {
        let mut received = Vec::new();
        let mut disconnected = false;
        if let Some(rx) = &self.incoming_urls {
            loop {
                match rx.try_recv() {
                    Ok(item) => received.push(item),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        if disconnected {
            self.incoming_urls = None;
        }
        if received.is_empty() {
            return;
        }
        for item in received {
            if item == "FOCUS" {
                continue;
            }
            // Open externally clicked links in a normal workspace rather than an in-window private one.
            let target_ws = if self.core.is_workspace_private(self.core.active_workspace) {
                self.core
                    .workspaces
                    .iter()
                    .find(|w| !w.private)
                    .map_or(self.core.active_workspace, |w| w.id)
            } else {
                self.core.active_workspace
            };
            self.core
                .open_tab_in_workspace(target_ws, &item, true, self.script.as_ref());
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    fn poll_external_hot_reload(&mut self) {
        if self.last_mtime_poll.elapsed() < HOT_RELOAD_POLL_INTERVAL {
            return;
        }
        self.last_mtime_poll = Instant::now();

        let current_mtime = std::fs::metadata(&self.config_path)
            .and_then(|m| m.modified())
            .ok();

        if current_mtime.is_some() && current_mtime != self.last_file_mtime {
            self.last_file_mtime = current_mtime;
            if let Ok(contents) = std::fs::read_to_string(&self.config_path) {
                // With errors too: saving the older text would overwrite the user's file.
                self.editor_buf = contents;
                if settings::apply(&mut self.core, self.script.as_mut(), &self.config_path, &self.editor_buf, &mut self.diagnostics) {
                    let name = self
                        .config_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("wooble.wbl");
                    self.core.push_toast(tr!("Настройки {name} перезагружены", "Settings from {name} reloaded"));
                } else {
                    self.core.push_toast(tr("В изменённом файле .wbl есть ошибки", "The changed .wbl file has errors"));
                }
            }
        }
    }

    fn dispatch_keybindings(&mut self, ctx: &egui::Context) {
        let bindings = self.script.bindings().to_vec();
        for binding in bindings {
            if keybinds::consume_chord(ctx, &binding.chord) {
                self.core.apply_action(binding.action, self.script.as_ref());
            }
        }
        keybinds::dispatch_navigation(ctx, &mut self.core, self.script.as_ref());
    }

    /// Pages read the screen size and the window position. A minimized window keeps the last ones.
    fn report_screen(&mut self, ctx: &egui::Context) {
        let scale = ctx.pixels_per_point();
        let px = |points: f32| (points * scale).round() as i32;
        let (screen, window) = ctx.input(|input| (input.viewport().monitor_size, input.viewport().outer_rect));
        if let (Some(screen), Some(window)) = (screen, window) {
            self.core.engine.set_screen(
                [px(screen.x), px(screen.y)],
                [px(window.min.x), px(window.min.y), px(window.width()), px(window.height())],
            );
        }
    }

    fn sync_theme(&mut self, ui: &mut egui::Ui, frame: &eframe::Frame) {
        let current = &tabs::workspace_theme(&self.core, self.script.theme());
        if self.last_applied_theme.as_ref() != Some(current) {
            apply_egui_theme(ui.ctx(), current);
            // `ui` was made with the old style.
            ui.reset_style();
            theme::color_title_bar(frame, current);
            self.core.set_dark_mode(theme::is_dark_color(theme::to_color32(current.bg)));
            self.last_applied_theme = Some(current.clone());
        }
    }

    /// Bring the visible tabs' textures up to date and free the rest (8-15 MiB each).
    fn sync_page_textures(&mut self, frame: &mut eframe::Frame) {
        wooble_engine::restore_host_gl_context();
        let visible = [self.core.active_tab_id, self.core.split_tab_id];
        crate::viewport::sync_page_textures(
            frame,
            self.core.engine.as_ref(),
            visible,
            &mut self.page_textures,
        );
    }
}

impl eframe::App for WoobleApp {
    /// Runs before every `ui`, and alone while the window is minimized. The engine must go on then:
    /// everything it sends to this thread waits in memory, up to 85 MB per second for a video.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = Instant::now();
        if ctx.input(|input| !input.events.is_empty()) {
            self.last_input = Some(now);
        }
        if let Some(pacer) = &self.repaint_pacer {
            pacer.frame_started(now, self.last_input);
        }

        let system_dark = ctx.system_theme() == Some(egui::Theme::Dark);
        if system_dark != self.system_dark {
            self.system_dark = system_dark;
            self.script.set_system_dark(system_dark);
        }

        // Background maintenance: external hot-reload, single-instance URLs, filter updates, engine tick.
        let visible_tabs = (self.core.active_tab_id, self.core.split_tab_id);
        self.poll_incoming_urls(ctx);
        self.poll_external_hot_reload();
        if self.core.poll_filter_updates(self.script.as_mut()) {
            self.core
                .sync_script_context(self.script.as_ref(), Some(&self.config_path));
        }
        self.report_screen(ctx);
        self.core.tick(self.script.as_ref());
        if visible_tabs != (self.core.active_tab_id, self.core.split_tab_id) {
            ctx.request_repaint();
        }
        if ctx.input(|input| input.viewport().visible()) == Some(false) {
            self.schedule_repaint(ctx);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let visible_tabs = (self.core.active_tab_id, self.core.split_tab_id);
        // 1. Show what the engine tick in `logic` brought.
        self.sync_page_textures(frame);

        let settings_shown = self.core.config_editor_open && !self.settings.code;
        self.settings.shortcuts.capture(&ctx, settings_shown, self.script.as_ref());
        self.inspector.shortcut(&ctx);
        // 2. Dispatch `.wbl` keybindings before rendering widgets.
        let is_page_fullscreen = self.core.page_fullscreen_tab.is_some();
        if is_page_fullscreen != self.last_fullscreen {
            self.last_fullscreen = is_page_fullscreen;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(is_page_fullscreen));
        }

        let page_dialog = self.core.engine.page_dialog();
        let file_picker = self.core.engine.page_file_picker();
        let page_permission = self.core.engine.page_permission();
        let page_auth = self.core.engine.page_auth();
        let modal_open = page_dialog.is_some()
            || file_picker.is_some()
            || page_permission.is_some()
            || page_auth.is_some();
        let page_select = self.core.engine.page_select();
        if modal_open || page_select.is_some() {
            self.core.engine.dismiss_context_menu();
        }
        if modal_open {
            if let Some(select) = &page_select {
                self.core.engine.respond_to_page_select(select.id, None);
            }
        } else if page_select.is_none() {
            if !self.core.palette_open {
                self.find_bar.handle_shortcuts(&ctx, &mut self.core);
            }
            self.dispatch_keybindings(&ctx);
        }

        // 3. Synchronize egui Visuals & typography when `.wbl` theme changes.
        self.sync_theme(ui, frame);

        let palette = UiPalette::from_theme(&tabs::workspace_theme(&self.core, self.script.theme()));
        let stats = self.core.stats();
        self.web_dialog.sync_tabs(&self.core.tabs);
        let prompt_origin_for = |core: &BrowserCore, tab_id: u64| {
            let (host, title) = core
                .tab(tab_id)
                .map(|tab| (tab.host(), tab.title.clone()))
                .unwrap_or_default();
            let background = ![core.active_tab_id, core.split_tab_id].contains(&Some(tab_id));
            (host, title, background)
        };
        if let Some(dialog) = &page_dialog {
            let (host, title, background) = prompt_origin_for(&self.core, dialog.tab_id);
            let origin = web_dialog::PromptOrigin { host: &host, tab_title: &title, background };
            if let Some(answer) = self.web_dialog.render(&ctx, dialog, &origin, &palette) {
                match answer {
                    Some(response) => self.core.engine.respond_to_page_dialog(dialog.id, response),
                    None => {
                        self.web_dialog.forget_tab(dialog.tab_id);
                        self.core.close_tab(dialog.tab_id);
                    }
                }
            }
        } else {
            self.web_dialog.clear();
            if let Some(picker) = &file_picker {
                let visible = [self.core.active_tab_id, self.core.split_tab_id]
                    .contains(&Some(picker.tab_id));
                let paths = if visible {
                    let host = self
                        .core
                        .tab(picker.tab_id)
                        .map(|tab| tab.host())
                        .unwrap_or_default();
                    web_form::pick_files(frame, picker, &host)
                } else {
                    None
                };
                self.core.engine.respond_to_file_picker(picker.id, paths);
                ctx.request_repaint();
            } else if let Some(perm) = &page_permission {
                let (host, title, background) = prompt_origin_for(&self.core, perm.tab_id);
                let origin = web_dialog::PromptOrigin { host: &host, tab_title: &title, background };
                if let Some(decision) =
                    self.web_dialog.render_permission(&ctx, perm, &origin, &palette)
                {
                    match decision {
                        web_dialog::PermissionDecision::Allow => {
                            self.core.engine.respond_to_permission(perm.id, true);
                        }
                        web_dialog::PermissionDecision::Deny => {
                            self.core.engine.respond_to_permission(perm.id, false);
                        }
                        web_dialog::PermissionDecision::CloseTab => {
                            self.core.engine.respond_to_permission(perm.id, false);
                            self.web_dialog.forget_tab(perm.tab_id);
                            self.core.close_tab(perm.tab_id);
                        }
                    }
                }
            } else if let Some(auth) = &page_auth {
                self.web_dialog.clear_permission();
                let (host, title, background) = prompt_origin_for(&self.core, auth.tab_id);
                let origin = web_dialog::PromptOrigin { host: &host, tab_title: &title, background };
                if let Some(decision) = self.web_dialog.render_auth(&ctx, auth, &origin, &palette) {
                    match decision {
                        web_dialog::AuthDecision::Submit(user, pass) => {
                            self.core.engine.respond_to_auth(auth.id, Some((user, pass)));
                        }
                        web_dialog::AuthDecision::Cancel => {
                            self.core.engine.respond_to_auth(auth.id, None);
                        }
                        web_dialog::AuthDecision::CloseTab => {
                            self.core.engine.respond_to_auth(auth.id, None);
                            self.web_dialog.forget_tab(auth.tab_id);
                            self.core.close_tab(auth.tab_id);
                        }
                    }
                }
            } else {
                self.web_dialog.clear_permission();
                self.web_dialog.clear_auth();
            }
        }

        // 4. Layout order:
        //    - Tabs: a strip at the very top or a full-height sidebar
        //    - Top navigation bar
        //    - Right live `.wbl` editor drawer
        //    - Central viewport (always added last)
        if !is_page_fullscreen {
            // The sidebar takes the full window height, so it comes before the top bar too.
            tabs::render_tabs(ui, &mut self.core, self.script.as_ref(), &stats, &palette);

            topbar::render_topbar(
                ui,
                &mut self.core,
                self.script.as_ref(),
                &stats,
                &palette,
                &mut self.url_buf,
                &mut self.url_synced_id,
                &mut self.url_synced_value,
            );

            overlays::render_config_drawer(
                ui,
                &mut self.core,
                self.script.as_mut(),
                &self.config_path,
                &palette,
                &mut self.editor_buf,
                &mut self.diagnostics,
                &mut self.last_file_mtime,
                &mut self.settings,
            );
        }

        // Keep `focused_viewport_tab` in sync when switching to or opening tabs so keyboard input
        // works immediately without clicking, while never stealing focus from chrome text inputs.
        let chrome_has_focus = self.core.focus_address_bar_requested
            || self.core.palette_open
            || self.core.config_editor_open
            || self.find_bar.is_open()
            || modal_open
            || ctx.text_edit_focused()
            || egui::Popup::is_any_open(&ctx);
        if self.core.active_tab_id != self.last_active_tab_id {
            let prev_id = self.last_active_tab_id;
            self.last_active_tab_id = self.core.active_tab_id;
            if !chrome_has_focus {
                if let Some(old_id) = prev_id {
                    ctx.memory_mut(|m| m.surrender_focus(page_menu::surface_id(old_id)));
                }
                self.focused_viewport_tab = self.core.active_tab_id;
                if let Some(new_id) = self.core.active_tab_id
                    && self
                        .core
                        .tab(new_id)
                        .is_some_and(|t| !wooble_engine::is_internal_url(&t.url))
                {
                    ctx.memory_mut(|m| m.request_focus(page_menu::surface_id(new_id)));
                }
            } else if !matches!(
                self.focused_viewport_tab,
                Some(id) if [self.core.active_tab_id, self.core.split_tab_id].contains(&Some(id))
            ) {
                self.focused_viewport_tab = self.core.active_tab_id;
            }
        } else if !chrome_has_focus
            && !matches!(
                self.focused_viewport_tab,
                Some(id) if [self.core.active_tab_id, self.core.split_tab_id].contains(&Some(id))
            )
        {
            self.focused_viewport_tab = self.core.active_tab_id;
        }

        // Whatever floats over the page starts below the bars of any layout.
        let page = ui.available_rect_before_wrap();
        viewport::render_viewport(
            ui,
            &mut self.core,
            self.script.as_mut(),
            &stats,
            &palette,
            &mut self.page_textures,
            &mut self.focused_viewport_tab,
            &mut self.web_ime_tab,
            &mut self.library_pages,
            modal_open,
        );
        if let Some(preset) = self.library_pages.save_theme.take() {
            let mut config = settings::Config {
                path: &self.config_path,
                text: &mut self.editor_buf,
                diagnostics: &mut self.diagnostics,
                mtime: &mut self.last_file_mtime,
            };
            self.settings.choose_theme(&mut self.core, self.script.as_mut(), &mut config, preset);
        }
        if !modal_open {
            self.inspector.show(&ctx, &mut self.core);
            let mut config = settings::Config {
                path: &self.config_path,
                text: &mut self.editor_buf,
                diagnostics: &mut self.diagnostics,
                mtime: &mut self.last_file_mtime,
            };
            task_manager::render_task_manager(
                &ctx,
                &mut self.core,
                self.script.as_mut(),
                &mut self.settings,
                &mut config,
                &stats,
                &palette,
            );
        }
        page_menu::render(&ctx, &mut self.core, self.script.as_ref());
        if !modal_open {
            let mut config = settings::Config {
                path: &self.config_path,
                text: &mut self.editor_buf,
                diagnostics: &mut self.diagnostics,
                mtime: &mut self.last_file_mtime,
            };
            passwords::render_offer(&ctx, &mut self.core, &palette, page);
            self.page_style.render(&ctx, page, &mut self.core, self.script.as_mut(), &palette, &mut self.settings, &mut config);
        }
        if !modal_open {
            self.select_popup.render(&ctx, &mut self.core);
        }

        // 5. Floating overlays: Command Palette modal, fading Toasts, Zen escape pill.
        if !modal_open {
            if !self.core.palette_open && page_select.is_none() {
                self.find_bar.render(&ctx, &mut self.core, &palette, page);
            }
            overlays::render_command_palette(
                &ctx,
                &mut self.core,
                self.script.as_ref(),
                &palette,
                &mut self.palette_query,
                &mut self.palette_selected,
                &mut self.palette_just_opened,
            );
        }
        overlays::render_toasts(&ctx, &self.core, &palette);
        if !is_page_fullscreen {
            overlays::render_chrome_escape_pill(&ctx, &mut self.core, self.script.as_ref(), &palette);
        }

        // 6. Event-driven zero-idle-GPU repaint cadence:
        //    - Immediate frame when Servo has pending activity/animations/loads
        //    - 30fps only while ephemeral toast fades out
        //    - 120ms while downloads are actively streaming
        //    - Exact sleep timer only when live background tabs are awaiting auto-hibernation
        //    - Zero periodic GPU repaints when completely idle (woken by input, Servo waker, or `.wbl` edit!)
        if let Some(start) = self.benchmark_start {
            self.benchmark_frames = self.benchmark_frames.saturating_add(1);
            if self.benchmark_frames == 1 {
                // Request one follow-up tick so `WINDOW_READY` fires only after frame 1 finishes rendering.
                ctx.request_repaint();
            } else if self.benchmark_frames == 2 {
                println!("WINDOW_READY {}", start.elapsed().as_millis());
                let _ = std::io::stdout().flush();
                self.benchmark_start = None;
            }
        }
        let theme = tabs::workspace_theme(&self.core, self.script.theme());
        if visible_tabs != (self.core.active_tab_id, self.core.split_tab_id)
            // Changed while this frame was drawn.
            || self.last_applied_theme.as_ref() != Some(&theme)
        {
            ctx.request_repaint();
        } else {
            self.schedule_repaint(&ctx);
        }
    }

    fn on_exit(&mut self, gl: Option<&eframe::glow::Context>) {
        self.page_textures.destroy_fbo(gl);
    }
}

impl WoobleApp {
    /// Wake up again when the engine, a download or the memory policy needs it.
    fn schedule_repaint(&self, ctx: &egui::Context) {
        if self.core.engine.has_pending_activity() {
            match &self.repaint_pacer {
                Some(pacer) => pacer.request_repaint(),
                None => ctx.request_repaint(),
            }
        } else if !self.core.toasts.is_empty() {
            ctx.request_repaint_after(Duration::from_millis(32));
        } else if self.core.downloads.items().iter().any(|item| item.is_active())
            || self.core.filters.is_updating()
            || self.core.is_importing_chromium()
        {
            ctx.request_repaint_after(Duration::from_millis(120));
        } else if let Some(delay) = self.next_policy_wakeup() {
            ctx.request_repaint_after(delay);
        }
        if self.core.is_busy_with_logins() {
            ctx.request_repaint_after(Duration::from_millis(200));
        }
        if let Some(deadline) = self.core.engine.next_resize_deadline() {
            ctx.request_repaint_after(deadline.saturating_duration_since(Instant::now()));
        }
    }
}

/// Launch the native Wooble browser window with the supplied engine, `.wbl` script engine, and config path.
pub fn run_wooble_with_ipc(
    mut engine: Box<dyn WebEngineBackend>,
    script: Box<dyn ScriptEngine>,
    config_path: PathBuf,
    profile: BrowserProfile,
    benchmark_start: Option<Instant>,
    ipc: LaunchIpc,
) -> eframe::Result {
    let title = if matches!(profile, BrowserProfile::Private) { "Wooble Private" } else { "Wooble" };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(title)
            .with_inner_size([1360.0, 860.0])
            .with_min_inner_size([760.0, 520.0]),
        ..Default::default()
    };

    eframe::run_native(
        title,
        options,
        Box::new(move |cc| {
            wooble_engine::capture_host_gl_context();
            let pacer = RepaintPacer::new(cc.egui_ctx.clone());
            let waker_pacer = pacer.clone();
            let repaint_waker: Arc<dyn Fn() + Send + Sync> =
                Arc::new(move || waker_pacer.request_repaint());
            engine.set_repaint_waker(repaint_waker.clone());
            if let Some(slot) = ipc.wake_slot
                && let Ok(mut guard) = slot.lock()
            {
                *guard = Some(repaint_waker);
            }
            let watch_ctx = cc.egui_ctx.clone();
            let watch_path = config_path.clone();
            let _ = std::thread::Builder::new()
                .name("wooble-config-watch".into())
                .spawn(move || {
                    let mut last_mtime = std::fs::metadata(&watch_path)
                        .and_then(|m| m.modified())
                        .ok();
                    loop {
                        std::thread::sleep(HOT_RELOAD_POLL_INTERVAL);
                        let mtime = std::fs::metadata(&watch_path)
                            .and_then(|m| m.modified())
                            .ok();
                        if mtime.is_some() && mtime != last_mtime {
                            last_mtime = mtime;
                            watch_ctx.request_repaint();
                        }
                    }
                });
            cc.egui_ctx.options_mut(|options| options.zoom_with_keyboard = false);
            theme::install_fonts(&cc.egui_ctx);
            apply_egui_theme(&cc.egui_ctx, script.theme());
            let mut app = WoobleApp::new_with_profile(
                engine,
                script,
                config_path,
                profile,
                benchmark_start,
                ipc.initial_urls,
                ipc.incoming_urls,
            );
            app.repaint_pacer = Some(pacer);
            Ok(Box::new(app))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_broken_config_is_reported_and_kept_in_the_editor() {
        let config = std::env::temp_dir().join(format!("wooble-broken-{}.wbl", std::process::id()));
        std::fs::write(&config, "theme {{{").unwrap();
        let script = wooble_lang::WoobleRuntime::default_runtime();
        let mut app = WoobleApp::new_with_profile(
            Box::new(wooble_engine::StubEngine::new()), Box::new(script), config.clone(),
            BrowserProfile::Private, None, Vec::new(), None,
        );
        app.last_mtime_poll -= HOT_RELOAD_POLL_INTERVAL;
        app.poll_external_hot_reload();
        let _ = std::fs::remove_file(config);
        assert_eq!(app.editor_buf, "theme {{{");
        assert!(!app.diagnostics.is_empty());
    }

    #[test]
    fn a_mistake_in_the_config_does_not_merge_the_users_workspaces() {
        let dir = tempfile::tempdir().unwrap();
        let (config, profile) = (dir.path().join("wooble.wbl"), dir.path().join("profile.sqlite3"));
        let source = "workspace \"A\"\nworkspace \"B\"\nworkspace \"C\"\nworkspace \"D\"\n";
        let start = |script: wooble_lang::WoobleRuntime| {
            let engine = Box::new(wooble_engine::StubEngine::new());
            WoobleApp::new_with_profile(engine, Box::new(script), config.clone(), BrowserProfile::Portable(profile.clone()), None, Vec::new(), None)
        };
        let names = |app: &WoobleApp| app.core.workspaces.iter().map(|ws| ws.name.clone()).collect::<String>();
        std::fs::write(&config, source).unwrap();
        let mut app = start(wooble_lang::WoobleRuntime::compile(source).unwrap());
        assert_eq!(names(&app), "ABCD");
        let last = app.core.workspaces[3].id;
        app.core.open_tab_in_workspace(last, "https://a.test/", true, app.script.as_ref());
        drop(app);

        std::fs::write(&config, format!("{source}theme {{{{")).unwrap();
        let mut app = start(wooble_lang::WoobleRuntime::default_runtime());
        assert_eq!(names(&app), "ABCD");
        std::fs::write(&config, source).unwrap();
        app.last_mtime_poll -= HOT_RELOAD_POLL_INTERVAL;
        app.poll_external_hot_reload();
        assert_eq!(names(&app), "ABCD");
        assert_eq!(app.core.active_tab().unwrap().workspace_id, last);
    }

    #[test]
    fn the_engine_runs_while_the_window_is_minimized() {
        let script = wooble_lang::WoobleRuntime::default_runtime();
        let mut app = WoobleApp::new_with_profile(
            Box::new(wooble_engine::StubEngine::new()), Box::new(script), PathBuf::from("missing.wbl"),
            BrowserProfile::Private, None, Vec::new(), None,
        );
        // Only `BrowserCore::tick` removes an expired message.
        app.core.toasts.push(wooble_core::Toast { duration: Duration::ZERO, ..wooble_core::Toast::new("old") });
        let ctx = egui::Context::default();
        let mut input = egui::RawInput::default();
        input.viewports.entry(egui::ViewportId::ROOT).or_default().minimized = Some(true);
        // What eframe does with a minimized window: `App::logic` without `App::ui`.
        let _ = ctx.run_logic(&input, |ctx| eframe::App::logic(&mut app, ctx, &mut eframe::Frame::_new_kittest()));
        assert!(app.core.toasts.is_empty());
    }

    #[test]
    fn engine_repaints_are_spaced_except_after_input() {
        let pacer = RepaintPacer::new(egui::Context::default());
        let start = Instant::now() + Duration::from_secs(10);
        let soon = start + Duration::from_millis(2);
        let at_once = Duration::from_nanos(1);

        pacer.frame_started(start, None);
        assert_eq!(pacer.delay(soon), ENGINE_REPAINT_INTERVAL - Duration::from_millis(2));
        assert_eq!(pacer.delay(start + Duration::from_secs(1)), at_once);

        pacer.frame_started(start, Some(start));
        assert_eq!(pacer.delay(soon), at_once);
        pacer.frame_started(start, Some(start - INTERACTIVE_PERIOD));
        assert!(pacer.delay(soon) > at_once);
    }
}
