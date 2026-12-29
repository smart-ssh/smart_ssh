//! Language set and text catalogue of the native start-up dialogs (Spec 0071
//! A11a, Spec 0101 A20).
//!
//! The dialogs run **before** the Tauri runtime and the frontend `i18n`, so
//! they cannot use the frontend's translation files and carry their own texts:
//! one flat JSON file per app locale in `startup_texts/`, embedded at build
//! time. Every file has the same keys as `en.json`; a unit test fails when a
//! locale lacks a key or changes a `{placeholder}`.
//!
//! Texts are templates with `{name}` placeholders, filled by [`render`] in a
//! single pass, so a substituted value (a path, say) is never itself
//! interpreted as a placeholder.

use std::collections::HashMap;
use std::sync::OnceLock;

/// Language of the start-up dialogs: exactly the UI languages the frontend
/// registers (`LANGUAGE_REGISTRY` in `lib/languages.ts`; a test compares the
/// two lists).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Language {
    De,
    En,
    Es,
    Fr,
    It,
    Cs,
    Pl,
    Ru,
    Uk,
    Nl,
    PtBr,
    Ja,
    Ko,
    ZhHans,
    Da,
    Fi,
    Nb,
    Sv,
    Id,
    Vi,
    Hi,
    Tr,
    El,
    Hu,
    Ro,
}

impl Language {
    pub const ALL: [Language; 25] = [
        Language::De,
        Language::En,
        Language::Es,
        Language::Fr,
        Language::It,
        Language::Cs,
        Language::Pl,
        Language::Ru,
        Language::Uk,
        Language::Nl,
        Language::PtBr,
        Language::Ja,
        Language::Ko,
        Language::ZhHans,
        Language::Da,
        Language::Fi,
        Language::Nb,
        Language::Sv,
        Language::Id,
        Language::Vi,
        Language::Hi,
        Language::Tr,
        Language::El,
        Language::Hu,
        Language::Ro,
    ];

    /// The code the frontend uses for this language (also the catalogue file
    /// name and the `language` the start-up screens receive).
    pub fn code(self) -> &'static str {
        match self {
            Language::De => "de",
            Language::En => "en",
            Language::Es => "es",
            Language::Fr => "fr",
            Language::It => "it",
            Language::Cs => "cs",
            Language::Pl => "pl",
            Language::Ru => "ru",
            Language::Uk => "uk",
            Language::Nl => "nl",
            Language::PtBr => "pt-BR",
            Language::Ja => "ja",
            Language::Ko => "ko",
            Language::ZhHans => "zh-Hans",
            Language::Da => "da",
            Language::Fi => "fi",
            Language::Nb => "nb",
            Language::Sv => "sv",
            Language::Id => "id",
            Language::Vi => "vi",
            Language::Hi => "hi",
            Language::Tr => "tr",
            Language::El => "el",
            Language::Hu => "hu",
            Language::Ro => "ro",
        }
    }

    fn catalogue_source(self) -> &'static str {
        match self {
            Language::De => include_str!("startup_texts/de.json"),
            Language::En => include_str!("startup_texts/en.json"),
            Language::Es => include_str!("startup_texts/es.json"),
            Language::Fr => include_str!("startup_texts/fr.json"),
            Language::It => include_str!("startup_texts/it.json"),
            Language::Cs => include_str!("startup_texts/cs.json"),
            Language::Pl => include_str!("startup_texts/pl.json"),
            Language::Ru => include_str!("startup_texts/ru.json"),
            Language::Uk => include_str!("startup_texts/uk.json"),
            Language::Nl => include_str!("startup_texts/nl.json"),
            Language::PtBr => include_str!("startup_texts/pt-BR.json"),
            Language::Ja => include_str!("startup_texts/ja.json"),
            Language::Ko => include_str!("startup_texts/ko.json"),
            Language::ZhHans => include_str!("startup_texts/zh-Hans.json"),
            Language::Da => include_str!("startup_texts/da.json"),
            Language::Fi => include_str!("startup_texts/fi.json"),
            Language::Nb => include_str!("startup_texts/nb.json"),
            Language::Sv => include_str!("startup_texts/sv.json"),
            Language::Id => include_str!("startup_texts/id.json"),
            Language::Vi => include_str!("startup_texts/vi.json"),
            Language::Hi => include_str!("startup_texts/hi.json"),
            Language::Tr => include_str!("startup_texts/tr.json"),
            Language::El => include_str!("startup_texts/el.json"),
            Language::Hu => include_str!("startup_texts/hu.json"),
            Language::Ro => include_str!("startup_texts/ro.json"),
        }
    }

    /// The language registered under exactly this code (`pt-BR`, not `pt`).
    pub fn from_code(code: &str) -> Option<Language> {
        Language::ALL.into_iter().find(|l| l.code() == code)
    }
}

type Catalogue = HashMap<String, String>;

fn catalogue(language: Language) -> &'static Catalogue {
    static CATALOGUES: OnceLock<Vec<Catalogue>> = OnceLock::new();
    let all = CATALOGUES.get_or_init(|| {
        Language::ALL
            .into_iter()
            .map(|l| parse_catalogue(l.catalogue_source()))
            .collect()
    });
    let index = Language::ALL
        .iter()
        .position(|l| *l == language)
        .unwrap_or_default();
    &all[index]
}

/// The embedded files are checked by `test_every_locale_has_exactly_the_keys_of_english`;
/// a file that fails to parse yields an empty catalogue, so every lookup falls
/// back to English instead of panicking on the start-up path.
fn parse_catalogue(source: &str) -> Catalogue {
    serde_json::from_str(source).unwrap_or_default()
}

