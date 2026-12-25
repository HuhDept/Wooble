//! Pure URL / address-bar helpers.

use crate::*;

/// Address-bar input as a URL. What is not an address is searched for with the engines of the
/// `.wbl` file, or with DuckDuckGo.
pub fn normalize_url_input(raw: &str, engines: &[SearchEngine]) -> String {
    let input = raw.trim();
    if input.is_empty() {
        return "wooble://start".to_string();
    }
    let search = |keyword: &str, query: &str| {
        // The last one of repeated engines is the one in use.
        let engine = engines.iter().rfind(|engine| engine.keyword.eq_ignore_ascii_case(keyword))?;
        // `+` means a space only after `?`, `%20` everywhere.
        Some(engine.url.replace("%s", &percent_encode_query(query).replace('+', "%20")))
    };
    if let Some((keyword, query)) = input.split_once(char::is_whitespace)
        && let Some(url) = search(keyword, query.trim())
    {
        return url;
    }

    if let Ok(parsed) = url::Url::parse(input)
        && matches!(parsed.scheme(), "http" | "https" | "wooble" | "about" | "file" | "data")
    {
        let normalized = parsed.as_str();
        if matches!(parsed.scheme(), "http" | "https")
            && parsed.path() == "/"
            && parsed.query().is_none()
            && parsed.fragment().is_none()
            && !input.ends_with(['/', '\\'])
            && let Some(without_slash) = normalized.strip_suffix('/')
        {
            return without_slash.to_string();
        }
        return normalized.to_string();
    }

    let authority = input.split(['/', '?', '#']).next().unwrap_or(input);
    let local = authority.eq_ignore_ascii_case("localhost")
        || authority.get(..10).is_some_and(|prefix| prefix.eq_ignore_ascii_case("localhost:"))
        || authority == "[::1]"
        || authority.starts_with("[::1]:")
        || authority.split(':').next().is_some_and(|host| {
            // Routers and other home network devices rarely answer over HTTPS.
            host.parse::<std::net::Ipv4Addr>()
                .is_ok_and(|ip| ip.is_loopback() || ip.is_private() || ip.is_link_local())
        });
    let looks_like_host = !input.contains(char::is_whitespace)
        && (authority.contains('.') || local);

    if looks_like_host {
        if local {
            format!("http://{input}")
        } else {
            format!("https://{input}")
        }
    } else {
        search("", input).unwrap_or_else(|| format!("https://duckduckgo.com/?q={}", percent_encode_query(input)))
    }
}

pub(crate) fn percent_encode_query(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            other => {
                use std::fmt::Write;
                let _ = write!(out, "%{other:02X}");
            }
        }
    }
    out
}

/// Derive a crisp human-readable tab title from a URL.
pub fn derive_title(url: &str) -> String {
    if let Some(rest) = url.strip_prefix("wooble://blocked/") {
        return tr!("Заблокировано: {rest}", "Blocked: {rest}");
    }
    if matches!(url, "wooble://start" | "https://wooble.dev/start") {
        return tr("Новая вкладка", "New tab").to_string();
    }
    if matches!(url, "wooble://newtab" | "https://wooble.dev/newtab") {
        return tr("Новая вкладка", "New tab").to_string();
    }
    if url == "wooble://history" {
        return tr("История", "History").to_string();
    }
    if url == "wooble://bookmarks" {
        return tr("Закладки", "Bookmarks").to_string();
    }
    if url == "wooble://passwords" {
        return tr("Пароли", "Passwords").to_string();
    }
    let host = extract_host(url);
    if host.is_empty() {
        return url.to_string();
    }
    let path = extract_path(url);
    let clean_path = path.trim_matches('/');
    if clean_path.is_empty() {
        host
    } else if clean_path.chars().count() <= 24 {
        format!("{host}/{clean_path}")
    } else {
        format!("{host}/{}…", clean_path.chars().take(23).collect::<String>())
    }
}

