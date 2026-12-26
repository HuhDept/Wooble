//! Line icons drawn with the painter: no icon font or textures to keep in memory.

use egui::{Color32, Painter, Pos2, Rect, Response, Sense, Stroke, Ui, Vec2, WidgetInfo};

use crate::theme::{UiPalette, with_alpha};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Back,
    Forward,
    Reload,
    Sidebar,
    Lock,
    Key,
    Warning,
    Shield,
    Star,
    Split,
    Download,
    Menu,
    Plus,
    Close,
    Moon,
    Search,
    ChevronDown,
    ChevronRight,
    Audio,
    Code,
    Settings,
    Memory,
    Reader,
    Clock,
    Globe,
}

/// Open or closed polylines on a 24 x 24 grid.
type Lines = &'static [&'static [(f32, f32)]];

impl Icon {
    fn lines(self) -> Lines {
        match self {
            Icon::Back => &[&[(15., 5.), (8., 12.), (15., 19.)]],
            Icon::Forward => &[&[(9., 5.), (16., 12.), (9., 19.)]],
            Icon::Reload => &[&[(19.5, 4.), (19.5, 8.5), (15., 8.5)]],
            Icon::Sidebar => &[
                &[(4., 5.), (20., 5.), (20., 19.), (4., 19.), (4., 5.)],
                &[(9.5, 5.), (9.5, 19.)],
            ],
            Icon::Lock => &[
                &[(5., 11.), (19., 11.), (19., 20.), (5., 20.), (5., 11.)],
                &[(8., 11.), (8., 7.5), (9.5, 5.), (12., 4.), (14.5, 5.), (16., 7.5), (16., 11.)],
            ],
            Icon::Key => &[&[(11., 12.), (20.5, 12.), (20.5, 16.)], &[(16.5, 12.), (16.5, 15.)]],
            Icon::Warning => &[
                &[(12., 4.), (21., 19.), (3., 19.), (12., 4.)],
                &[(12., 10.), (12., 14.)],
                &[(12., 16.2), (12., 16.8)],
            ],
            Icon::Shield => &[&[
                (12., 3.), (20., 6.), (20., 12.), (18.4, 16.4), (15.6, 19.2), (12., 21.),
                (8.4, 19.2), (5.6, 16.4), (4., 12.), (4., 6.), (12., 3.),
            ]],
            Icon::Star => &[&[
                (12., 4.), (14.5, 9.2), (20., 10.), (16., 14.), (17., 19.6), (12., 16.9),
                (7., 19.6), (8., 14.), (4., 10.), (9.5, 9.2), (12., 4.),
            ]],
            Icon::Split => &[
                &[(4., 5.), (20., 5.), (20., 19.), (4., 19.), (4., 5.)],
                &[(12., 5.), (12., 19.)],
            ],
            Icon::Download => &[
                &[(12., 4.), (12., 15.)],
                &[(7., 10.5), (12., 15.5), (17., 10.5)],
                &[(5., 20.), (19., 20.)],
            ],
            Icon::Menu => &[&[(5., 7.), (19., 7.)], &[(5., 12.), (19., 12.)], &[(5., 17.), (19., 17.)]],
            Icon::Plus => &[&[(12., 5.), (12., 19.)], &[(5., 12.), (19., 12.)]],
            Icon::Close => &[&[(6., 6.), (18., 18.)], &[(18., 6.), (6., 18.)]],
            Icon::Moon => &[&[
                (9.5, 4.), (9., 7.), (9.6, 10.), (11.5, 12.8), (14.2, 14.5), (17.2, 15.), (20., 14.5),
                (18.2, 17.6), (15.2, 19.6), (11.6, 20.), (8., 18.7), (5.3, 15.9), (4.1, 12.3),
                (4.7, 8.6), (6.6, 5.7), (9.5, 4.),
            ]],
            Icon::Search => &[&[(15.5, 15.5), (20.5, 20.5)]],
            Icon::ChevronDown => &[&[(6., 9.), (12., 15.), (18., 9.)]],
            Icon::ChevronRight => &[&[(9., 6.), (15., 12.), (9., 18.)]],
            Icon::Audio => &[
                &[(4., 10.), (4., 14.), (8., 14.), (13., 18.), (13., 6.), (8., 10.), (4., 10.)],
                &[(16., 9.), (17.3, 12.), (16., 15.)],
            ],
            Icon::Code => &[&[(5., 7.), (10., 12.), (5., 17.)], &[(12., 18.), (19., 18.)]],
            Icon::Settings => &[
                &[(4., 7.), (20., 7.)], &[(4., 12.), (20., 12.)], &[(4., 17.), (20., 17.)],
                &[(15., 4.8), (15., 9.2)], &[(8., 9.8), (8., 14.2)], &[(13., 14.8), (13., 19.2)],
            ],
            Icon::Memory => &[
                &[(5., 7.), (19., 7.), (19., 17.), (5., 17.), (5., 7.)],
                &[(8., 4.), (8., 7.)], &[(12., 4.), (12., 7.)], &[(16., 4.), (16., 7.)],
                &[(8., 17.), (8., 20.)], &[(12., 17.), (12., 20.)], &[(16., 17.), (16., 20.)],
            ],
            Icon::Reader => &[
                &[(6., 4.), (18., 4.), (18., 20.), (6., 20.), (6., 4.)],
                &[(9., 9.), (15., 9.)], &[(9., 12.5), (15., 12.5)], &[(9., 16.), (13., 16.)],
            ],
            Icon::Clock => &[&[(12., 7.), (12., 12.), (15.5, 14.)]],
            Icon::Globe => &[
                &[(4., 12.), (20., 12.)],
                &[(12., 4.), (9., 8.), (8.4, 12.), (9., 16.), (12., 20.), (15., 16.), (15.6, 12.), (15., 8.), (12., 4.)],
            ],
        }
    }

