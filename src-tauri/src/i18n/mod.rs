//! Lightweight, dependency-free localization for Luma.
//!
//! Every language lives in `locales/<code>.json` at the repository root and is
//! embedded into the binary at compile time. English is the base: missing keys
//! in any other catalog fall back to English and then to the key itself, so a
//! partial translation can never crash or blank a screen.
//!
//! Scope: every user-facing string is catalogued in `locales/<code>.json`
//! and translated in all 13 languages. Missing keys fall back to English (see
//! docs/LOCALIZATION.md).

use serde::Serialize;
use std::collections::BTreeMap;
use std::sync::OnceLock;

pub const DEFAULT_LANG: &str = "en";
pub const SYSTEM: &str = "system";

/// Language code (BCP-47-ish, matching `locales/<code>.json`) and its native name.
pub const LANGUAGES: &[(&str, &str)] = &[
    ("en", "English"),
    ("hy", "Հայերեն"),
    ("ru", "Русский"),
    ("de", "Deutsch"),
    ("fr", "Français"),
    ("es", "Español"),
    ("it", "Italiano"),
    ("pt", "Português"),
    ("pl", "Polski"),
    ("tr", "Türkçe"),
    ("zh-CN", "简体中文"),
    ("ja", "日本語"),
    ("ko", "한국어"),
];

const FILES: &[(&str, &str)] = &[
    ("en", include_str!("../../../locales/en.json")),
    ("hy", include_str!("../../../locales/hy.json")),
    ("ru", include_str!("../../../locales/ru.json")),
    ("de", include_str!("../../../locales/de.json")),
    ("fr", include_str!("../../../locales/fr.json")),
    ("es", include_str!("../../../locales/es.json")),
    ("it", include_str!("../../../locales/it.json")),
    ("pt", include_str!("../../../locales/pt.json")),
    ("pl", include_str!("../../../locales/pl.json")),
    ("tr", include_str!("../../../locales/tr.json")),
    ("zh-CN", include_str!("../../../locales/zh-CN.json")),
    ("ja", include_str!("../../../locales/ja.json")),
    ("ko", include_str!("../../../locales/ko.json")),
];

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct LanguageOption {
    pub code: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct I18nBundle {
    /// Language stored in settings (`"system"` or a language code).
    pub language: String,
    /// Language actually used for lookup (never `"system"`).
    pub resolved: String,
    pub languages: Vec<LanguageOption>,
    pub messages: BTreeMap<String, String>,
}

struct Catalog {
    locales: Vec<(&'static str, BTreeMap<String, String>)>,
}

impl Catalog {
    fn map(&self, code: &str) -> Option<&BTreeMap<String, String>> {
        self.locales
            .iter()
            .find(|(c, _)| *c == code)
            .map(|(_, m)| m)
    }
}

fn load_catalog() -> Catalog {
    let mut locales = Vec::with_capacity(FILES.len());
    for (code, raw) in FILES {
        let map = serde_json::from_str::<BTreeMap<String, String>>(raw).unwrap_or_else(|e| {
            debug_assert!(false, "locale {code} is not valid JSON: {e}");
            BTreeMap::new()
        });
        locales.push((*code, map));
    }
    Catalog { locales }
}

fn catalog() -> &'static Catalog {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    CATALOG.get_or_init(load_catalog)
}

pub fn is_supported(code: &str) -> bool {
    normalize_code(code).is_some()
}

/// Normalise user/BCP-47 style codes ("zh", "zh_CN", "zh-hans" → "zh-CN", "RU" → "ru").
pub fn normalize_code(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase().replace('_', "-");
    if lower.is_empty() {
        return None;
    }
    for (code, _) in LANGUAGES {
        if code.eq_ignore_ascii_case(&lower) {
            return Some(code);
        }
    }
    match lower.as_str() {
        "zh" | "zh-cn" | "zh-hans" | "zh-sg" | "zh-hans-cn" => return Some("zh-CN"),
        "pt-br" | "pt-pt" => return Some("pt"),
        _ => {}
    }
    let primary = lower.split('-').next().unwrap_or("");
    LANGUAGES
        .iter()
        .map(|(c, _)| *c)
        .find(|c| c.eq_ignore_ascii_case(primary))
}

/// Map a Win32 LANGID (primary language id in the low 10 bits) to a supported code.
pub fn langid_to_code(langid: u16) -> &'static str {
    match langid & 0x03FF {
        // Armenian is a first-class language: Armenian Windows gets Armenian UI.
        0x2B => "hy",
        0x19 => "ru",
        0x07 => "de",
        0x0C => "fr",
        0x0A => "es",
        0x10 => "it",
        0x16 => "pt",
        0x15 => "pl",
        0x1F => "tr",
        0x04 => "zh-CN",
        0x11 => "ja",
        0x12 => "ko",
        _ => DEFAULT_LANG,
    }
}

