//! Main viewport surface supporting single-tab mode and side-by-side Split View.

use std::collections::HashMap;

use egui::{
    Align, Color32, CursorIcon, Event, Frame, Key, Layout, Margin,
    PointerButton, Rect, RichText, ScrollArea, Sense, Stroke, Ui, Vec2,
};
use wooble_core::{
    BookmarkRecord, BrowserCore, BrowserMetrics, HistoryEntry, HistoryRecord, Tab,
};
use wooble_engine::{
    BackendKind, EngineCursor, EngineInput, EngineKey, EngineModifiers, EngineMouseButton,
    FrameBuffer, ImeArea, is_internal_url,
};
use wooble_types::{ScriptEngine, tr};

use crate::internal_pages::{
    LibraryAction, LibraryPageState, apply_library_actions, render_bookmarks_page,
    format_visit_time, render_chromium_import_menu, render_history_page, unix_now_secs,
};
use crate::icons::{self, Icon};
use crate::tabs::{paint_favicon, paint_letter, preview_texture};
use crate::theme::{UiPalette, mix, semibold, text_line, with_alpha};
use eframe::glow::{self, HasContext};
use wooble_engine::WebEngineBackend;

/// Cached GPU texture for a tab's latest Servo `FrameBuffer` (re-uploaded only when `generation` advances).
pub struct CachedPageTexture {
    id: egui::TextureId,
    native: glow::Texture,
    size: (u32, u32),
    generation: u64,
    /// Belongs to the engine, which also deletes it.
    shared: bool,
}

pub(crate) fn sync_page_textures(
    frame: &mut eframe::Frame,
    engine: &dyn WebEngineBackend,
    visible: [Option<u64>; 2],
    textures: &mut HashMap<u64, CachedPageTexture>,
) {
    let Some(gl) = frame.gl().cloned() else { return };
    // egui keeps a stale id for a deleted texture, which is never drawn again.
    textures.retain(|&tab_id, cached| {
        let keep = visible.contains(&Some(tab_id))
            && engine.frame_buffer(tab_id).is_some_and(|fb| match fb.texture {
                Some(texture) => cached.shared && cached.native.0 == texture,
                None => !cached.shared,
            });
        if !keep && !cached.shared {
            unsafe { gl.delete_texture(cached.native) };
        }
        keep
    });
    for tab_id in visible.into_iter().flatten() {
        let Some(fb) = engine.frame_buffer(tab_id) else { continue };
        if let Some(texture) = fb.texture {
            textures.entry(tab_id).or_insert_with(|| {
                let native = glow::NativeTexture(texture);
                CachedPageTexture {
                    id: frame.register_native_glow_texture(native),
                    native,
                    size: (fb.width, fb.height),
                    generation: fb.generation,
                    shared: true,
                }
            });
            continue;
        }
        let size = (fb.width, fb.height);
        if fb.rgba.len() != fb.width as usize * fb.height as usize * 4 {
            continue;
        }
        if !textures.contains_key(&tab_id) {
            let Some(native) = (unsafe { new_page_texture(&gl) }) else { continue };
            textures.insert(tab_id, CachedPageTexture {
                id: frame.register_native_glow_texture(native),
                native,
                size: (0, 0),
                generation: fb.generation.wrapping_sub(1),
                shared: false,
            });
        }
        let Some(cached) = textures.get_mut(&tab_id) else { continue };
        if cached.generation == fb.generation {
            continue;
        }
        unsafe { upload_page_texture(&gl, cached.native, fb, cached.size != size) };
        cached.size = size;
        cached.generation = fb.generation;
    }
}

unsafe fn new_page_texture(gl: &glow::Context) -> Option<glow::Texture> {
    unsafe {
        let texture = gl.create_texture().ok()?;
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        for (parameter, value) in [
            (glow::TEXTURE_MIN_FILTER, glow::LINEAR),
            (glow::TEXTURE_MAG_FILTER, glow::LINEAR),
            (glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE),
            (glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE),
        ] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, parameter, value as i32);
        }
        Some(texture)
    }
}

unsafe fn upload_page_texture(gl: &glow::Context, texture: glow::Texture, fb: &FrameBuffer, resize: bool) {
    let (width, height) = (fb.width as i32, fb.height as i32);
    let pixels = glow::PixelUnpackData::Slice(Some(&fb.rgba));
    unsafe {
        gl.bind_texture(glow::TEXTURE_2D, Some(texture));
        gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
        if resize {
            gl.tex_image_2d(
                glow::TEXTURE_2D, 0, glow::RGBA8 as i32, width, height, 0,
                glow::RGBA, glow::UNSIGNED_BYTE, pixels,
            );
        } else {
            gl.tex_sub_image_2d(
                glow::TEXTURE_2D, 0, 0, 0, width, height, glow::RGBA, glow::UNSIGNED_BYTE, pixels,
            );
        }
    }
}

enum ViewportAction {
    Navigate { tab_id: u64, url: String },
    GoBack(u64),
    ToggleJs(u64),
    ToggleAudio(u64),
    FocusSplit(u64),
    SwapSplit,
    CloseSplit,
    OpenInSplit(u64),
    OpenNewTab,
    OpenEditor,
    OpenPalette,
    Activate(u64),
}

/// Convert Servo's physical pixels to points in the currently displayed frame.
pub(crate) fn surface_points_per_pixel(rect: egui::Rect, frame: &FrameBuffer) -> Vec2 {
    Vec2::new(
        rect.width() / frame.width as f32,
        rect.height() / frame.height as f32,
    )
}

