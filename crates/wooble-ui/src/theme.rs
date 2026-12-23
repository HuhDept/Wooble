//! Translates `wooble_types::ThemeConfig` into crisp, cohesive `egui::Visuals` & tokens.

use std::sync::Arc;

use egui::{
    Color32, Context, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke,
    TextStyle, Visuals,
};
use wooble_types::{Color, TabLayout, ThemeConfig};

const SEMIBOLD: &str = "semibold";

/// Use the Windows interface font, and bind [`semibold`]: egui's `strong()` only changes the color.
pub fn install_fonts(ctx: &Context) {
    let mut fonts = FontDefinitions::default();
    let dir = std::env::var_os("WINDIR").map(|dir| std::path::PathBuf::from(dir).join("Fonts"));
    let mut load = |file: &str| {
        let bytes = std::fs::read(dir.as_ref()?.join(file)).ok()?;
        fonts.font_data.insert(file.to_owned(), Arc::new(FontData::from_owned(bytes)));
        Some(file.to_owned())
    };
    let regular = load("segoeui.ttf");
    let bold = load("seguisb.ttf");
    let body = fonts.families.entry(FontFamily::Proportional).or_default();
    if let Some(name) = regular {
        body.insert(0, name);
    }
    let mut strong = body.clone();
    if let Some(name) = bold {
        strong.insert(0, name);
    }
    fonts.families.insert(FontFamily::Name(SEMIBOLD.into()), strong);
    ctx.set_fonts(fonts);
}

/// Semibold font, or the regular one where [`install_fonts`] has not run (egui panics on an unbound family).
pub fn semibold(ctx: &Context, size: f32) -> FontId {
    let family = FontFamily::Name(SEMIBOLD.into());
    if ctx.fonts(|fonts| fonts.definitions().families.contains_key(&family)) {
        FontId::new(size, family)
    } else {
        FontId::proportional(size)
    }
}

/// Convert a `wooble_types::Color` into `egui::Color32`.
pub fn to_color32(c: Color) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r, c.g, c.b, c.a)
}

/// Linearly blend two `Color32` colors (`t = 0.0` -> `a`, `t = 1.0` -> `b`).
pub fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let lerp = |x: u8, y: u8| -> u8 { ((x as f32) * (1.0 - t) + (y as f32) * t).round() as u8 };
    Color32::from_rgba_unmultiplied(
        lerp(a.r(), b.r()),
        lerp(a.g(), b.g()),
        lerp(a.b(), b.b()),
        lerp(a.a(), b.a()),
    )
}

/// Return a copy of `c` with overridden alpha channel.
pub fn with_alpha(c: Color32, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), alpha)
}

/// Relative luminance estimate in `[0.0, 1.0]` for dark/light detection.
pub fn is_dark_color(c: Color32) -> bool {
    let lum = 0.2126 * (c.r() as f32 / 255.0)
        + 0.7152 * (c.g() as f32 / 255.0)
        + 0.0722 * (c.b() as f32 / 255.0);
    lum < 0.5
}

/// Paint one line inside `rect`, cut with an ellipsis if it does not fit. Returns its width.
pub fn text_line(
    painter: &egui::Painter,
    rect: egui::Rect,
    align: egui::Align,
    text: &str,
    font: FontId,
    color: Color32,
) -> f32 {
    if text.is_empty() || rect.width() < 1.0 {
        return 0.0;
    }
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width());
    let galley = painter.layout_job(job);
    let x = match align {
        egui::Align::Min => rect.left(),
        egui::Align::Center => rect.center().x - galley.size().x * 0.5,
        egui::Align::Max => rect.right() - galley.size().x,
    };
    let width = galley.size().x;
    painter.galley(egui::pos2(x, rect.center().y - galley.size().y * 0.5), galley, color);
    width
}