#[cfg(windows)]
fn user_default_langid() -> u16 {
    // SAFETY: GetUserDefaultUILanguage has no preconditions and cannot fail.
    unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() }
}

#[cfg(not(windows))]
fn user_default_langid() -> u16 {
    0x0409
}

pub fn system_language_code() -> &'static str {
    langid_to_code(user_default_langid())
}

/// Resolve the `general.ui_language` setting to a concrete supported code.
pub fn resolve(setting: &str) -> &'static str {
    let trimmed = setting.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case(SYSTEM) {
        return system_language_code();
    }
    if let Some(code) = normalize_code(trimmed) {
        return code;
    }
    trimmed
        .split(['-', '_'])
        .next()
        .and_then(normalize_code)
        .unwrap_or_else(system_language_code)
}

/// Look up a key for a language setting (`"system"` or a code). Falls back to
/// English and finally to the key itself so UIs never render empty text.
pub fn translate(setting_language: &str, key: &str) -> String {
    let code = resolve(setting_language);
    let cat = catalog();
    if let Some(v) = cat.map(code).and_then(|m| m.get(key)) {
        return v.clone();
    }
    if let Some(v) = cat.map(DEFAULT_LANG).and_then(|m| m.get(key)) {
        return v.clone();
    }
    key.to_string()
}

/// Complete message table for a language setting, with English fallback filled in.
pub fn messages(setting_language: &str) -> BTreeMap<String, String> {
    let code = resolve(setting_language);
    let cat = catalog();
    let mut out = cat.map(DEFAULT_LANG).cloned().unwrap_or_default();
    if let Some(localized) = cat.map(code) {
        out.extend(localized.iter().map(|(k, v)| (k.clone(), v.clone())));
    }
    out
}