/// Render the central browser viewport (single pane or 2-pane Split View).
#[allow(clippy::too_many_arguments)]
pub fn render_viewport(
    ui: &mut Ui,
    core: &mut BrowserCore,
    script: &mut dyn ScriptEngine,
    stats: &BrowserMetrics,
    palette: &UiPalette,
    page_textures: &mut HashMap<u64, CachedPageTexture>,
    focused_viewport_tab: &mut Option<u64>,
    web_ime_tab: &mut Option<u64>,
    library_state: &mut LibraryPageState,
    page_dialog_open: bool,
) {
    let mut start_bookmarks = Vec::new();
    let has_start = core
        .active_tab()
        .into_iter()
        .chain(core.split_tab())
        .any(|tab| is_start_page(&tab.url));
    let has_history = core
        .active_tab()
        .into_iter()
        .chain(core.split_tab())
        .any(|tab| tab.url == "wooble://history");
    let has_bookmarks = core
        .active_tab()
        .into_iter()
        .chain(core.split_tab())
        .any(|tab| tab.url == "wooble://bookmarks");

    if core.active_tab().into_iter().chain(core.split_tab()).any(|tab| tab.url == "wooble://passwords") {
        library_state.passwords.update(ui.ctx(), core);
    } else {
        library_state.passwords = Default::default();
    }

    if has_start {
        let (bookmarks, pending) = core.start_bookmarks();
        start_bookmarks.extend_from_slice(bookmarks);
        if pending {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(30));
        }
    }
    let sleeping: Vec<Tab> = if has_start {
        let mut tabs: Vec<&Tab> = core
            .tabs
            .iter()
            .filter(|tab| {
                tab.workspace_id == core.active_workspace
                    && tab.state.is_hibernated()
                    && !is_internal_url(&tab.url)
            })
            .collect();
        tabs.sort_by_key(|tab| tab.idle_secs());
        tabs.into_iter().take(3).cloned().collect()
    } else {
        Vec::new()
    };
    let mut history_records: Vec<HistoryRecord> = Vec::new();
    let mut history_pending = false;
    // The start page of the folder layout lists recent pages, but not in a private workspace.
    let has_recent = has_start && palette.folders && !core.is_workspace_private(core.active_workspace);
    if has_history || has_recent {
        let query = if has_history { library_state.history_query.as_str() } else { "" };
        let (items, pending) = core.history_page_items(query);
        history_records.extend_from_slice(items);
        history_pending = pending;
        if pending {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(30));
        }
    }
    let mut bookmark_records: Vec<BookmarkRecord> = Vec::new();
    let mut bookmarks_pending = false;
    if has_bookmarks {
        let (items, pending) = core.bookmarks_page_items(&library_state.bookmarks_query);
        bookmark_records.extend_from_slice(items);
        bookmarks_pending = pending;
        if pending {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(30));
        }
    }
    if library_state.welcome {
        library_state.theme_in_use = crate::presets::preset_index(script.theme());
    }
    let importing_chromium = core.is_importing_chromium();
    library_state.offer_filter_lists = core.active_tab().is_some_and(|tab| is_start_page(&tab.url))
        && !core.filters.is_updating()
        && core.filters.installed_files().is_empty();
    let mut actions = Vec::new();
    let mut library_actions = Vec::new();
    let mut resizes: Vec<(u64, u32, u32, f32)> = Vec::new();
    let mut inputs: Vec<(u64, EngineInput)> = Vec::new();
    let mut next_ime_tab = None;
    let popup_opener = core
        .engine
        .page_select()
        .map(|select| (select.tab_id, PointerButton::Primary))
        .or_else(|| {
            core.engine
                .context_menu()
                .map(|menu| (menu.tab_id, PointerButton::Secondary))
        });

    let central_frame = Frame::NONE
        .fill(palette.bg)
        .inner_margin(Margin::ZERO);

    egui::CentralPanel::default()
        .frame(central_frame)
        .show(ui, |ui| {
            let viewport_rect = ui.max_rect();
            let primary = core.active_tab().cloned();
            let secondary = core.split_tab().cloned();
            let backend_kind = core.engine.kind();
            let engine_name = core.engine.name();
            let ppp = ui.ctx().pixels_per_point();

            match (primary, secondary) {
                (Some(left_tab), Some(right_tab)) => {
                    let avail = ui.available_size();
                    let gap = 6.0;
                    let pane_w = ((avail.x - gap) * 0.5).max(200.0);
                    let pane_h = avail.y.max(200.0);

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = gap;

                        ui.allocate_ui_with_layout(
                            Vec2::new(pane_w, pane_h),
                            Layout::top_down(Align::Min),
                            |ui| {
                                let dims =
                                    core.engine.view_info(left_tab.id).map(|v| (v.width, v.height));
                                let fb = core.engine.frame_buffer(left_tab.id);
                                render_pane(
                                    ui,
                                    &left_tab,
                                    true,
                                    true,
                                    backend_kind,
                                    engine_name,
                                    dims,
                                    fb,
                                    core.engine.ime_area(left_tab.id),
                                    popup_opener,
                                    page_dialog_open,
                                    ppp,
                                    stats,
                                    palette,
                                    page_textures,
                                    focused_viewport_tab,
                                    &mut next_ime_tab,
                                    &mut resizes,
                                    &mut inputs,
                                    &mut actions,
                                    &mut library_actions,
                                    library_state,
                                    &start_bookmarks,
                                    &sleeping,
                                    &history_records,
                                    history_pending,
                                    &bookmark_records,
                                    bookmarks_pending,
                                    importing_chromium,
                                );
                            },
                        );

                        ui.allocate_ui_with_layout(
                            Vec2::new(pane_w, pane_h),
                            Layout::top_down(Align::Min),
                            |ui| {
                                let dims = core
                                    .engine
                                    .view_info(right_tab.id)
                                    .map(|v| (v.width, v.height));
                                let fb = core.engine.frame_buffer(right_tab.id);
                                render_pane(
                                    ui,
                                    &right_tab,
                                    false,
                                    true,
                                    backend_kind,
                                    engine_name,
                                    dims,
                                    fb,
                                    core.engine.ime_area(right_tab.id),
                                    popup_opener,
                                    page_dialog_open,
                                    ppp,
                                    stats,
                                    palette,
                                    page_textures,
                                    focused_viewport_tab,
                                    &mut next_ime_tab,
                                    &mut resizes,
                                    &mut inputs,
                                    &mut actions,
                                    &mut library_actions,
                                    library_state,
                                    &start_bookmarks,
                                    &sleeping,
                                    &history_records,
                                    history_pending,
                                    &bookmark_records,
                                    bookmarks_pending,
                                    importing_chromium,
                                );
                            },
                        );
                    });
                }
                (Some(tab), None) => {
                    let dims = core.engine.view_info(tab.id).map(|v| (v.width, v.height));
                    let fb = core.engine.frame_buffer(tab.id);
                    render_pane(
                        ui,
                        &tab,
                        true,
                        false,
                        backend_kind,
                        engine_name,
                        dims,
                        fb,
                        core.engine.ime_area(tab.id),
                        popup_opener,
                        page_dialog_open,
                        ppp,
                        stats,
                        palette,
                        page_textures,
                        focused_viewport_tab,
                        &mut next_ime_tab,
                        &mut resizes,
                        &mut inputs,
                        &mut actions,
                        &mut library_actions,
                        library_state,
                        &start_bookmarks,
                                    &sleeping,
                        &history_records,
                        history_pending,
                        &bookmark_records,
                        bookmarks_pending,
                        importing_chromium,
                    );
                }
                (None, _) => {
                    render_empty_state(ui, palette, &mut actions);
                }
            }
            if let Some(dragged) = egui::DragAndDrop::payload::<crate::tabs::DraggedTab>(ui.ctx())
                && core.active_tab_id.is_some()
                && core.active_tab_id != Some(dragged.0)
            {
                let edge = egui::Rect::from_min_max(
                    egui::pos2(viewport_rect.right() - 50.0, viewport_rect.top()),
                    viewport_rect.right_bottom(),
                );
                if ui.ctx().pointer_interact_pos().is_some_and(|pointer| edge.contains(pointer)) {
                    ui.painter().rect_filled(edge, 4.0, with_alpha(palette.accent, 80));
                    if ui.input(|input| input.pointer.any_released()) {
                        actions.push(ViewportAction::OpenInSplit(dragged.0));
                        egui::DragAndDrop::clear_payload(ui.ctx());
                    }
                }
            }
        });

    for (tab_id, w, h, scale) in resizes {
        core.set_scale_factor(tab_id, scale);
        core.resize_view(tab_id, w, h);
    }

    if *web_ime_tab != next_ime_tab {
        if let Some(previous) = *web_ime_tab {
            core.send_input(previous, EngineInput::ImePreedit(String::new()));
            ui.output_mut(|output| {
                if let Some(ime) = &mut output.ime {
                    ime.should_interrupt_composition = true;
                }
            });
        }
        *web_ime_tab = next_ime_tab;
    }

    for (tab_id, input) in inputs {
        core.send_input(tab_id, input);
    }

    for action in actions {
        match action {
            ViewportAction::Navigate { tab_id, url } => {
                core.navigate_tab(tab_id, &url, script);
            }
            ViewportAction::GoBack(tab_id) => {
                core.go_back(tab_id);
            }
            ViewportAction::ToggleJs(tab_id) => {
                core.toggle_js(tab_id);
            }
            ViewportAction::ToggleAudio(tab_id) => {
                core.toggle_audio(tab_id);
            }
            ViewportAction::FocusSplit(tab_id) => {
                core.swap_split_tabs();
                if core.active_tab_id != Some(tab_id) {
                    core.activate_tab(tab_id);
                }
            }
            ViewportAction::SwapSplit => {
                core.swap_split_tabs();
            }
            ViewportAction::CloseSplit => {
                core.set_split_tab(None);
            }
            ViewportAction::OpenInSplit(id) => core.set_split_tab(Some(id)),
            ViewportAction::OpenNewTab => {
                core.open_tab("wooble://start", script);
            }
            ViewportAction::OpenEditor => {
                core.config_editor_open = true;
            }
            ViewportAction::OpenPalette => core.palette_open = true,
            ViewportAction::Activate(id) => core.activate_tab(id),
        }
    }
    if !library_actions.is_empty() {
        apply_library_actions(core, script, library_state, library_actions);
    }
}

