//! Main viewport surface supporting single-tab mode and side-by-side Split View.

use std::collections::HashMap;

use egui::{
    Align, Color32, CornerRadius, CursorIcon, Event, Frame, Key, Layout, Margin,
    PointerButton, RichText, ScrollArea, Sense, Stroke, Ui, Vec2,
};
use wooble_core::{
    BookmarkRecord, BrowserCore, BrowserMetrics, HistoryEntry, HistoryRecord, Tab,
};
use wooble_engine::{
    BackendKind, EngineCursor, EngineInput, EngineKey, EngineModifiers, EngineMouseButton,
    FrameBuffer, ImeArea, is_internal_url,
};
use wooble_types::ScriptEngine;

use crate::internal_pages::{
    LibraryAction, LibraryPageState, apply_library_actions, render_bookmarks_page,
    render_chromium_import_menu, render_history_page,
};
use crate::theme::{UiPalette, mix, with_alpha};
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
    TogglePin(u64),
    FocusSplit(u64),
    SwapSplit,
    CloseSplit,
    OpenInSplit(u64),
    OpenNewTab,
    OpenEditor,
    PreviewTheme(&'static str),
}

/// Convert Servo's physical pixels to points in the currently displayed frame.
pub(crate) fn surface_points_per_pixel(rect: egui::Rect, frame: &FrameBuffer) -> Vec2 {
    Vec2::new(
        rect.width() / frame.width as f32,
        rect.height() / frame.height as f32,
    )
}

struct QuickSite {
    title: &'static str,
    url: &'static str,
    tag: &'static str,
    note: &'static str,
}

