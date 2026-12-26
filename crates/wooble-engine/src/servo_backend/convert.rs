//! Pure conversions between Servo types and Wooble types.

use super::*;

pub(super) fn downscale_frame_preview(frame: &FrameBuffer) -> Option<(u32, u32, Vec<u8>)> {
    let (width, height) = (frame.width as usize, frame.height as usize);
    if width == 0
        || height == 0
        || width.checked_mul(height)?.checked_mul(4)? != frame.rgba.len()
    {
        return None;
    }
    let scale = (160.0 / width as f64).min(100.0 / height as f64).min(1.0);
    let pw = ((width as f64 * scale).round() as usize).max(1);
    let ph = ((height as f64 * scale).round() as usize).max(1);
    let mut rgba = Vec::with_capacity(pw * ph * 4);
    for row in 0..ph {
        let y = row * height / ph;
        for col in 0..pw {
            let x = col * width / pw;
            let off = (y * width + x) * 4;
            rgba.extend_from_slice(&frame.rgba[off..off + 4]);
        }
    }
    Some((pw as u32, ph as u32, rgba))
}

pub(super) fn summarize_memory_report(result: &MemoryReportResult) -> EngineMemoryReport {
    let mut summary = EngineMemoryReport::default();
    let mut entries: Vec<(String, u64)> = Vec::new();
    let mut pages = std::collections::BTreeMap::<&str, u64>::new();

    for proc_report in &result.results {
        for rep in &proc_report.reports {
            let bytes = rep.size as u64;
            let path = rep.path.join("/");
            let lower = path.to_ascii_lowercase();
            if matches!(rep.kind, ReportKind::NonExplicitSize) {
                if lower == "resident" {
                    summary.resident_bytes = summary.resident_bytes.saturating_add(bytes);
                }
                continue;
            }
            summary.total_explicit_bytes = summary.total_explicit_bytes.saturating_add(bytes);
            if let Some(urls) = rep
                .path
                .first()
                .and_then(|root| root.strip_prefix("url("))
                .and_then(|root| root.strip_suffix(')'))
            {
                *pages.entry(urls).or_default() += bytes;
            }
            if lower.contains("js") || lower.contains("spidermonkey") || lower.contains("compartment")
            {
                summary.js_bytes = summary.js_bytes.saturating_add(bytes);
            } else if lower.contains("webrender") || lower.contains("display-list") {
                summary.webrender_bytes = summary.webrender_bytes.saturating_add(bytes);
            } else if lower.contains("image-cache") || lower.contains("images") {
                summary.image_cache_bytes = summary.image_cache_bytes.saturating_add(bytes);
            } else if lower.contains("http-cache") || lower.contains("memory-cache") || lower.contains("network") {
                summary.http_cache_bytes = summary.http_cache_bytes.saturating_add(bytes);
            } else if lower.contains("layout") || lower.contains("dom") || lower.contains("url(") {
                summary.dom_layout_bytes = summary.dom_layout_bytes.saturating_add(bytes);
            }
            if bytes >= 64 * 1024 {
                entries.push((path, bytes));
            }
        }
    }

    entries.sort_by(|a, b| b.1.cmp(&a.1));
    entries.truncate(12);
    summary.top_entries = entries;
    summary.page_bytes = pages
        .into_iter()
        .map(|(urls, bytes)| (urls.split(", ").map(str::to_owned).collect(), bytes))
        .collect();
    summary
}

pub(super) fn thumbnail_favicon(image: &servo::Image) -> Option<Arc<[u8]>> {
    let (width, height) = (image.width as usize, image.height as usize);
    if width == 0 || height == 0 {
        return None;
    }
    let stride = match image.format {
        PixelFormat::K8 => 1,
        PixelFormat::KA8 => 2,
        PixelFormat::RGB8 => 3,
        PixelFormat::RGBA8 | PixelFormat::BGRA8 => 4,
    };
    let data = image.data();
    if data.len() < width.checked_mul(height)?.checked_mul(stride)? {
        return None;
    }
    let mut result = Vec::with_capacity(16 * 16 * 4);
    for y in 0..16 {
        for x in 0..16 {
            let offset = (y * height / 16 * width + x * width / 16) * stride;
            let pixel = &data[offset..offset + stride];
            result.extend_from_slice(&match image.format {
                PixelFormat::K8 => [pixel[0], pixel[0], pixel[0], 255],
                PixelFormat::KA8 => [pixel[0], pixel[0], pixel[0], pixel[1]],
                PixelFormat::RGB8 => [pixel[0], pixel[1], pixel[2], 255],
                PixelFormat::RGBA8 => [pixel[0], pixel[1], pixel[2], pixel[3]],
                PixelFormat::BGRA8 => [pixel[2], pixel[1], pixel[0], pixel[3]],
            });
        }
    }
    Some(result.into())
}