#[allow(clippy::too_many_arguments)]
fn render_pane(
    ui: &mut Ui,
    tab: &Tab,
    is_primary: bool,
    in_split: bool,
    backend_kind: BackendKind,
    engine_name: &str,
    surface_dims: Option<(u32, u32)>,
    frame_buffer: Option<&FrameBuffer>,
    ime_area: Option<ImeArea>,
    popup_opener: Option<(u64, PointerButton)>,
    page_dialog_open: bool,
    ppp: f32,
    stats: &BrowserMetrics,
    palette: &UiPalette,
    page_textures: &mut HashMap<u64, CachedPageTexture>,
    focused_viewport_tab: &mut Option<u64>,
    next_ime_tab: &mut Option<u64>,
    resizes: &mut Vec<(u64, u32, u32, f32)>,
    inputs: &mut Vec<(u64, EngineInput)>,
    actions: &mut Vec<ViewportAction>,
    library_actions: &mut Vec<LibraryAction>,
    library_state: &mut LibraryPageState,
    start_bookmarks: &[HistoryEntry],
    sleeping: &[Tab],
    history_records: &[HistoryRecord],
    history_pending: bool,
    bookmark_records: &[BookmarkRecord],
    bookmarks_pending: bool,
    importing_chromium: bool,
) {
    let border_stroke = if in_split && is_primary {
        Stroke::new(1.5, palette.accent)
    } else {
        Stroke::NONE
    };

    let pane_height = ui.available_height().max(180.0);

    Frame::NONE
        .fill(if is_start_page(&tab.url) { palette.bg } else { palette.surface })
        .stroke(border_stroke)
        .inner_margin(Margin::same(0))
        .show(ui, |ui| {
            ui.set_min_height(pane_height - 2.0);
            ui.set_width(ui.available_width());

            // Split-view header strip (when split view is active)
            if in_split {
                Frame::NONE
                    .fill(if is_primary {
                        mix(palette.bg_deep, palette.accent, 0.12)
                    } else {
                        palette.bg_deep
                    })
                    .inner_margin(Margin::symmetric(12, 6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let badge = if is_primary { tr("Основная", "Primary") } else { tr("Вторая", "Secondary") };
                            let badge_fg = if is_primary {
                                palette.accent
                            } else {
                                palette.muted
                            };
                            let badge_bg = if is_primary {
                                palette.accent_soft
                            } else {
                                with_alpha(palette.border, 110)
                            };
                            chip_label(ui, badge, badge_fg, badge_bg, palette);
                            ui.label(
                                RichText::new(&tab.title)
                                    .strong()
                                    .small()
                                    .color(palette.fg),
                            );

                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.small_button(tr("Закрыть Split", "Close Split")).clicked() {
                                    actions.push(ViewportAction::CloseSplit);
                                }
                                if ui.small_button(tr("Поменять", "Swap")).clicked() {
                                    actions.push(ViewportAction::SwapSplit);
                                }
                                if !is_primary && ui.small_button(tr("Перейти", "Go to")).clicked() {
                                    actions.push(ViewportAction::FocusSplit(tab.id));
                                }
                            });
                        });
                    });
            }

            let live_web_mode = backend_kind == BackendKind::Servo && !is_internal_url(&tab.url);

            // Show the compact diagnostic surface bar only in preview/stub mode;
            // on live Servo pages and built-in library pages, keep the viewport clean.
            if !live_web_mode && !is_start_page(&tab.url) && !is_library_page(&tab.url) {
                Frame::NONE
                    .fill(palette.bg_deep)
                    .inner_margin(Margin::symmetric(14, 7))
                    .show(ui, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);

                            let active_engine_label =
                                if tab.renderer == wooble_engine::RendererMode::Gpu {
                                    "Servo 0.9.0 · Hardware GPU WebRender"
                                } else {
                                    engine_name
                                };
                            chip_label(
                                ui,
                                active_engine_label,
                                palette.accent,
                                palette.accent_soft,
                                palette,
                            );

                            let (w, h) = surface_dims.unwrap_or((1280, 800));
                            chip_label(
                                ui,
                                &format!("{w}x{h} px"),
                                palette.muted,
                                palette.surface,
                                palette,
                            );

                            let js_label = if tab.js_enabled { "JS ON" } else { "JS OFF" };
                            let (js_fg, js_bg) = if tab.js_enabled {
                                (palette.success, palette.success_soft)
                            } else {
                                (palette.warning, palette.warning_soft)
                            };
                            if chip_button(ui, js_label, js_fg, js_bg, palette)
                                .on_hover_text("Click to toggle JavaScript for this tab")
                                .clicked()
                            {
                                actions.push(ViewportAction::ToggleJs(tab.id));
                            }

                            if chip_button(
                                ui,
                                if tab.has_audio { "AUDIO ON" } else { "AUDIO OFF" },
                                if tab.has_audio {
                                    palette.success
                                } else {
                                    palette.muted
                                },
                                if tab.has_audio {
                                    palette.success_soft
                                } else {
                                    palette.surface
                                },
                                palette,
                            )
                            .on_hover_text("Toggle tab audio flag (protects against idle rules)")
                            .clicked()
                            {
                                actions.push(ViewportAction::ToggleAudio(tab.id));
                            }

                            chip_label(
                                ui,
                                &format!("Shield Blocked: {}", stats.blocked_requests),
                                if stats.blocked_requests > 0 {
                                    palette.success
                                } else {
                                    palette.muted
                                },
                                if stats.blocked_requests > 0 {
                                    palette.success_soft
                                } else {
                                    palette.surface
                                },
                                palette,
                            );
                        });
                    });
            }

            let content_avail = ui.available_size();
            let content_w_px = (content_avail.x * ppp).round().max(64.0) as u32;
            let content_h_px = (content_avail.y * ppp).round().max(64.0) as u32;
            resizes.push((tab.id, content_w_px, content_h_px, ppp));

            if live_web_mode {
                render_live_servo_surface(
                    ui,
                    tab,
                    content_avail,
                    frame_buffer,
                    ime_area,
                    popup_opener,
                    page_dialog_open,
                    palette,
                    page_textures,
                    focused_viewport_tab,
                    next_ime_tab,
                    inputs,
                );
            } else {
                // Scrollable native Wooble Start / Blocked / Preview Viewport Body
                ScrollArea::vertical()
                    .id_salt(("wooble_viewport_scroll", tab.id, is_primary))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        Frame::NONE
                            .inner_margin(Margin::symmetric(20, 18))
                            .show(ui, |ui| {
                                if let Some(blocked_host) =
                                    tab.url.strip_prefix("wooble://blocked/")
                                {
                                    render_blocked_interstitial(
                                        ui,
                                        tab,
                                        blocked_host,
                                        palette,
                                        actions,
                                    );
                                } else if tab.url == "wooble://history" {
                                    render_history_page(
                                        ui,
                                        tab.id,
                                        history_records,
                                        history_pending,
                                        importing_chromium,
                                        library_state,
                                        palette,
                                        library_actions,
                                    );
                                } else if tab.url == "wooble://bookmarks" {
                                    render_bookmarks_page(
                                        ui,
                                        tab.id,
                                        bookmark_records,
                                        bookmarks_pending,
                                        importing_chromium,
                                        library_state,
                                        palette,
                                        library_actions,
                                    );
                                } else if tab.url == "wooble://passwords" {
                                    library_state.passwords.show(ui, palette, library_actions);
                                } else if is_start_page(&tab.url) {
                                    // Beside a filtered history page the records are its search results.
                                    let history_query_is_empty = library_state.history_query.trim().is_empty();
                                    render_start_page(
                                        ui,
                                        tab,
                                        sleeping,
                                        palette,
                                        actions,
                                        library_actions,
                                        library_state,
                                        start_bookmarks,
                                        if history_query_is_empty { history_records } else { &[] },
                                        importing_chromium,
                                    );
                                } else {
                                    // Only the stub engine shows ordinary pages here.
                                    ui.heading(&tab.title);
                                    ui.label(RichText::new(&tab.url).color(palette.muted));
                                }
                            });
                    });
            }
        });
}