const QUICK_SITES: &[QuickSite] = &[
    QuickSite {
        title: "Example.com (Fast Test)",
        url: "https://example.com",
        tag: "LIVE WEB",
        note: "Clean minimal HTML page for instant Servo verification",
    },
    QuickSite {
        title: "Servo.org",
        url: "https://servo.org",
        tag: "ENGINE",
        note: "Official Servo browser engine website",
    },
    QuickSite {
        title: "Servo Engine Docs",
        url: "https://docs.rs/servo",
        tag: "DOCS",
        note: "WebRender & embedding architecture",
    },
    QuickSite {
        title: "World News Digest",
        url: "https://world.news.example/today",
        tag: "RULE: JS OFF",
        note: "Triggers *.news.* tab.open rule -> disables JS",
    },
    QuickSite {
        title: "Focus Lo-Fi Stream",
        url: "https://music.example.com/focus",
        tag: "KEEP-ALIVE",
        note: "Protected from hibernation by music.* glob",
    },
    QuickSite {
        title: "Tracker Stress Test",
        url: "https://ads.example.com/banner",
        tag: "RULE: BLOCK",
        note: "Triggers on request ads.* -> blocked by Shield",
    },
];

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

    if has_start {
        let (bookmarks, pending) = core.start_bookmarks();
        start_bookmarks.extend_from_slice(bookmarks);
        if pending {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(30));
        }
    }
    let mut history_records: Vec<HistoryRecord> = Vec::new();
    let mut history_pending = false;
    if has_history {
        let (items, pending) = core.history_page_items(&library_state.history_query);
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
        .inner_margin(Margin::same(if core.page_fullscreen_tab.is_some() {
            0
        } else if core.zen_mode {
            4
        } else {
            6
        }));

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
                    let gap = 10.0;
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
            ViewportAction::TogglePin(tab_id) => {
                core.toggle_pin(tab_id);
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
            ViewportAction::PreviewTheme(source) => {
                match script.preview_theme(source) {
                    Ok(()) => ui.ctx().request_repaint(),
                    Err(_) => core.push_toast("Could not load the theme preview"),
                }
            }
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
    history_records: &[HistoryRecord],
    history_pending: bool,
    bookmark_records: &[BookmarkRecord],
    bookmarks_pending: bool,
    importing_chromium: bool,
) {
    let border_stroke = if in_split && is_primary {
        Stroke::new(1.5, palette.accent)
    } else {
        Stroke::new(1.0, palette.border)
    };

    let pane_height = ui.available_height().max(180.0);

    Frame::NONE
        .fill(palette.surface)
        .stroke(border_stroke)
        .corner_radius(palette.corner_radius())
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
                    .corner_radius(CornerRadius {
                        nw: palette.radius,
                        ne: palette.radius,
                        sw: 0,
                        se: 0,
                    })
                    .inner_margin(Margin::symmetric(12, 6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let badge = if is_primary { "PRIMARY" } else { "SPLIT PANE" };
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
                                if ui.small_button("Close Split").clicked() {
                                    actions.push(ViewportAction::CloseSplit);
                                }
                                if ui.small_button("Swap").clicked() {
                                    actions.push(ViewportAction::SwapSplit);
                                }
                                if !is_primary && ui.small_button("Focus").clicked() {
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
                                } else {
                                    render_page_surface(
                                        ui,
                                        tab,
                                        stats,
                                        palette,
                                        actions,
                                        library_actions,
                                        library_state,
                                        start_bookmarks,
                                        importing_chromium,
                                    );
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
                        RichText::new(format!("Loading {} via Servo 0.9.0…", tab.host()))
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

    ui.input(|input_state| {
        if !popup_open
            && let Some(pos) = input_state.pointer.hover_pos()
            && rect.contains(pos)
        {
            let rel_x = (pos.x - rect.min.x) / points_per_pixel.x;
            let rel_y = (pos.y - rect.min.y) / points_per_pixel.y;

            if input_state.pointer.delta() != Vec2::ZERO {
                inputs.push((tab.id, EngineInput::MouseMove { x: rel_x, y: rel_y }));
            }

            let scroll = input_state.smooth_scroll_delta;
            if scroll.x.abs() > 0.01 || scroll.y.abs() > 0.01 {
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
                    if popup_opener == Some((tab.id, *button))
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
                } if rect.contains(*pos) || popup_button_release => {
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
                RichText::new("BLOCKED BY WOOBLE SHIELD")
                    .monospace()
                    .size(11.0)
                    .strong()
                    .color(palette.danger),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!("Connection to {blocked_host} was prevented"))
                    .heading()
                    .strong()
                    .color(palette.fg),
            );
            ui.add_space(6.0);
            ui.label(
                RichText::new(
                    "Your active .wbl script matched an `on request` rule and called `block()`. No document or script bytes were loaded into the engine.",
                )
                .color(palette.muted),
            );
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if tab.can_go_back()
                    && ui
                        .add(
                            egui::Button::new(
                                RichText::new("Go Back").strong().color(palette.accent_fg),
                            )
                            .fill(palette.accent)
                            .stroke(Stroke::NONE)
                            .corner_radius(palette.small_radius()),
                        )
                        .clicked()
                {
                    actions.push(ViewportAction::GoBack(tab.id));
                }
                if ui.button("Edit .wbl Rules (Ctrl+E)").clicked() {
                    actions.push(ViewportAction::OpenEditor);
                }
            });
        });
}

#[allow(clippy::too_many_arguments)]
fn render_page_surface(
    ui: &mut Ui,
    tab: &Tab,
    stats: &BrowserMetrics,
    palette: &UiPalette,
    actions: &mut Vec<ViewportAction>,
    library_actions: &mut Vec<LibraryAction>,
    library_state: &mut LibraryPageState,
    start_bookmarks: &[HistoryEntry],
    importing_chromium: bool,
) {
    // Hero domain header
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(
                RichText::new(&tab.title)
                    .size(palette.font_size + 9.0)
                    .strong()
                    .color(palette.fg),
            );
            ui.add_space(2.0);
            ui.label(
                RichText::new(&tab.url)
                    .monospace()
                    .size((palette.font_size - 1.5).max(11.0))
                    .color(palette.accent),
            );
        });
    });

    ui.add_space(12.0);

    if is_start_page(&tab.url) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            ui.menu_button("Theme preview", |ui| {
                for preset in crate::presets::PRESETS {
                    if ui.button(preset.name).clicked() {
                        actions.push(ViewportAction::PreviewTheme(preset.source));
                        ui.close();
                    }
                }
            });
            if ui
                .button("History (Ctrl+H)")
                .on_hover_text("Open native zero-RAM browsing history")
                .clicked()
            {
                actions.push(ViewportAction::Navigate {
                    tab_id: tab.id,
                    url: "wooble://history".into(),
                });
            }
            if ui
                .button("Bookmarks (Ctrl+Shift+O)")
                .on_hover_text("Open native zero-RAM bookmarks manager")
                .clicked()
            {
                actions.push(ViewportAction::Navigate {
                    tab_id: tab.id,
                    url: "wooble://bookmarks".into(),
                });
            }
            render_chromium_import_menu(
                ui,
                library_state,
                importing_chromium,
                palette,
                library_actions,
            );
            if library_state.offer_filter_lists
                && ui
                    .button("Download Adblock Lists")
                    .on_hover_text("Only the small built-in list is active. Get EasyList, EasyPrivacy & Peter Lowe")
                    .clicked()
            {
                library_actions.push(LibraryAction::DownloadFilterLists);
            }
            #[cfg(windows)]
            {
                let reg_label = if library_state.is_windows_registered() {
                    "Default Browser Settings"
                } else {
                    "Set as Default Browser"
                };
                if ui
                    .button(reg_label)
                    .on_hover_text("Register Wooble in Windows (HKCU, no admin) & open Default Apps")
                    .clicked()
                {
                    library_actions.push(LibraryAction::RegisterDefaultBrowser);
                }
            }
        });
        ui.add_space(6.0);
        if !start_bookmarks.is_empty() {
            ui.add_space(10.0);
            ui.label(RichText::new("Bookmarks").strong());
            ui.horizontal_wrapped(|ui| {
                for page in start_bookmarks {
                    let title = if page.title.is_empty() { &page.url } else { &page.title };
                    if ui.button(title).on_hover_text(&page.url).clicked() {
                        actions.push(ViewportAction::Navigate { tab_id: tab.id, url: page.url.clone() });
                    }
                }
            });
        }
    }

    // Interactive action row
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);

        if ui
            .add(
                egui::Button::new(
                    RichText::new(if tab.pinned { "Unpin Tab" } else { "Pin Tab" })
                        .color(palette.fg),
                )
                .fill(palette.bg_deep)
                .stroke(Stroke::new(1.0, palette.border))
                .corner_radius(palette.small_radius()),
            )
            .clicked()
        {
            actions.push(ViewportAction::TogglePin(tab.id));
        }

        if ui
            .add(
                egui::Button::new(RichText::new("Customize .wbl").color(palette.fg))
                    .fill(palette.bg_deep)
                    .stroke(Stroke::new(1.0, palette.border))
                    .corner_radius(palette.small_radius()),
            )
            .clicked()
        {
            actions.push(ViewportAction::OpenEditor);
        }
    });

    ui.add_space(16.0);

    // 3-card live telemetry strip
    let card_avail = ui.available_width();
    let cols = if card_avail >= 560.0 { 3 } else { 1 };
    let card_w = if cols == 3 {
        ((card_avail - 20.0) / 3.0).max(150.0)
    } else {
        card_avail.max(180.0)
    };

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(10.0, 10.0);

        metric_card(
            ui,
            card_w,
            "LIVE ENGINE VIEWS",
            &format!("{} active", stats.active_views),
            &format!(
                "Process memory: {:.1} MB · Tab footprint ~{:.1} MB",
                stats.process_ram_mb, tab.estimated_ram_mb
            ),
            palette.accent,
            palette,
        );
        metric_card(
            ui,
            card_w,
            "HIBERNATION SAVINGS",
            &format!("~{:.0} MB saved", stats.estimated_ram_saved_mb),
            &format!(
                "{} sleeping tabs of {} total",
                stats.hibernated_tabs, stats.total_tabs
            ),
            palette.success,
            palette,
        );
        metric_card(
            ui,
            card_w,
            "NETWORK SHIELD",
            &format!("{} blocked", stats.blocked_requests),
            &format!(
                "{} allowed · History {}/{}",
                stats.allowed_requests,
                tab.history_index + 1,
                tab.history.len()
            ),
            if stats.blocked_requests > 0 {
                palette.success
            } else {
                palette.muted
            },
            palette,
        );
    });

    ui.add_space(18.0);
    ui.label(
        RichText::new("QUICK LAUNCH & RULE PLAYGROUND")
            .monospace()
            .size(11.0)
            .strong()
            .color(palette.muted),
    );
    ui.add_space(8.0);

    // Responsive Quick-Launch Site Cards
    let grid_w = ui.available_width();
    let site_cols = if grid_w >= 640.0 {
        3
    } else if grid_w >= 400.0 {
        2
    } else {
        1
    };
    let site_card_w = ((grid_w - (site_cols as f32 - 1.0) * 10.0) / site_cols as f32).max(165.0);

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(10.0, 10.0);
        for site in QUICK_SITES {
            let is_current = tab.url == site.url;
            let frame_resp = Frame::NONE
                .fill(if is_current {
                    palette.surface_active
                } else {
                    palette.bg_deep
                })
                .stroke(Stroke::new(
                    1.0,
                    if is_current {
                        palette.accent
                    } else {
                        palette.border
                    },
                ))
                .corner_radius(palette.corner_radius())
                .inner_margin(Margin::same(12))
                .show(ui, |ui| {
                    ui.set_width((site_card_w - 26.0).max(120.0));
                    ui.horizontal(|ui| {
                        let (tag_fg, tag_bg) = if site.tag.contains("BLOCK") {
                            (palette.danger, palette.danger_soft)
                        } else if site.tag.contains("JS OFF") {
                            (palette.warning, palette.warning_soft)
                        } else if site.tag.contains("KEEP") {
                            (palette.success, palette.success_soft)
                        } else {
                            (palette.accent, palette.accent_soft)
                        };
                        chip_label(ui, site.tag, tag_fg, tag_bg, palette);
                    });
                    ui.add_space(6.0);
                    ui.label(RichText::new(site.title).strong().color(palette.fg));
                    ui.label(
                        RichText::new(site.url)
                            .monospace()
                            .size(10.5)
                            .color(palette.accent),
                    );
                    ui.add_space(3.0);
                    ui.label(RichText::new(site.note).small().color(palette.muted));
                })
                .response;

            let click = ui.interact(
                frame_resp.rect,
                ui.scope_id().with(("quick_site", tab.id, site.url)),
                egui::Sense::click(),
            );
            if click.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if click.clicked() {
                actions.push(ViewportAction::Navigate {
                    tab_id: tab.id,
                    url: site.url.to_string(),
                });
            }
        }
    });
}