/// Everything the frontend needs to localize itself and offer a language picker.
pub fn bundle(setting_language: &str) -> I18nBundle {
    I18nBundle {
        language: setting_language.to_string(),
        resolved: resolve(setting_language).to_string(),
        languages: LANGUAGES
            .iter()
            .map(|(code, name)| LanguageOption {
                code: (*code).into(),
                name: (*name).into(),
            })
            .collect(),
        messages: messages(setting_language),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_locale_files_are_valid_and_embedded() {
        let cat = catalog();
        assert_eq!(cat.locales.len(), LANGUAGES.len());
        assert_eq!(cat.locales.len(), FILES.len());
        for (code, name) in LANGUAGES {
            assert!(!name.trim().is_empty(), "{code} needs a native name");
            let map = cat
                .map(code)
                .unwrap_or_else(|| panic!("missing catalog for {code}"));
            assert!(!map.is_empty(), "{code} catalog must not be empty");
            assert!(
                FILES.iter().any(|(c, _)| c == code),
                "{code} missing from FILES"
            );
        }
    }

    #[test]
    fn every_language_has_every_english_key_with_no_empty_values() {
        let cat = catalog();
        let en = cat.map("en").expect("english catalog");
        assert!(
            en.len() >= 60,
            "unexpectedly small base catalog: {}",
            en.len()
        );
        for (code, _) in LANGUAGES {
            let map = cat.map(code).expect("catalog");
            for key in en.keys() {
                let translated = map
                    .get(key)
                    .unwrap_or_else(|| panic!("{code}.json is missing key {key}"));
                assert!(
                    !translated.trim().is_empty(),
                    "{code}.json has an empty value for {key}"
                );
            }
            for key in map.keys() {
                assert!(
                    en.contains_key(key),
                    "{code}.json has unknown key {key} which is not in en.json"
                );
            }
        }
    }

    #[test]
    fn placeholder_key_survives_in_every_language() {
        let cat = catalog();
        for (code, _) in LANGUAGES {
            let map = cat.map(code).expect("catalog");
            let key = "wizard.done_desc";
            let text = map
                .get(key)
                .unwrap_or_else(|| panic!("{code} missing {key}"));
            assert!(
                text.contains("{key}"),
                "{code}.{key} lost the {{key}} placeholder"
            );
        }
    }

    #[test]
    fn langid_mapping_covers_all_shipped_languages() {
        let pairs = [
            (0x042B, "hy"),
            (0x042B, "hy"), // Armenian is a first-class language
            (0x0419, "ru"),
            (0x0407, "de"),
            (0x040C, "fr"),
            (0x0C0A, "es"),
            (0x0410, "it"),
            (0x0416, "pt"),
            (0x0816, "pt"),
            (0x0415, "pl"),
            (0x041F, "tr"),
            (0x0804, "zh-CN"),
            (0x0411, "ja"),
            (0x0412, "ko"),
            (0x0409, "en"),
            (0x0809, "en"),
            (0x0401, "en"), // Arabic falls back to English
        ];
        for (langid, expected) in pairs {
            assert_eq!(langid_to_code(langid), expected, "langid {langid:#06X}");
        }
    }

    #[test]
    fn code_normalisation_handles_aliases_and_garbage() {
        assert_eq!(normalize_code("RU"), Some("ru"));
        assert_eq!(normalize_code(" zh_CN "), Some("zh-CN"));
        assert_eq!(normalize_code("zh"), Some("zh-CN"));
        assert_eq!(normalize_code("zh-Hans"), Some("zh-CN"));
        assert_eq!(normalize_code("pt-BR"), Some("pt"));
        assert_eq!(normalize_code("de-AT"), Some("de"));
        assert_eq!(normalize_code("xx-YY"), None);
        assert_eq!(normalize_code(""), None);
        assert_eq!(normalize_code("hy"), Some("hy"));
        assert_eq!(normalize_code("hy-AM"), Some("hy"));
        assert_eq!(normalize_code("HY_am"), Some("hy"));
        assert!(is_supported("ko"));
        assert!(is_supported("hy"));
        assert!(!is_supported("eo"));
    }

    #[test]
    fn armenian_is_first_class_and_fully_translated() {
        assert_eq!(resolve("hy"), "hy");
        assert_eq!(resolve("hy-AM"), "hy");
        assert_eq!(langid_to_code(0x042B), "hy");
        assert_eq!(translate("hy", "wizard.title"), "Բարի գալուստ Luma Overlay");
        assert_eq!(translate("hy", "nav.language"), "Լեզու");
        assert_eq!(translate("hy", "palette.act_export"), "Արտահանել հիմա");
        assert_eq!(translate("hy", "selfcheck.run"), "Գործարկել ինքնաստուգում");
        let bundle = bundle("hy");
        assert_eq!(bundle.resolved, "hy");
        assert_eq!(bundle.languages[1].code, "hy");
        // Every key in the Armenian catalog is real Armenian text (not a copy of English).
        let cat = catalog();
        let en = cat.map("en").unwrap();
        let hy = cat.map("hy").unwrap();
        let mut translated = 0;
        for (k, v) in en {
            let t = hy.get(k).unwrap_or_else(|| panic!("hy missing {k}"));
            assert!(!t.trim().is_empty(), "hy empty {k}");
            if t != v {
                translated += 1;
            }
            assert!(
                t.chars().any(|c| c.is_alphabetic()),
                "hy.{k} has no letters"
            );
        }
        assert_eq!(
            translated,
            en.len(),
            "every Armenian string should be translated, not copied from English"
        );
        // No replacement characters or stray placeholders.
        for (k, t) in hy {
            assert!(
                !t.contains('\u{FFFD}'),
                "hy.{k} contains a replacement character"
            );
            assert_eq!(
                t.matches('{').count(),
                en[k].matches('{').count(),
                "hy.{k} has a different number of placeholders"
            );
        }
    }

    #[test]
    fn resolve_uses_system_for_empty_or_system_and_falls_back_for_unknown() {
        let sys = system_language_code();
        assert_eq!(resolve("system"), sys);
        assert_eq!(resolve("SYSTEM"), sys);
        assert_eq!(resolve(""), sys);
        assert_eq!(resolve("ru"), "ru");
        assert_eq!(resolve("zh_CN"), "zh-CN");
        assert_eq!(resolve("klingon"), sys);
        assert_eq!(resolve("pt-BR"), "pt");
    }

    #[test]
    fn translate_and_messages_have_english_fallback() {
        let ru = messages("ru");
        assert_eq!(ru.get("nav.overview").map(String::as_str), Some("Обзор"));
        assert_eq!(translate("ru", "wizard.next"), "Далее");
        assert_eq!(translate("de", "nav.language"), "Sprache");
        // Unknown key falls back to the key itself; no language code can panic.
        assert_eq!(translate("ru", "does.not.exist"), "does.not.exist");
        // Every English key is present in a full bundle.
        let de = messages("de");
        let en = messages("en");
        for key in en.keys() {
            assert!(de.contains_key(key), "bundle for de is missing {key}");
        }
    }

    #[test]
    fn bundle_reports_resolved_language_and_options() {
        let b = bundle("ru");
        assert_eq!(b.language, "ru");
        assert_eq!(b.resolved, "ru");
        assert_eq!(b.languages.len(), LANGUAGES.len());
        assert_eq!(
            b.messages.get("palette.act_export").map(String::as_str),
            Some("Экспортировать сейчас")
        );
        let sys = bundle("system");
        assert_eq!(sys.language, "system");
        assert_eq!(
            sys.languages
                .iter()
                .filter(|l| l.code == sys.resolved)
                .count(),
            1
        );
    }
}