#[allow(clippy::too_many_arguments)]
fn render_live_servo_surface(
    ui: &mut Ui,
    tab: &Tab,
    avail: Vec2,
    frame_buffer: Option<&FrameBuffer>,
    ime_area: Option<ImeArea>,
    popup_opener: Option<(u64, PointerButton)>,
    page_dialog_open: bool,
    palette: &UiPalette,
    page_textures: &HashMap<u64, CachedPageTexture>,
    focused_viewport_tab: &mut Option<u64>,
    next_ime_tab: &mut Option<u64>,
    inputs: &mut Vec<(u64, EngineInput)>,
) {
    let (Some(fb), Some(cached)) = (frame_buffer, page_textures.get(&tab.id)) else {
        ui.allocate_ui_with_layout(
            avail.max(Vec2::splat(64.0)),
            Layout::centered_and_justified(egui::Direction::TopDown),
            |ui| {
                ui.vertical_centered(|ui| {
                    ui.spinner();
                    ui.add_space(10.0);
                    ui.label(
                        RichText::new(tr!("Servo 0.9.0 загружает {}…", "Loading {} via Servo 0.9.0…", tab.host()))
                            .strong()
                            .color(palette.fg),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(&tab.url)
                            .monospace()
                            .small()
                            .color(palette.muted),
                    );
                });
            },
        );
        return;
    };

    let render_size = Vec2::new(avail.x.max(64.0), avail.y.max(64.0));
    let (_, rect) = ui.allocate_space(render_size);
    let points_per_pixel = surface_points_per_pixel(rect, fb);
    let response = ui.interact(
        rect,
        crate::page_menu::surface_id(tab.id),
        Sense::click_and_drag(),
    );
    ui.painter().image(
        cached.id,
        rect,
        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        Color32::WHITE,
    );

    // Chrome-style floating bottom-left URL preview when hovering a link on the page.
    if let Some(status) = tab.status_text.as_deref()
        && !status.is_empty()
    {
        let display: String = if status.chars().count() > 92 {
            format!("{}…", status.chars().take(91).collect::<String>())
        } else {
            status.to_string()
        };
        let font = egui::FontId::monospace(11.0);
        let galley = ui.painter().layout_no_wrap(display, font, palette.fg);
        let pad = Vec2::new(8.0, 4.0);
        let pill_size = galley.size() + pad * 2.0;
        let pill_rect = egui::Rect::from_min_size(
            egui::pos2(rect.left() + 6.0, rect.bottom() - pill_size.y - 6.0),
            pill_size,
        );
        ui.painter().rect_filled(
            pill_rect,
            palette.small_radius(),
            with_alpha(palette.bg_deep, 232),
        );
        ui.painter().rect_stroke(
            pill_rect,
            palette.small_radius(),
            Stroke::new(1.0, palette.border),
            egui::StrokeKind::Inside,
        );
        ui.painter().galley(pill_rect.min + pad, galley, palette.fg);
    }

    if page_dialog_open {
        return;
    }

    let popup_open = popup_opener.is_some();
    if !popup_open && (response.clicked() || response.drag_started()) {
        *focused_viewport_tab = Some(tab.id);
        response.request_focus();
    }

    if response.hovered() {
        ui.ctx().set_cursor_icon(map_cursor_icon(tab.cursor));
    }

    let keyboard_focused = *focused_viewport_tab == Some(tab.id)
        && !popup_open
        && (response.has_focus() || !ui.ctx().egui_wants_keyboard_input())
        && ui.input(|input| input.focused);

    if keyboard_focused && let Some(area) = ime_area {
        let field_rect = egui::Rect::from_min_size(
            rect.min + Vec2::new(area.x as f32, area.y as f32) * points_per_pixel,
            Vec2::new(area.width as f32, area.height as f32) * points_per_pixel,
        );
        ui.output_mut(|output| {
            output.ime = Some(egui::output::IMEOutput {
                purpose: if area.password {
                    egui::IMEPurpose::Password
                } else {
                    egui::IMEPurpose::Normal
                },
                rect: field_rect,
                cursor_rect: field_rect,
                should_interrupt_composition: false,
            });
        });
        *next_ime_tab = Some(tab.id);
    }

    // The page must see the release of a button it saw pressed, even outside the page.
    let held_id = egui::Id::unique(("wooble_page_press", tab.id));
    let was_held = ui.data(|data| data.get_temp::<Option<PointerButton>>(held_id)).flatten();
    let mut held = was_held;
    // A window or popup drawn over the page takes the pointer for itself.
    let (ctx, page_layer) = (ui.ctx().clone(), ui.layer_id());
    let on_page = |pos| is_on_page(&ctx, rect, page_layer, pos);
    // Asked before `input`: both lock the context.
    let hover_on_page = ctx.pointer_hover_pos().is_some_and(on_page);
    let pressed_on_page: Vec<egui::Pos2> = ctx
        .input(|input| input.events.iter().filter_map(|event| match event {
            Event::PointerButton { pos, .. } => Some(*pos),
            _ => None,
        }).collect::<Vec<_>>())
        .into_iter()
        .filter(|pos| on_page(*pos))
        .collect();
    ui.input(|input_state| {
        if !popup_open
            && let Some(pos) = input_state.pointer.hover_pos()
            // A drag begun on the page keeps moving under a window.
            && (hover_on_page || was_held.is_some() && rect.contains(pos))
        {
            let rel_x = (pos.x - rect.min.x) / points_per_pixel.x;
            let rel_y = (pos.y - rect.min.y) / points_per_pixel.y;

            if input_state.pointer.delta() != Vec2::ZERO {
                inputs.push((tab.id, EngineInput::MouseMove { x: rel_x, y: rel_y }));
            }

            let scroll = input_state.smooth_scroll_delta;
            if hover_on_page && (scroll.x.abs() > 0.01 || scroll.y.abs() > 0.01) {
                inputs.push((
                    tab.id,
                    EngineInput::Scroll {
                        x: rel_x,
                        y: rel_y,
                        delta_x: scroll.x / points_per_pixel.x,
                        delta_y: scroll.y / points_per_pixel.y,
                    },
                ));
            }
        }

        let mut events = input_state.events.iter().peekable();
        while let Some(event) = events.next() {
            // Servo opens the popup on button-down and still needs the matching release.
            let popup_button_release = matches!(
                event,
                Event::PointerButton { button, pressed: false, .. }
                    if popup_opener == Some((tab.id, *button)) || held == Some(*button)
            );
            if popup_open && !popup_button_release {
                continue;
            }
            match event {
                Event::PointerButton {
                    pos,
                    button,
                    pressed,
                    modifiers,
                } if pressed_on_page.contains(pos) || popup_button_release => {
                    let rel_x = (pos.x - rect.min.x) / points_per_pixel.x;
                    let rel_y = (pos.y - rect.min.y) / points_per_pixel.y;
                    let btn = match button {
                        PointerButton::Primary => EngineMouseButton::Left,
                        PointerButton::Secondary => EngineMouseButton::Right,
                        PointerButton::Middle => EngineMouseButton::Middle,
                        _ => continue,
                    };
                    let modifiers = EngineModifiers {
                        shift: modifiers.shift,
                        ctrl: modifiers.ctrl,
                        alt: modifiers.alt,
                        meta: modifiers.mac_cmd,
                    };
                    if *pressed {
                        held = Some(*button);
                        inputs.push((
                            tab.id,
                            EngineInput::MouseDown {
                                x: rel_x,
                                y: rel_y,
                                button: btn,
                                modifiers,
                            },
                        ));
                    } else {
                        held = held.filter(|held| held != button);
                        inputs.push((
                            tab.id,
                            EngineInput::MouseUp {
                                x: rel_x,
                                y: rel_y,
                                button: btn,
                                modifiers,
                            },
                        ));
                    }
                }
                Event::Text(text) if keyboard_focused && !text.is_empty() => {
                    inputs.push((tab.id, EngineInput::TextInput(text.clone())));
                }
                Event::Copy if keyboard_focused => inputs.push((tab.id, EngineInput::Copy)),
                Event::Cut if keyboard_focused => inputs.push((tab.id, EngineInput::Cut)),
                Event::Paste(_) if keyboard_focused => inputs.push((tab.id, EngineInput::Paste)),
                Event::Ime(egui::ImeEvent::Preedit { text, .. })
                    if keyboard_focused && ime_area.is_some() =>
                {
                    // Winit clears the preedit immediately before reporting the final commit.
                    if !text.is_empty()
                        || !matches!(events.peek(), Some(Event::Ime(egui::ImeEvent::Commit(_))))
                    {
                        inputs.push((tab.id, EngineInput::ImePreedit(text.clone())));
                    }
                }
                Event::Ime(egui::ImeEvent::Commit(text))
                    if keyboard_focused && ime_area.is_some() =>
                {
                    inputs.push((tab.id, EngineInput::ImeCommit(text.clone())));
                }
                Event::Key {
                    key,
                    physical_key,
                    pressed,
                    modifiers,
                    ..
                } if keyboard_focused => {
                    let select_all = modifiers.command
                        && !modifiers.alt
                        && !modifiers.shift
                        && (*key == Key::A || *physical_key == Some(Key::A));
                    let engine_key = if select_all {
                        Some(EngineKey::Char("a".into()))
                    } else {
                        map_egui_key(*key)
                    };
                    if let Some(ekey) = engine_key {
                        let emods = EngineModifiers {
                            shift: modifiers.shift,
                            ctrl: modifiers.ctrl,
                            alt: modifiers.alt,
                            meta: modifiers.mac_cmd,
                        };
                        let ev = if *pressed {
                            EngineInput::KeyDown {
                                key: ekey,
                                modifiers: emods,
                            }
                        } else {
                            EngineInput::KeyUp {
                                key: ekey,
                                modifiers: emods,
                            }
                        };
                        inputs.push((tab.id, ev));
                    }
                }
                _ => {}
            }
        }
    });
    if held != was_held {
        ui.data_mut(|data| data.insert_temp(held_id, held));
    }
}