fn is_start_page(url: &str) -> bool {
    matches!(url, "wooble://start" | "wooble://newtab" | "https://wooble.dev/start" | "https://wooble.dev/newtab")
}

fn is_library_page(url: &str) -> bool {
    matches!(url, "wooble://history" | "wooble://bookmarks")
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
                        RichText::new("Wooble Browser")
                            .size(palette.font_size + 8.0)
                            .strong()
                            .color(palette.fg),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("No active tabs in this workspace.")
                            .color(palette.muted),
                    );
                    ui.add_space(14.0);
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("+ Open New Tab")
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

fn metric_card(
    ui: &mut Ui,
    width: f32,
    label: &str,
    value: &str,
    sub: &str,
    accent: Color32,
    palette: &UiPalette,
) {
    Frame::NONE
        .fill(palette.bg_deep)
        .stroke(Stroke::new(1.0, palette.border))
        .corner_radius(palette.corner_radius())
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width((width - 26.0).max(120.0));
            ui.label(
                RichText::new(label)
                    .monospace()
                    .size(10.0)
                    .strong()
                    .color(palette.muted),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new(value)
                    .size(palette.font_size + 4.0)
                    .strong()
                    .color(accent),
            );
            ui.add_space(2.0);
            ui.label(RichText::new(sub).small().color(palette.muted));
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