    fn circle(self) -> Option<((f32, f32), f32)> {
        match self {
            Icon::Search => Some(((10.5, 10.5), 6.5)),
            Icon::Key => Some(((7.5, 12.), 3.8)),
            Icon::Clock | Icon::Globe => Some(((12., 12.), 8.)),
            _ => None,
        }
    }
}

/// Paint `icon` as a square of `size` points around `center`.
pub fn paint(painter: &Painter, icon: Icon, center: Pos2, size: f32, color: Color32) {
    let k = size / 24.0;
    let at = |(x, y): (f32, f32)| center + Vec2::new(x - 12.0, y - 12.0) * k;
    let stroke = Stroke::new((1.7 * k).max(1.1), color);
    for line in icon.lines() {
        painter.line(line.iter().copied().map(at).collect(), stroke);
    }
    if let Some((middle, radius)) = icon.circle() {
        painter.circle_stroke(at(middle), radius * k, stroke);
    }
    if icon == Icon::Reload {
        let arc = (0..=20).map(|i| {
            let angle = (-35.0 - i as f32 * 14.5_f32).to_radians();
            at((12.0 + 8.0 * angle.cos(), 12.0 + 8.0 * angle.sin()))
        });
        painter.line(arc.collect(), stroke);
    }
}

/// A borderless square icon button. `label` is its tooltip and its accessible name.
pub fn button(
    ui: &mut Ui,
    icon: Icon,
    size: f32,
    enabled: bool,
    active: bool,
    palette: &UiPalette,
    label: &str,
) -> Response {
    tinted_button(ui, icon, size, enabled, active, None, palette, label)
}

/// Like [`button`], with an optional explicit icon color override (avoids double-painting).
pub(crate) fn tinted_button(
    ui: &mut Ui,
    icon: Icon,
    size: f32,
    enabled: bool,
    active: bool,
    color_override: Option<Color32>,
    palette: &UiPalette,
    label: &str,
) -> Response {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), sense);
    paint_button(ui, &response, rect, icon, enabled, active, color_override, palette);
    response.widget_info(|| WidgetInfo::labeled(egui::accesskit::Role::Button, enabled, label));
    response.on_hover_text(label)
}

pub(crate) fn paint_button(
    ui: &Ui,
    response: &Response,
    rect: Rect,
    icon: Icon,
    enabled: bool,
    active: bool,
    color_override: Option<Color32>,
    palette: &UiPalette,
) {
    if active {
        ui.painter().rect_filled(rect, palette.small_radius(), palette.accent_soft);
    } else if enabled && (response.hovered() || response.has_focus()) {
        ui.painter().rect_filled(rect, palette.small_radius(), palette.surface_hover);
    }
    let color = if !enabled {
        with_alpha(palette.muted, 95)
    } else if let Some(custom) = color_override {
        custom
    } else if active {
        palette.accent
    } else {
        crate::theme::mix(palette.muted, palette.fg, 0.55)
    };
    paint(ui.painter(), icon, rect.center(), (rect.height() * 0.6).min(18.0), color);
}