/// Derived semantic palette calculated from the active `.wbl` [`ThemeConfig`].
#[derive(Debug, Clone, Copy)]
pub struct UiPalette {
    pub bg: Color32,
    pub bg_deep: Color32,
    pub surface: Color32,
    pub surface_hover: Color32,
    pub surface_active: Color32,
    pub fg: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub accent_soft: Color32,
    pub accent_fg: Color32,
    pub border: Color32,
    pub success: Color32,
    pub success_soft: Color32,
    pub warning: Color32,
    pub warning_soft: Color32,
    pub danger: Color32,
    pub danger_soft: Color32,
    pub radius: u8,
    pub font_size: f32,
    pub is_dark: bool,
    /// `tabs: folders`: the page area joins the active tab.
    pub folders: bool,
}

impl UiPalette {
    pub fn from_theme(theme: &ThemeConfig) -> Self {
        let bg = to_color32(theme.bg);
        let surface = to_color32(theme.surface);
        let fg = to_color32(theme.fg);
        let muted = to_color32(theme.muted);
        let accent = to_color32(theme.accent);
        let border = to_color32(theme.border);
        let is_dark = is_dark_color(bg);

        let bg_deep = if is_dark {
            mix(bg, Color32::BLACK, 0.28)
        } else {
            mix(bg, Color32::BLACK, 0.05)
        };
        let surface_hover = mix(surface, fg, if is_dark { 0.07 } else { 0.05 });
        let surface_active = mix(surface, accent, if is_dark { 0.16 } else { 0.12 });
        let accent_soft = with_alpha(accent, if is_dark { 42 } else { 32 });
        let accent_fg = if is_dark_color(accent) {
            Color32::WHITE
        } else {
            Color32::from_rgb(0x0b, 0x0e, 0x14)
        };

        // The bright ones are for dark themes: as text on a light background they can hardly be read.
        let (success, warning, danger) = if is_dark {
            (Color32::from_rgb(0x34, 0xd3, 0x99), Color32::from_rgb(0xf5, 0x9e, 0x0b), Color32::from_rgb(0xf8, 0x71, 0x71))
        } else {
            (Color32::from_rgb(0x0b, 0x70, 0x4c), Color32::from_rgb(0x8f, 0x55, 0x00), Color32::from_rgb(0xb9, 0x1c, 0x1c))
        };

        let soft_alpha = if is_dark { 38 } else { 32 };
        let radius = theme.radius.round().clamp(0.0, 20.0) as u8;
        let font_size = theme.font_size.clamp(11.0, 20.0);

        Self {
            bg,
            bg_deep,
            surface,
            surface_hover,
            surface_active,
            fg,
            muted,
            accent,
            accent_soft,
            accent_fg,
            border,
            success,
            success_soft: with_alpha(success, soft_alpha),
            warning,
            warning_soft: with_alpha(warning, soft_alpha),
            danger,
            danger_soft: with_alpha(danger, soft_alpha),
            radius,
            font_size,
            is_dark,
            folders: theme.tabs == TabLayout::Folders,
        }
    }

    /// Colors on the frame of the folder layout, which is filled with the accent.
    pub fn folder_frame(&self) -> Self {
        Self {
            bg_deep: self.accent,
            surface: mix(self.accent, Color32::BLACK, 0.18),
            surface_hover: mix(self.accent, Color32::BLACK, 0.3),
            surface_active: mix(self.accent, Color32::BLACK, 0.24),
            fg: self.accent_fg,
            muted: mix(self.accent_fg, self.accent, 0.12),
            accent: self.accent_fg,
            ..*self
        }
    }

    pub fn corner_radius(&self) -> CornerRadius {
        CornerRadius::same(self.radius)
    }

    pub fn pill_radius(&self) -> CornerRadius {
        CornerRadius::same(self.radius.saturating_add(4).min(24))
    }

    pub fn small_radius(&self) -> CornerRadius {
        CornerRadius::same(self.radius.saturating_sub(2).max(3))
    }
}

/// Continue the folder frame into the title bar. Windows 10 ignores it.
#[cfg(windows)]
pub fn color_title_bar(frame: &eframe::Frame, theme: &ThemeConfig) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(window: isize, attribute: u32, value: *const u32, size: u32) -> i32;
    }
    const CAPTION_COLOR: u32 = 35;
    const TEXT_COLOR: u32 = 36;
    const DEFAULT: u32 = u32::MAX;
    let Ok(handle) = frame.window_handle() else { return };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else { return };
    let palette = UiPalette::from_theme(theme);
    let color = |c: Color32| if palette.folders { u32::from_le_bytes([c.r(), c.g(), c.b(), 0]) } else { DEFAULT };
    for (attribute, value) in [(CAPTION_COLOR, color(palette.accent)), (TEXT_COLOR, color(palette.accent_fg))] {
        unsafe { DwmSetWindowAttribute(handle.hwnd.get(), attribute, &value, 4) };
    }
}