fn is_on_page(ctx: &egui::Context, rect: egui::Rect, page: egui::LayerId, pos: egui::Pos2) -> bool {
    rect.contains(pos) && ctx.layer_id_at(pos).is_none_or(|layer| layer == page)
}

fn map_cursor_icon(cursor: EngineCursor) -> CursorIcon {
    match cursor {
        EngineCursor::Default => CursorIcon::Default,
        EngineCursor::Pointer => CursorIcon::PointingHand,
        EngineCursor::Text => CursorIcon::Text,
        EngineCursor::Wait => CursorIcon::Wait,
        EngineCursor::Grab => CursorIcon::Grab,
        EngineCursor::Grabbing => CursorIcon::Grabbing,
        EngineCursor::NotAllowed => CursorIcon::NotAllowed,
        EngineCursor::Crosshair => CursorIcon::Crosshair,
    }
}

fn map_egui_key(key: Key) -> Option<EngineKey> {
    match key {
        Key::Enter => Some(EngineKey::Enter),
        Key::Backspace => Some(EngineKey::Backspace),
        Key::Delete => Some(EngineKey::Delete),
        Key::Tab => Some(EngineKey::Tab),
        Key::Escape => Some(EngineKey::Escape),
        Key::ArrowUp => Some(EngineKey::ArrowUp),
        Key::ArrowDown => Some(EngineKey::ArrowDown),
        Key::ArrowLeft => Some(EngineKey::ArrowLeft),
        Key::ArrowRight => Some(EngineKey::ArrowRight),
        Key::Home => Some(EngineKey::Home),
        Key::End => Some(EngineKey::End),
        Key::PageUp => Some(EngineKey::PageUp),
        Key::PageDown => Some(EngineKey::PageDown),
        _ => None,
    }
}

