//! Interface language: Russian or English, chosen once per start.

use std::sync::LazyLock;

/// Whether the interface is in Russian. Follows the Windows display languages; `WOOBLE_LANG=ru` or `en`
/// overrides them, so tests can run in both.
pub fn russian() -> bool {
    static RUSSIAN: LazyLock<bool> = LazyLock::new(|| {
        prefers_russian(std::env::var("WOOBLE_LANG").into_iter().chain(sys_locale::get_locales()))
    });
    *RUSSIAN
}

/// The first locale that Wooble is translated to wins, English if there is none.
fn prefers_russian(locales: impl IntoIterator<Item = String>) -> bool {
    locales
        .into_iter()
        .find_map(|locale| match locale.split(['-', '_']).next() {
            Some(lang) if lang.eq_ignore_ascii_case("ru") => Some(true),
            Some(lang) if lang.eq_ignore_ascii_case("en") => Some(false),
            _ => None,
        })
        .unwrap_or(false)
}

/// Interface text in the current language.
pub fn tr(ru: &'static str, en: &'static str) -> &'static str {
    if russian() { ru } else { en }
}

/// `format!` with a template for each language.
#[macro_export]
macro_rules! tr {
    ($ru:literal, $en:literal $(, $arg:expr)* $(,)?) => {
        if $crate::russian() { format!($ru $(, $arg)*) } else { format!($en $(, $arg)*) }
    };
}

#[cfg(test)]
mod tests {
    #[test]
    fn first_translated_system_language_wins() {
        for (locales, russian) in [
            (&["ru-RU", "en-US"][..], true),
            (&["RU", "en-US"], true),
            (&["Ru_RU", "en-US"], true),
            (&["EN", "ru-RU"], false),
            (&["en-US", "ru-RU"], false),
            (&["kk-KZ", "ru-RU", "en-US"], true),
            (&["de-DE"], false),
            (&[], false),
        ] {
            assert_eq!(super::prefers_russian(locales.iter().map(|l| l.to_string())), russian, "{locales:?}");
        }
    }
}
