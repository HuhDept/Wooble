//! Built-in `.wbl` presets for one-click live browser customization inside the editor drawer.

pub struct WblPreset {
    pub name: &'static str,
    pub subtitle: &'static str,
    pub source: &'static str,
}

pub const PRESETS: &[WblPreset] = &[
    WblPreset {
        name: "Midnight Vertical",
        subtitle: "Indigo dark · 224px vertical rail · compact bar",
        source: r#"// Preset: Midnight Vertical
// Sleek indigo dark shell with vertical tab rail and aggressive RAM savings.

theme "midnight" {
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

memory {
    hibernate_after: 3m
    max_active_tabs: 4
    keep_alive: ["music.*", "web.telegram.org", "localhost"]
    suspend_media_in_bg: true
}

on request where host.is_tracker() or host.matches("ads.*") or host.matches("*.doubleclick.net") {
    block()
}

on tab.open where host.matches("*.news.*") {
    tab.set_js(false)
    notify("JS disabled on heavy news domain")
}

on tab.idle(3m) where !tab.audio and !tab.pinned {
    tab.hibernate()
}

bind "Ctrl+K"       => palette.toggle()
bind "Ctrl+Shift+H" => tabs.hibernate_others()
bind "Ctrl+T"       => tabs.new()
bind "Ctrl+W"       => tabs.close()
bind "Alt+S"        => view.split_toggle()
bind "Ctrl+B"       => view.sidebar_toggle()
bind "Ctrl+Shift+Z" => view.zen_toggle()
bind "Ctrl+E"       => config.toggle()
"#,
    },
    WblPreset {
        name: "Nord Compact",
        subtitle: "Arctic frost · tight 204px rail · strict 3-tab RAM cap",
        source: r#"// Preset: Nord Compact
// Cool arctic slate palette with ultra-tight memory policy.

theme "nord" {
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

memory {
    hibernate_after: 2m
    max_active_tabs: 3
    keep_alive: ["music.*", "localhost"]
    suspend_media_in_bg: true
}

on request where host.is_tracker() or host.matches("ads.*") or host.matches("*.doubleclick.net") {
    block()
}

on tab.open where host.matches("*.news.*") {
    tab.set_js(false)
    notify("Nord Shield: JS disabled on news domain")
}

on tab.idle(2m) where !tab.audio and !tab.pinned {
    tab.hibernate()
}

bind "Ctrl+K"       => palette.toggle()
bind "Ctrl+Shift+H" => tabs.hibernate_others()
bind "Ctrl+T"       => tabs.new()
bind "Ctrl+W"       => tabs.close()
bind "Alt+S"        => view.split_toggle()
bind "Ctrl+B"       => view.sidebar_toggle()
bind "Ctrl+Shift+Z" => view.zen_toggle()
bind "Ctrl+E"       => config.toggle()
"#,
    },
    WblPreset {
        name: "Minimal Horizontal",
        subtitle: "Obsidian emerald · horizontal tab strip · spacious bar",
        source: r#"// Preset: Minimal Horizontal
// Clean horizontal tab strip with emerald accent and normal topbar.

theme "minimal" {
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

memory {
    hibernate_after: 5m
    max_active_tabs: 5
    keep_alive: ["music.*", "web.telegram.org", "localhost"]
    suspend_media_in_bg: true
}

on request where host.is_tracker() or host.matches("ads.*") or host.matches("*.doubleclick.net") {
    block()
}

on tab.open where host.matches("*.news.*") {
    tab.set_js(false)
    notify("JS disabled on heavy news domain")
}

on tab.idle(5m) where !tab.audio and !tab.pinned {
    tab.hibernate()
}

bind "Ctrl+K"       => palette.toggle()
bind "Ctrl+Shift+H" => tabs.hibernate_others()
bind "Ctrl+T"       => tabs.new()
bind "Ctrl+W"       => tabs.close()
bind "Alt+S"        => view.split_toggle()
bind "Ctrl+B"       => view.sidebar_toggle()
bind "Ctrl+Shift+Z" => view.zen_toggle()
bind "Ctrl+E"       => config.toggle()
"#,
    },
    WblPreset {
        name: "Forest Vertical",
        subtitle: "Deep green · 224px vertical rail · compact bar",
        source: r#"// Preset: Forest Vertical
// Deep green shell with vertical tab rail and aggressive RAM savings.

theme "forest" {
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

memory {
    hibernate_after: 3m
    max_active_tabs: 4
    keep_alive: ["music.*", "web.telegram.org", "localhost"]
    suspend_media_in_bg: true
}

on request where host.is_tracker() or host.matches("ads.*") or host.matches("*.doubleclick.net") {
    block()
}

on tab.open where host.matches("*.news.*") {
    tab.set_js(false)
    notify("JS disabled on heavy news domain")
}

on tab.idle(3m) where !tab.audio and !tab.pinned {
    tab.hibernate()
}

bind "Ctrl+K"       => palette.toggle()
bind "Ctrl+Shift+H" => tabs.hibernate_others()
bind "Ctrl+T"       => tabs.new()
bind "Ctrl+W"       => tabs.close()
bind "Alt+S"        => view.split_toggle()
bind "Ctrl+B"       => view.sidebar_toggle()
bind "Ctrl+Shift+Z" => view.zen_toggle()
bind "Ctrl+E"       => config.toggle()
"#,
    },
    WblPreset {
        name: "Paper Daylight",
        subtitle: "Warm light · horizontal tabs · normal bar",
        source: r#"// Preset: Paper Daylight
// Warm light shell with vertical tab rail and aggressive RAM savings.

theme "paper" {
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

memory {
    hibernate_after: 3m
    max_active_tabs: 4
    keep_alive: ["music.*", "web.telegram.org", "localhost"]
    suspend_media_in_bg: true
}

on request where host.is_tracker() or host.matches("ads.*") or host.matches("*.doubleclick.net") {
    block()
}

on tab.open where host.matches("*.news.*") {
    tab.set_js(false)
    notify("JS disabled on heavy news domain")
}

on tab.idle(3m) where !tab.audio and !tab.pinned {
    tab.hibernate()
}

bind "Ctrl+K"       => palette.toggle()
bind "Ctrl+Shift+H" => tabs.hibernate_others()
bind "Ctrl+T"       => tabs.new()
bind "Ctrl+W"       => tabs.close()
bind "Alt+S"        => view.split_toggle()
bind "Ctrl+B"       => view.sidebar_toggle()
bind "Ctrl+Shift+Z" => view.zen_toggle()
bind "Ctrl+E"       => config.toggle()
"#,
    },
];