fn render_blocked_interstitial(
    ui: &mut Ui,
    tab: &Tab,
    blocked_host: &str,
    palette: &UiPalette,
    actions: &mut Vec<ViewportAction>,
) {
    ui.add_space(16.0);
    Frame::NONE
        .fill(palette.danger_soft)
        .stroke(Stroke::new(1.0, with_alpha(palette.danger, 180)))
        .corner_radius(palette.corner_radius())
        .inner_margin(Margin::same(20))
        .show(ui, |ui| {
            ui.label(
                RichText::new(tr("Заблокировано защитой Wooble", "Blocked by Wooble protection"))
                    .monospace()
                    .size(11.0)
                    .strong()
                    .color(palette.danger),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(tr!("Соединение с {blocked_host} не открыто", "The connection to {blocked_host} was not opened"))
                    .heading()
                    .strong()
                    .color(palette.fg),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    tr("Правило `on request` в вашем .wbl запретило этот адрес. Со страницы ничего не загружено.", "An `on request` rule in your .wbl forbids this address. Nothing was loaded from the page."),
                )
                .color(palette.muted),
            );
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if tab.can_go_back()
                    && ui
                        .add(
                            egui::Button::new(
                                RichText::new(tr("Назад", "Back")).strong().color(palette.accent_fg),
                            )
                            .fill(palette.accent)
                            .stroke(Stroke::NONE)
                            .corner_radius(palette.small_radius()),
                        )
                        .clicked()
                {
                    actions.push(ViewportAction::GoBack(tab.id));
                }
                if ui.button(tr("Изменить правила .wbl (Ctrl+E)", "Edit the .wbl rules (Ctrl+E)")).clicked() {
                    actions.push(ViewportAction::OpenEditor);
                }
            });
        });
}

