//! Built-in `.wbl` themes for the editor drawer and the start page.

pub struct WblPreset {
    pub name: &'static str,
    pub subtitle: &'static str,
    pub subtitle_ru: &'static str,
    pub source: &'static str,
}

pub const PRESETS: &[WblPreset] = &[
    WblPreset {
        name: "Midnight Vertical",
        subtitle: "Indigo dark · 224px vertical rail · compact bar",
        subtitle_ru: "Тёмный индиго · боковая панель 224px · компактная строка",
        source: r#"theme "midnight" {
    bg: #0e1017
    surface: #161a24
    fg: #e6ebf5
    muted: #8b95ad
    accent: #6c8cff
    border: #252b3b
    radius: 8
    font_size: 14
    tabs: vertical(width: 224, autohide: false)
    topbar: compact
}
"#,
    },
    WblPreset {
        name: "Nord Compact",
        subtitle: "Arctic frost · tight 204px rail · compact bar",
        subtitle_ru: "Арктический холод · узкая панель 204px · компактная строка",
        source: r#"theme "nord" {
    bg: #242933
    surface: #2e3440
    fg: #eceff4
    muted: #9aa7bd
    accent: #88c0d0
    border: #3e4656
    radius: 6
    font_size: 13
    tabs: vertical(width: 204, autohide: false)
    topbar: compact
}
"#,
    },
    WblPreset {
        name: "Minimal Horizontal",
        subtitle: "Obsidian emerald · horizontal tab strip · spacious bar",
        subtitle_ru: "Обсидиан и изумруд · вкладки сверху · просторная строка",
        source: r#"theme "minimal" {
    bg: #0b0d10
    surface: #14181f
    fg: #eef2f6
    muted: #7f8ea3
    accent: #34d399
    border: #232a36
    radius: 10
    font_size: 14
    tabs: horizontal
    topbar: normal
}
"#,
    },
    WblPreset {
        name: "Forest Vertical",
        subtitle: "Deep green · 224px vertical rail · compact bar",
        subtitle_ru: "Глубокий зелёный · боковая панель 224px · компактная строка",
        source: r#"theme "forest" {
    bg: #111a16
    surface: #1b2923
    fg: #e2efe7
    muted: #9ab1a2
    accent: #79c99b
    border: #31483a
    radius: 8
    font_size: 14
    tabs: vertical(width: 224, autohide: false)
    topbar: compact
}
"#,
    },
    WblPreset {
        name: "Paper Daylight",
        subtitle: "Warm light · horizontal tabs · normal bar",
        subtitle_ru: "Тёплая светлая · вкладки сверху · обычная строка",
        source: r#"theme "paper" {
    bg: #f3eee5
    surface: #fffaf2
    fg: #2a251e
    muted: #665d51
    accent: #8a4e2f
    border: #dacbb8
    radius: 8
    font_size: 14
    tabs: horizontal
    topbar: normal
}
"#,
    },
];