pub(super) fn extract_path(url: &str) -> String {
    let without_scheme = url.split_once("://").map(|(_, rest)| rest).unwrap_or(url);
    match without_scheme.find('/') {
        Some(idx) => without_scheme[idx..]
            .split(['?', '#'])
            .next()
            .unwrap_or("/")
            .to_string(),
        None => "/".to_string(),
    }
}

pub(super) fn map_mouse_button(btn: EngineMouseButton) -> MouseButton {
    match btn {
        EngineMouseButton::Left => MouseButton::Primary,
        EngineMouseButton::Right => MouseButton::Secondary,
        EngineMouseButton::Middle => MouseButton::Auxiliary,
    }
}

pub(super) fn map_modifiers(m: EngineModifiers) -> Modifiers {
    let mut out = Modifiers::empty();
    if m.shift {
        out |= Modifiers::SHIFT;
    }
    if m.ctrl {
        out |= Modifiers::CONTROL;
    }
    if m.alt {
        out |= Modifiers::ALT;
    }
    if m.meta {
        out |= Modifiers::META;
    }
    out
}

pub(super) fn map_engine_key(key: EngineKey) -> Key {
    match key {
        EngineKey::Char(s) => Key::Character(s),
        EngineKey::Enter => Key::Named(NamedKey::Enter),
        EngineKey::Backspace => Key::Named(NamedKey::Backspace),
        EngineKey::Delete => Key::Named(NamedKey::Delete),
        EngineKey::Tab => Key::Named(NamedKey::Tab),
        EngineKey::Escape => Key::Named(NamedKey::Escape),
        EngineKey::ArrowUp => Key::Named(NamedKey::ArrowUp),
        EngineKey::ArrowDown => Key::Named(NamedKey::ArrowDown),
        EngineKey::ArrowLeft => Key::Named(NamedKey::ArrowLeft),
        EngineKey::ArrowRight => Key::Named(NamedKey::ArrowRight),
        EngineKey::Home => Key::Named(NamedKey::Home),
        EngineKey::End => Key::Named(NamedKey::End),
        EngineKey::PageUp => Key::Named(NamedKey::PageUp),
        EngineKey::PageDown => Key::Named(NamedKey::PageDown),
    }
}

pub(super) fn map_servo_cursor(cursor: Cursor) -> EngineCursor {
    match cursor {
        Cursor::Pointer => EngineCursor::Pointer,
        Cursor::Text | Cursor::VerticalText => EngineCursor::Text,
        Cursor::Wait | Cursor::Progress => EngineCursor::Wait,
        Cursor::Grab => EngineCursor::Grab,
        Cursor::Grabbing => EngineCursor::Grabbing,
        Cursor::NotAllowed | Cursor::NoDrop => EngineCursor::NotAllowed,
        Cursor::Crosshair => EngineCursor::Crosshair,
        _ => EngineCursor::Default,
    }
}

fn is_ip_literal(host: &str) -> bool {
    host.trim_matches(['[', ']'])
        .parse::<std::net::IpAddr>()
        .is_ok()
}

/// Same registrable domain: `static.example.co.uk` belongs to `www.example.co.uk`.
pub(super) fn is_same_site(host: &str, page_host: &str) -> bool {
    if host.is_empty() || page_host.is_empty() {
        return false;
    }
    if host.eq_ignore_ascii_case(page_host) {
        return true;
    }
    if is_ip_literal(host) || is_ip_literal(page_host) {
        return false;
    }
    let host_reg = servo::reg_suffix(host);
    !host_reg.is_empty() && host_reg == servo::reg_suffix(page_host)
}

/// Only allow `http` and `https` targets for `.wbl` redirect rules.
pub(super) fn is_safe_redirect_target(target: &str) -> Option<Url> {
    let url = Url::parse(target).ok()?;
    matches!(url.scheme(), "http" | "https").then_some(url)
}

#[test]
fn same_site_uses_the_registrable_domain() {
    assert!(is_same_site("static.example.co.uk", "www.example.co.uk"));
    assert!(is_same_site("localhost", "localhost"));
    assert!(is_same_site("[::1]", "[::1]"));
    assert!(!is_same_site("other.co.uk", "www.example.co.uk"));
    assert!(!is_same_site("10.0.0.1", "10.1.0.1"));
    assert!(!is_same_site("localhost", "intranet"));
    assert!(!is_same_site("[::1]", "[::2]"));
    assert!(!is_same_site("127.0.0.1", "localhost"));
    assert!(!is_same_site("localhost", "127.0.0.1"));
    assert!(!is_same_site("", ""));
}

#[test]
fn safe_redirect_target_allows_only_http_and_https() {
    assert!(is_safe_redirect_target("https://example.com/a").is_some());
    assert!(is_safe_redirect_target("http://example.com/a").is_some());
    assert!(is_safe_redirect_target("javascript:alert(1)").is_none());
    assert!(is_safe_redirect_target("data:text/html,<script>1</script>").is_none());
    assert!(is_safe_redirect_target("file:///C:/Windows/System32").is_none());
    assert!(is_safe_redirect_target("not a url").is_none());
}
