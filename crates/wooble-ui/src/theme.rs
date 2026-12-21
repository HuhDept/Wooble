//! Translates `wooble_types::ThemeConfig` into crisp, cohesive `egui::Visuals` & tokens.

use egui::{Color32, Context, CornerRadius, FontFamily, FontId, Margin, Stroke, TextStyle, Visuals};
use wooble_types::{Color, ThemeConfig};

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

        let success = Color32::from_rgb(0x34, 0xd3, 0x99);
        let warning = Color32::from_rgb(0xf5, 0x9e, 0x0b);
        let danger = Color32::from_rgb(0xf8, 0x71, 0x71);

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
    visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0, with_alpha(p.border, 180));
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, p.fg);
    visuals.widgets.inactive.corner_radius = small_cr;

    visuals.widgets.hovered.bg_fill = p.surface_hover;
    visuals.widgets.hovered.weak_bg_fill = p.surface_hover;
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0, mix(p.border, p.accent, 0.55));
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