/// The template for `key` in `language`; English when the locale lacks the
/// key, the key itself when English lacks it too (both are test failures, but
/// an unreadable start-up dialog must not turn into a crash).
fn template(language: Language, key: &str) -> &'static str {
    catalogue(language)
        .get(key)
        .or_else(|| catalogue(Language::En).get(key))
        .map(String::as_str)
        .unwrap_or("")
}

/// Fills the `{name}` placeholders of the text `key` in one pass over the
/// template. A `{…}` that is not in `values` stays as it is.
pub(crate) fn render(language: Language, key: &str, values: &[(&str, &str)]) -> String {
    let template = template(language, key);
    if template.is_empty() {
        return key.to_string();
    }
    fill(template, values)
}

fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let value = after.find('}').and_then(|end| {
            values
                .iter()
                .find(|(name, _)| *name == &after[..end])
                .map(|(_, value)| (end, *value))
        });
        match value {
            Some((end, value)) => {
                out.push_str(value);
                rest = &after[end + 1..];
            }
            None => {
                out.push('{');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// A text without placeholders.
pub(crate) fn plain(language: Language, key: &str) -> String {
    render(language, key, &[])
}

/// Maps a system locale value (`pt_BR.UTF-8`, `zh-TW`, `nn_NO@euro`, …) to a
/// start-up language by the rule of the frontend's `languageForLocale`
/// (`lib/languages.ts`): Portuguese is Brazilian, Chinese is Simplified unless
/// a traditional script or region (`Hant`, `TW`, `HK`, `MO`) is named, `no`/
/// `nn` are Norwegian Bokmål; any other unregistered language is `None`.
pub(crate) fn language_for_locale(raw: &str) -> Option<Language> {
    let without_encoding = raw.split(['.', '@']).next().unwrap_or_default();
    let normalised = without_encoding
        .trim()
        .replace('_', "-")
        .to_ascii_lowercase();
    let mut parts = normalised.split('-').filter(|p| !p.is_empty());
    let base = parts.next()?;
    let rest: Vec<&str> = parts.collect();
    match base {
        "pt" => Some(Language::PtBr),
        "zh" => {
            let traditional =
                rest.contains(&"hant") || rest.iter().any(|p| matches!(*p, "tw" | "hk" | "mo"));
            if rest.contains(&"hans") && !rest.contains(&"hant") || !traditional {
                Some(Language::ZhHans)
            } else {
                None
            }
        }
        "no" | "nb" | "nn" => Some(Language::Nb),
        other => Language::ALL
            .into_iter()
            .find(|l| l.code().to_ascii_lowercase() == other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn parsed(language: Language) -> BTreeMap<String, String> {
        serde_json::from_str(language.catalogue_source())
            .unwrap_or_else(|e| panic!("{} does not parse: {e}", language.code()))
    }

    fn placeholders(text: &str) -> Vec<String> {
        let mut found: Vec<String> = Vec::new();
        let mut rest = text;
        while let Some(start) = rest.find('{') {
            let after = &rest[start + 1..];
            let Some(end) = after.find('}') else { break };
            found.push(after[..end].to_string());
            rest = &after[end + 1..];
        }
        found.sort();
        found
    }

    #[test]
    fn test_every_locale_has_exactly_the_keys_of_english() {
        let english = parsed(Language::En);
        assert!(!english.is_empty());
        for language in Language::ALL {
            let catalogue = parsed(language);
            let code = language.code();
            assert!(
                catalogue.keys().eq(english.keys()),
                "{code}: keys differ from en.json"
            );
            for (key, value) in &catalogue {
                let en = &english[key];
                assert!(!value.trim().is_empty(), "{code}/{key}: empty");
                assert_eq!(
                    placeholders(value),
                    placeholders(en),
                    "{code}/{key}: placeholders differ"
                );
                assert_eq!(
                    value.matches("\n\n").count(),
                    en.matches("\n\n").count(),
                    "{code}/{key}: paragraph count differs"
                );
            }
        }
    }

    #[test]
    fn test_language_list_matches_the_frontend_registry() {
        let ts = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../apps/smart-ssh-community/frontend/src/lib/languages.ts"),
        )
        .expect("languages.ts is readable");
        let mut registered: Vec<String> = ts
            .lines()
            .filter_map(|l| l.trim().strip_prefix("code: \""))
            .filter_map(|rest| rest.split('"').next())
            .map(str::to_string)
            .collect();
        let mut ours: Vec<String> = Language::ALL.iter().map(|l| l.code().to_string()).collect();
        registered.sort();
        ours.sort();
        assert_eq!(ours, registered);
    }

    #[test]
    fn test_fill_substitutes_in_one_pass() {
        assert_eq!(
            fill("a {x} b {y} {z}", &[("x", "{y}"), ("y", "2")]),
            "a {y} b 2 {z}"
        );
        assert_eq!(fill("open { brace", &[("x", "1")]), "open { brace");
    }

    #[test]
    fn test_language_for_locale_rule() {
        assert_eq!(language_for_locale("de_DE.UTF-8"), Some(Language::De));
        assert_eq!(language_for_locale("pt_PT"), Some(Language::PtBr));
        assert_eq!(language_for_locale("zh_CN.UTF-8"), Some(Language::ZhHans));
        assert_eq!(language_for_locale("zh-TW"), None);
        assert_eq!(language_for_locale("zh-Hant"), None);
        assert_eq!(language_for_locale("nn_NO@euro"), Some(Language::Nb));
        assert_eq!(language_for_locale("xx_YY"), None);
        assert_eq!(language_for_locale("C"), None);
    }
}