#[cfg(not(windows))]
pub fn color_title_bar(_: &eframe::Frame, _: &ThemeConfig) {}

/// Apply a [`ThemeConfig`] to `egui`'s global visuals, typography, and spacing.
pub fn apply_egui_theme(ctx: &Context, theme: &ThemeConfig) {
    let p = UiPalette::from_theme(theme);
    let mut visuals = if p.is_dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };

    let cr = p.corner_radius();
    let small_cr = p.small_radius();

    visuals.override_text_color = Some(p.fg);
    visuals.panel_fill = p.bg;
    visuals.window_fill = p.surface;
    visuals.faint_bg_color = p.surface;
    visuals.extreme_bg_color = p.bg_deep;
    visuals.hyperlink_color = p.accent;
    visuals.warn_fg_color = p.warning;
    visuals.error_fg_color = p.danger;

    visuals.window_corner_radius = cr;
    visuals.window_stroke = Stroke::new(1.0, p.border);
    visuals.menu_corner_radius = cr;

    visuals.selection.bg_fill = with_alpha(p.accent, if p.is_dark { 84 } else { 64 });
    visuals.selection.stroke = Stroke::new(1.0, p.accent);

    visuals.widgets.noninteractive.bg_fill = p.surface;
    visuals.widgets.noninteractive.weak_bg_fill = p.surface;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, p.fg);
    visuals.widgets.noninteractive.corner_radius = small_cr;

    visuals.widgets.inactive.bg_fill = p.surface;
    visuals.widgets.inactive.weak_bg_fill = p.surface_hover;
    visuals.widgets.inactive.bg_stroke = Stroke::NONE;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.fg);
    visuals.widgets.inactive.corner_radius = small_cr;

    visuals.widgets.hovered.bg_fill = p.surface_hover;
    visuals.widgets.hovered.weak_bg_fill = mix(p.surface_hover, p.fg, 0.08);
    visuals.widgets.hovered.bg_stroke = Stroke::NONE;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.2, p.fg);
    visuals.widgets.hovered.corner_radius = small_cr;

    visuals.widgets.active.bg_fill = p.surface_active;
    visuals.widgets.active.weak_bg_fill = p.surface_active;
    visuals.widgets.active.bg_stroke = Stroke::new(1.2, p.accent);
    visuals.widgets.active.fg_stroke = Stroke::new(1.5, p.fg);
    visuals.widgets.active.corner_radius = small_cr;

    visuals.widgets.open.bg_fill = p.surface_hover;
    visuals.widgets.open.weak_bg_fill = p.surface_hover;
    visuals.widgets.open.bg_stroke = Stroke::new(1.0, p.accent);
    visuals.widgets.open.fg_stroke = Stroke::new(1.0, p.fg);
    visuals.widgets.open.corner_radius = small_cr;

    ctx.all_styles_mut(|style| {
        style.visuals = visuals.clone();
        style.spacing.item_spacing = egui::vec2(6.0, 5.0);
        style.spacing.button_padding = egui::vec2(8.0, 4.0);
        style.spacing.window_margin = Margin::same(12);
        style.spacing.scroll.bar_width = 6.0;
        style.spacing.scroll.floating = true;

        style.text_styles.insert(
            TextStyle::Body,
            FontId::new(p.font_size, FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Button,
            FontId::new((p.font_size - 0.5).max(11.0), FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Small,
            FontId::new((p.font_size - 2.0).max(10.0), FontFamily::Proportional),
        );
        style.text_styles.insert(
            TextStyle::Monospace,
            FontId::new((p.font_size - 1.0).max(11.0), FontFamily::Monospace),
        );
        style.text_styles.insert(
            TextStyle::Heading,
            FontId::new(p.font_size + 5.0, FontFamily::Proportional),
        );
    });
}