pub(crate) fn extract_path(url: &str) -> String {
    let without_scheme = url
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url);
    match without_scheme.find('/') {
        Some(idx) => {
            let tail = &without_scheme[idx..];
            tail.split(['?', '#']).next().unwrap_or("/").to_string()
        }
        None => "/".to_string(),
    }
}

pub(crate) fn build_request_info(url: &str, resource_type: &str, is_third_party: bool) -> RequestInfo {
    RequestInfo {
        url: url.to_string(),
        host: extract_host(url),
        path: extract_path(url),
        resource_type: resource_type.to_string(),
        is_third_party,
    }
}

#[cfg(test)]
mod address_normalization_tests {
    use super::normalize_url_input;

    #[test]
    fn recognizes_schemes_and_loopback_addresses() {
        assert_eq!(normalize_url_input("HTTPS://example.com/path", &[]), "https://example.com/path");
        assert_eq!(normalize_url_input("localhost:8080/a", &[]), "http://localhost:8080/a");
        assert_eq!(normalize_url_input("[::1]:8080/a", &[]), "http://[::1]:8080/a");
        assert_eq!(normalize_url_input("127.0.0.2/a", &[]), "http://127.0.0.2/a");
        assert_eq!(normalize_url_input("192.168.1.1/admin", &[]), "http://192.168.1.1/admin");
        assert_eq!(normalize_url_input("8.8.8.8", &[]), "https://8.8.8.8");
        assert_eq!(normalize_url_input("localhost.example/a", &[]), "https://localhost.example/a");
        assert_eq!(normalize_url_input("data:text/html,hello", &[]), "data:text/html,hello");
        assert_eq!(normalize_url_input("hello world", &[]), "https://duckduckgo.com/?q=hello+world");
        assert_eq!(normalize_url_input("https://example.org", &[]), "https://example.org");
        assert_eq!(normalize_url_input("https://example.org/", &[]), "https://example.org/");
        assert_eq!(normalize_url_input("wooble://start", &[]), "wooble://start");
        assert_eq!(normalize_url_input("WOOBLE://history", &[]), "wooble://history");
        assert_eq!(
            normalize_url_input("https://evil.com\\@good.com", &[]),
            "https://evil.com/@good.com"
        );
        assert_eq!(
            normalize_url_input("https://ex\tample.com/pa\nth", &[]),
            "https://example.com/path"
        );
        assert_eq!(
            normalize_url_input("https://пример.рф/test", &[]),
            "https://xn--e1afmkfd.xn--p1ai/test"
        );
    }

    #[test]
    fn searches_use_the_engines_of_the_config() {
        let engine = |keyword: &str, url: &str| wooble_types::SearchEngine { keyword: keyword.into(), url: url.into() };
        let engines = [
            engine("w", "https://ru.wikipedia.org/wiki/%s"),
            engine("", "https://ya.ru/search/?text=%s&from=%s"),
        ];
        for (input, expected) in [
            ("w ёж  и лиса", "https://ru.wikipedia.org/wiki/%D1%91%D0%B6%20%20%D0%B8%20%D0%BB%D0%B8%D1%81%D0%B0"),
            ("W a+b", "https://ru.wikipedia.org/wiki/a%2Bb"),
            ("w", "https://ya.ru/search/?text=w&from=w"),
            ("what is rust", "https://ya.ru/search/?text=what%20is%20rust&from=what%20is%20rust"),
            ("example.org/w", "https://example.org/w"),
        ] {
            assert_eq!(normalize_url_input(input, &engines), expected, "{input}");
        }
    }

    #[test]
    fn titles_cut_long_cyrillic_paths_between_letters() {
        assert_eq!(
            super::derive_title("https://ru.wikipedia.org/wiki/Санкт-Петербургский_район"),
            "ru.wikipedia.org/wiki/Санкт-Петербургски…"
        );
        assert_eq!(super::derive_title("http://[::1]:8080/a"), "[::1]/a");
    }
}