/// The new-tab page: a search field, bookmarks and the tabs left asleep.
#[allow(clippy::too_many_arguments)]
fn render_start_page(
    ui: &mut Ui,
    tab: &Tab,
    sleeping: &[Tab],
    palette: &UiPalette,
    actions: &mut Vec<ViewportAction>,
    library_actions: &mut Vec<LibraryAction>,
    library_state: &mut LibraryPageState,
    start_bookmarks: &[HistoryEntry],
    recent: &[HistoryRecord],
    importing_chromium: bool,
) {
    let width = ui.available_width().min(if palette.folders { 1080.0 } else { 760.0 });
    let side = ((ui.available_width() - width) * 0.5).max(0.0);
    ui.add_space((ui.available_height() * if palette.folders { 0.05 } else { 0.16 }).min(130.0));
    if library_state.welcome {
        ui.horizontal(|ui| {
            ui.add_space(side);
            ui.allocate_ui_with_layout(Vec2::new(width, 0.0), Layout::top_down(Align::Min), |ui| {
                ui.set_width(width);
                render_welcome(ui, palette, library_actions, library_state, importing_chromium);
            });
        });
        return;
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.add_space(side);
        // Children inherit the direction, so ask for a column explicitly.
        ui.allocate_ui_with_layout(Vec2::new(width, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);

            let (rect, search) = ui.allocate_exact_size(Vec2::new(width, 54.0), Sense::click());
            let fill = if search.hovered() || search.has_focus() { palette.surface_hover } else { palette.surface };
            ui.painter().rect_filled(rect, palette.pill_radius(), fill);
            if palette.folders {
                let stroke = Stroke::new(2.0, palette.accent);
                ui.painter().rect(rect, palette.pill_radius(), palette.bg, stroke, egui::StrokeKind::Inside);
            }
            icons::paint(ui.painter(), Icon::Search, egui::pos2(rect.left() + 26.0, rect.center().y), 19.0, palette.muted);
            let text = Rect::from_min_max(egui::pos2(rect.left() + 48.0, rect.top()), rect.right_bottom() - Vec2::new(18.0, 0.0));
            let label = tr("Поиск, адрес или команда", "Search, address or command");
            text_line(ui.painter(), text, Align::Min, label, egui::FontId::proportional(palette.font_size + 3.0), palette.muted);
            text_line(ui.painter(), text, Align::Max, "Ctrl+K", egui::FontId::proportional(palette.font_size - 1.0), palette.muted);
            search.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Button, true, label));
            if search.clicked() {
                actions.push(ViewportAction::OpenPalette);
            }
            ui.add_space(18.0);

            if palette.folders {
                folder_columns(ui, tab, width, palette, actions, start_bookmarks, recent);
            } else if !start_bookmarks.is_empty() {
                let columns = ((width / 92.0).floor() as usize).clamp(1, 8);
                let cell = Vec2::new(width / columns as f32, 86.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    for page in start_bookmarks.iter().take(columns) {
                        let (rect, response) = ui.allocate_exact_size(cell, Sense::click());
                        if response.hovered() || response.has_focus() {
                            ui.painter().rect_filled(rect, palette.corner_radius(), palette.surface_hover);
                        }
                        let host = wooble_types::extract_host(&page.url);
                        let title = if page.title.is_empty() { &host } else { &page.title };
                        let icon = Rect::from_center_size(egui::pos2(rect.center().x, rect.top() + 32.0), Vec2::splat(36.0));
                        paint_letter(ui, icon, &host, title, 255);
                        let line = Rect::from_min_max(egui::pos2(rect.left() + 6.0, rect.top() + 56.0), rect.right_bottom() - Vec2::new(6.0, 6.0));
                        text_line(ui.painter(), line, Align::Center, title, egui::FontId::proportional(palette.font_size - 1.5), palette.fg);
                        response.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Link, true, title));
                        if response.on_hover_text(&page.url).clicked() {
                            actions.push(ViewportAction::Navigate { tab_id: tab.id, url: page.url.clone() });
                        }
                    }
                });
                ui.add_space(18.0);
            }

            if !sleeping.is_empty() {
                ui.label(RichText::new(tr("Продолжить", "Continue")).font(semibold(ui.ctx(), palette.font_size)).color(palette.fg));
                ui.add_space(4.0);
                let gap = 12.0;
                let columns = if width >= 600.0 { 3 } else { 1 };
                let card = Vec2::new((width - gap * (columns - 1) as f32) / columns as f32, 76.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for tab in sleeping.iter().take(columns) {
                        let (rect, response) = ui.allocate_exact_size(card, Sense::click());
                        let hot = response.hovered() || response.has_focus();
                        ui.painter().rect_filled(rect, palette.corner_radius(), if hot { palette.surface_hover } else { palette.surface });
                        let picture = Rect::from_min_size(rect.min + Vec2::splat(8.0), Vec2::new(96.0, 60.0));
                        match preview_texture(ui.ctx(), tab) {
                            Some((texture, _)) => {
                                let whole = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                                ui.painter().image(texture, picture, whole, Color32::from_white_alpha(220));
                            }
                            None => {
                                ui.painter().rect_filled(picture, palette.small_radius(), palette.bg_deep);
                                paint_favicon(ui, Rect::from_center_size(picture.center(), Vec2::splat(24.0)), tab, false);
                            }
                        }
                        let text = Rect::from_min_max(egui::pos2(picture.right() + 12.0, picture.top() + 6.0), rect.right_bottom() - Vec2::new(10.0, 14.0));
                        let (top, bottom) = text.split_top_bottom_at_fraction(0.5);
                        text_line(ui.painter(), top, Align::Min, &tab.title, egui::FontId::proportional(palette.font_size), palette.fg);
                        text_line(ui.painter(), bottom, Align::Min, &tab.host(), egui::FontId::proportional(palette.font_size - 2.0), palette.muted);
                        response.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Button, true, &tab.title));
                        if response.on_hover_text(&tab.url).clicked() {
                            actions.push(ViewportAction::Activate(tab.id));
                        }
                    }
                });
                ui.add_space(18.0);
            }

            ui.horizontal_wrapped(|ui| {
                ui.visuals_mut().widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                // Move a link that does not fit to the next row instead of breaking its words.
                let fit = |ui: &mut Ui, text: &str| {
                    let font = egui::TextStyle::Button.resolve(ui.style());
                    let text = ui.painter().layout_no_wrap(text.to_owned(), font, palette.muted);
                    let needed = text.size().x + 2.0 * ui.spacing().button_padding.x;
                    if ui.available_size_before_wrap().x < needed {
                        ui.end_row();
                    }
                };
                let link = |text: &str| egui::Button::new(RichText::new(text).color(palette.muted)).fill(Color32::TRANSPARENT);
                for (label, url) in [(tr("История", "History"), "wooble://history"), (tr("Закладки", "Bookmarks"), "wooble://bookmarks"), (tr("Пароли", "Passwords"), "wooble://passwords")] {
                    fit(ui, label);
                    if ui.add(link(label)).clicked() {
                        actions.push(ViewportAction::Navigate { tab_id: tab.id, url: url.into() });
                    }
                }
                fit(ui, tr("Настройки", "Settings"));
                if ui.add(link(tr("Настройки", "Settings"))).clicked() {
                    actions.push(ViewportAction::OpenEditor);
                }
                fit(ui, tr("Импорт из Chrome или Edge", "Import from Chrome or Edge"));
                render_chromium_import_menu(ui, library_state, importing_chromium, palette, library_actions);
                fit(ui, tr("Скачать списки блокировки", "Download blocklists"));
                if library_state.offer_filter_lists
                    && ui
                        .add(link(tr("Скачать списки блокировки", "Download blocklists")))
                        .on_hover_text(tr("Сейчас работает только встроенный список. Скачать EasyList, EasyPrivacy и Peter Lowe", "Only the built-in list is active now. Download EasyList, EasyPrivacy and Peter Lowe"))
                        .clicked()
                {
                    library_actions.push(LibraryAction::DownloadFilterLists);
                }
                #[cfg(windows)]
                fit(ui, tr("Сделать браузером по умолчанию", "Make default browser"));
                #[cfg(windows)]
                if ui
                    .add(link(if library_state.is_windows_registered() {
                        tr("Браузер по умолчанию", "Default browser")
                    } else {
                        tr("Сделать браузером по умолчанию", "Make default browser")
                    }))
                    .on_hover_text(tr("Откроет параметры Windows", "Opens Windows Settings"))
                    .clicked()
                {
                    library_actions.push(LibraryAction::RegisterDefaultBrowser);
                }
                let version = concat!("Wooble ", env!("CARGO_PKG_VERSION"));
                fit(ui, version);
                if ui.add(link(version)).on_hover_text(tr("Открыть страницу выпусков", "Open the releases page")).clicked() {
                    let url = "https://github.com/HuhDept/Wooble/releases".into();
                    actions.push(ViewportAction::Navigate { tab_id: tab.id, url });
                }
            });
        });
    });
}

/// Bookmarks and recent pages, side by side or stacked in a narrow pane.
fn folder_columns(
    ui: &mut Ui,
    tab: &Tab,
    width: f32,
    palette: &UiPalette,
    actions: &mut Vec<ViewportAction>,
    bookmarks: &[HistoryEntry],
    recent: &[HistoryRecord],
) {
    if !bookmarks.is_empty() && !recent.is_empty() && width >= 640.0 {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.vertical(|ui| bookmark_cards(ui, tab, width * 0.54, palette, actions, bookmarks));
            ui.add_space(width * 0.06);
            ui.vertical(|ui| recent_pages(ui, tab, width * 0.4, palette, actions, recent));
        });
        ui.add_space(18.0);
        return;
    }
    if !bookmarks.is_empty() {
        bookmark_cards(ui, tab, width, palette, actions, bookmarks);
        ui.add_space(18.0);
    }
    if !recent.is_empty() {
        recent_pages(ui, tab, width, palette, actions, recent);
        ui.add_space(18.0);
    }
}

fn folder_heading(ui: &mut Ui, text: &str, palette: &UiPalette) {
    ui.label(RichText::new(text).font(semibold(ui.ctx(), palette.font_size + 6.0)).color(palette.fg));
    ui.add_space(6.0);
}

fn bookmark_cards(ui: &mut Ui, tab: &Tab, width: f32, palette: &UiPalette, actions: &mut Vec<ViewportAction>, bookmarks: &[HistoryEntry]) {
    ui.set_width(width);
    folder_heading(ui, tr("Закладки", "Bookmarks"), palette);
    ui.spacing_mut().item_spacing = Vec2::splat(8.0);
    for pair in bookmarks[..bookmarks.len().min(8)].chunks(2) {
        ui.horizontal(|ui| {
            for page in pair {
                let (rect, response) = ui.allocate_exact_size(Vec2::new((width - 8.0) * 0.5, 48.0), Sense::click());
                let tint = if response.hovered() || response.has_focus() { 0.22 } else { 0.1 };
                ui.painter().rect_filled(rect, palette.corner_radius(), mix(palette.bg, palette.accent, tint));
                let host = wooble_types::extract_host(&page.url);
                let title = if page.title.is_empty() { &host } else { &page.title };
                let icon = Rect::from_center_size(egui::pos2(rect.left() + 25.0, rect.center().y), Vec2::splat(22.0));
                paint_letter(ui, icon, &host, title, 255);
                let line = Rect::from_min_max(egui::pos2(rect.left() + 46.0, rect.top()), rect.right_bottom() - Vec2::new(10.0, 0.0));
                text_line(ui.painter(), line, Align::Min, title, egui::FontId::proportional(palette.font_size), palette.fg);
                response.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Link, true, title));
                if response.on_hover_text(&page.url).clicked() {
                    actions.push(ViewportAction::Navigate { tab_id: tab.id, url: page.url.clone() });
                }
            }
        });
    }
}

fn recent_pages(ui: &mut Ui, tab: &Tab, width: f32, palette: &UiPalette, actions: &mut Vec<ViewportAction>, recent: &[HistoryRecord]) {
    ui.set_width(width);
    folder_heading(ui, tr("Недавнее", "Recent"), palette);
    ui.spacing_mut().item_spacing.y = 0.0;
    let now = unix_now_secs();
    for page in recent.iter().take(6) {
        let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 37.0), Sense::click());
        let hot = response.hovered() || response.has_focus();
        let font = egui::FontId::proportional(palette.font_size);
        let time = text_line(ui.painter(), rect, Align::Max, &format_visit_time(page.last_visited, now), egui::FontId::proportional(palette.font_size - 1.5), palette.muted);
        let title = if page.title.trim().is_empty() { &page.url } else { &page.title };
        let line = rect.with_max_x(rect.right() - time - 12.0);
        text_line(ui.painter(), line, Align::Min, title, font, if hot { palette.accent } else { palette.fg });
        ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, palette.border));
        response.widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::Link, true, title));
        if response.on_hover_text(&page.url).clicked() {
            actions.push(ViewportAction::Navigate { tab_id: tab.id, url: page.url.clone() });
        }
    }
}

/// The setup steps of a new user. Each one can be skipped and is also on the start page.
fn render_welcome(
    ui: &mut Ui,
    palette: &UiPalette,
    library_actions: &mut Vec<LibraryAction>,
    library_state: &mut LibraryPageState,
    importing_chromium: bool,
) {
    ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
    let step = |ui: &mut Ui, title: &str| {
        ui.add_space(10.0);
        ui.label(RichText::new(title).font(semibold(ui.ctx(), palette.font_size)).color(palette.fg));
    };
    ui.label(RichText::new(tr("Добро пожаловать в Wooble", "Welcome to Wooble")).font(semibold(ui.ctx(), palette.font_size + 12.0)).color(palette.fg));
    ui.label(RichText::new(tr("Несколько шагов. Любой можно пропустить.", "A few steps. You can skip any of them.")).color(palette.muted));

    step(ui, tr("Перенести закладки и историю", "Bring your bookmarks and history"));
    render_chromium_import_menu(ui, library_state, importing_chromium, palette, library_actions);

    step(ui, tr("Выбрать тему", "Choose a theme"));
    if let Some(preset) = crate::settings::theme_cards(ui, palette, library_state.theme_in_use) {
        library_state.save_theme = Some(preset);
    }

    step(ui, tr("Блокировка рекламы и трекеров", "Ad and tracker blocking"));
    if library_state.offer_filter_lists {
        if ui.button(tr("Скачать списки EasyList, EasyPrivacy и Peter Lowe", "Download the EasyList, EasyPrivacy and Peter Lowe lists")).clicked() {
            library_actions.push(LibraryAction::DownloadFilterLists);
        }
    } else {
        ui.label(RichText::new(tr("Списки скачиваются или уже установлены.", "The lists are downloading or already installed.")).color(palette.muted));
    }

    #[cfg(windows)]
    {
        step(ui, tr("Браузер по умолчанию", "Default browser"));
        if library_state.is_windows_registered() {
            ui.label(RichText::new(tr("Wooble зарегистрирован в Windows.", "Wooble is registered in Windows.")).color(palette.muted));
        } else if ui.button(tr("Сделать Wooble браузером по умолчанию", "Make Wooble the default browser")).clicked() {
            library_actions.push(LibraryAction::RegisterDefaultBrowser);
        }
    }

    ui.add_space(22.0);
    let start = egui::Button::new(RichText::new(tr("Начать", "Start")).strong().color(palette.accent_fg)).fill(palette.accent);
    if ui.add(start).clicked() {
        library_state.welcome = false;
    }
}

fn is_start_page(url: &str) -> bool {
    matches!(url, "wooble://start" | "wooble://newtab" | "https://wooble.dev/start" | "https://wooble.dev/newtab")
}

fn is_library_page(url: &str) -> bool {
    matches!(url, "wooble://history" | "wooble://bookmarks" | "wooble://passwords")
}

fn render_empty_state(ui: &mut Ui, palette: &UiPalette, actions: &mut Vec<ViewportAction>) {
    ui.centered_and_justified(|ui| {
        Frame::NONE
            .fill(palette.surface)
            .stroke(Stroke::new(1.0, palette.border))
            .corner_radius(palette.corner_radius())
            .inner_margin(Margin::same(28))
            .show(ui, |ui| {
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new(tr("Пусто", "Empty"))
                            .size(palette.font_size + 8.0)
                            .strong()
                            .color(palette.fg),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(tr("В этом пространстве нет вкладок.", "This workspace has no tabs."))
                            .color(palette.muted),
                    );
                    ui.add_space(14.0);
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(tr("Новая вкладка", "New tab"))
                                    .strong()
                                    .color(palette.accent_fg),
                            )
                            .fill(palette.accent)
                            .stroke(Stroke::NONE)
                            .corner_radius(palette.small_radius()),
                        )
                        .clicked()
                    {
                        actions.push(ViewportAction::OpenNewTab);
                    }
                });
            });
    });
}

fn chip_label(ui: &mut Ui, text: &str, fg: Color32, bg: Color32, palette: &UiPalette) {
    Frame::NONE
        .fill(bg)
        .corner_radius(palette.small_radius())
        .inner_margin(Margin::symmetric(6, 2))
        .show(ui, |ui| {
            ui.label(RichText::new(text).monospace().size(10.0).strong().color(fg));
        });
}

fn chip_button(
    ui: &mut Ui,
    text: &str,
    fg: Color32,
    bg: Color32,
    palette: &UiPalette,
) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).monospace().size(10.0).strong().color(fg))
            .fill(bg)
            .stroke(Stroke::NONE)
            .corner_radius(palette.small_radius()),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_window_over_the_page_takes_the_pointer() {
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0));
        let mut page = None;
        // A window gets its size in the first frame.
        for _ in 0..3 {
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let mut output = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| page = Some((ui.max_rect(), ui.layer_id())));
                egui::Window::new("w").fixed_pos((100.0, 100.0)).fixed_size((200.0, 200.0)).show(ui.ctx(), |ui| {
                    ui.allocate_space(egui::vec2(200.0, 200.0));
                });
            });
            output.textures_delta.clear();
        }
        let (rect, layer) = page.unwrap();
        assert!(!super::is_on_page(&ctx, rect, layer, egui::pos2(200.0, 200.0)));
        assert!(super::is_on_page(&ctx, rect, layer, egui::pos2(600.0, 400.0)));
    }
}
