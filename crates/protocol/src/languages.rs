// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Lists the languages that the apps of a Space can be in, and names each one as the apps need it.
//!
//! A language is on the list when both Firefox and LibreOffice are translated into it on Alpine,
//! because the user reads most in those two. The languages of SealedOff itself are all among them,
//! which a test checks.
//!
//! Where it fits:
//! - `crates/engine/src/language.rs` picks a Space's language and has the translations put into its
//!   template.
//! - `crates/guest-agent/src/language.rs` fetches the translations in a builder, and sets the
//!   language in a Space.
//! - The messages are `HostMsg::Language` and `HostMsg::Translations`.

/// One language, with its names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Language {
    /// Its name on the Mac and on the web: `de`, `pt-BR`, `zh-Hans`.
    pub tag: &'static str,
    /// The region where it is usual, or empty when it has none (Esperanto).
    pub home: &'static str,
    /// The name of its translation at Mozilla; empty for the language that Firefox has built in.
    pub mozilla: &'static str,
    /// The end of the name of its package, `libreoffice-lang-…`; empty for the language that
    /// LibreOffice has built in.
    pub office: &'static str,
}

/// Makes an entry of the list.
const fn l(
    tag: &'static str,
    home: &'static str,
    mozilla: &'static str,
    office: &'static str,
) -> Language {
    Language {
        tag,
        home,
        mozilla,
        office,
    }
}

/// The language that every app has without a translation. A Space that hides who its owner is gets
/// it, unless the user chose another one for that Space.
pub const PLAIN: &str = "en-US";

/// Every language of the list, in the order of their names.
pub const LANGUAGES: &[Language] = &[
    l("af", "ZA", "af", "af"),
    l("ar", "EG", "ar", "ar"),
    l("ast", "ES", "ast", "ast"),
    l("be", "BY", "be", "be"),
    l("bg", "BG", "bg", "bg"),
    l("bn", "BD", "bn", "bn"),
    l("br", "FR", "br", "br"),
    l("bs", "BA", "bs", "bs"),
    l("ca", "ES", "ca", "ca"),
    l("cs", "CZ", "cs", "cs"),
    l("cy", "GB", "cy", "cy"),
    l("da", "DK", "da", "da"),
    l("de", "DE", "de", "de"),
    l("dsb", "DE", "dsb", "dsb"),
    l("el", "GR", "el", "el"),
    l("en-GB", "GB", "en-GB", "en_gb"),
    l("en-US", "US", "", ""),
    l("eo", "", "eo", "eo"),
    l("es", "ES", "es-ES", "es"),
    l("es-419", "MX", "es-MX", "es"),
    l("et", "EE", "et", "et"),
    l("eu", "ES", "eu", "eu"),
    l("fa", "IR", "fa", "fa"),
    l("fi", "FI", "fi", "fi"),
    l("fr", "FR", "fr", "fr"),
    l("fur", "IT", "fur", "fur"),
    l("fy", "NL", "fy-NL", "fy"),
    l("ga", "IE", "ga-IE", "ga"),
    l("gd", "GB", "gd", "gd"),
    l("gl", "ES", "gl", "gl"),
    l("gu", "IN", "gu-IN", "gu"),
    l("he", "IL", "he", "he"),
    l("hi", "IN", "hi-IN", "hi"),
    l("hr", "HR", "hr", "hr"),
    l("hsb", "DE", "hsb", "hsb"),
    l("hu", "HU", "hu", "hu"),
    l("id", "ID", "id", "id"),
    l("is", "IS", "is", "is"),
    l("it", "IT", "it", "it"),
    l("ja", "JP", "ja", "ja"),
    l("ka", "GE", "ka", "ka"),
    l("kab", "DZ", "kab", "kab"),
    l("kk", "KZ", "kk", "kk"),
    l("km", "KH", "km", "km"),
    l("kn", "IN", "kn", "kn"),
    l("ko", "KR", "ko", "ko"),
    l("lt", "LT", "lt", "lt"),
    l("lv", "LV", "lv", "lv"),
    l("mk", "MK", "mk", "mk"),
    l("mr", "IN", "mr", "mr"),
    l("my", "MM", "my", "my"),
    l("nb", "NO", "nb-NO", "nb"),
    l("ne", "NP", "ne-NP", "ne"),
    l("nl", "NL", "nl", "nl"),
    l("nn", "NO", "nn-NO", "nn"),
    l("oc", "FR", "oc", "oc"),
    l("pa", "IN", "pa-IN", "pa_in"),
    l("pl", "PL", "pl", "pl"),
    l("pt-BR", "BR", "pt-BR", "pt_br"),
    l("pt-PT", "PT", "pt-PT", "pt"),
    l("ro", "RO", "ro", "ro"),
    l("ru", "RU", "ru", "ru"),
    l("sat", "IN", "sat", "sat"),
    l("si", "LK", "si", "si"),
    l("sk", "SK", "sk", "sk"),
    l("sl", "SI", "sl", "sl"),
    l("sq", "AL", "sq", "sq"),
    l("sr", "RS", "sr", "sr"),
    l("sv", "SE", "sv-SE", "sv"),
    l("ta", "IN", "ta", "ta"),
    l("te", "IN", "te", "te"),
    l("tg", "TJ", "tg", "tg"),
    l("th", "TH", "th", "th"),
    l("tr", "TR", "tr", "tr"),
    l("uk", "UA", "uk", "uk"),
    l("uz", "UZ", "uz", "uz"),
    l("vi", "VN", "vi", "vi"),
    l("xh", "ZA", "xh", "xh"),
    l("zh-Hans", "CN", "zh-CN", "zh_cn"),
    l("zh-Hant", "TW", "zh-TW", "zh_tw"),
];

/// Returns the language with the name `tag`, if it is on the list.
pub fn language(tag: &str) -> Option<&'static Language> {
    LANGUAGES.iter().find(|l| l.tag == tag)
}

/// The regions where the Spanish of Latin America (`es-419`) is spoken. A Mac in one of them keeps
/// its region.
const LATIN_AMERICA: &[&str] = &[
    "AR", "BO", "CL", "CO", "CR", "CU", "DO", "EC", "GT", "HN", "MX", "NI", "PA", "PE", "PR", "PY",
    "SV", "US", "UY", "VE",
];

impl Language {
    /// Returns the language's name for the C library, without the encoding: `de_AT` for German in
    /// Austria, `de` when no region is told.
    ///
    /// A language that belongs to a region (`pt-BR`, `zh-Hans`, `en-GB`) keeps that region, because
    /// its translations are found by it. `region` is the Mac's region in two capital letters; for
    /// anything else the language's own region is used.
    pub fn locale(&self, region: Option<&str>) -> String {
        let plain = self.tag.split('-').next().unwrap_or(self.tag);
        let own = self.tag.contains('-');
        let region = match region {
            None if own => self.home,
            None => "",
            Some(r) if !region_ok(r) => self.home,
            // English is used everywhere: a Mac in Germany may have English words and German dates.
            Some(r) if !own || self.tag == PLAIN => r,
            Some(r) if self.tag == "es-419" && LATIN_AMERICA.contains(&r) => r,
            Some(_) => self.home,
        };
        if region.is_empty() {
            plain.into()
        } else {
            format!("{plain}_{region}")
        }
    }
}

/// Returns whether `r` has the form of a region: two capital letters.
fn region_ok(r: &str) -> bool {
    r.len() == 2 && r.bytes().all(|b| b.is_ascii_uppercase())
}

/// Returns whether `l` has the form `de` or `de_AT`. So it can't be taken for a path, or for
/// something else by a shell.
pub fn locale_ok(l: &str) -> bool {
    let (language, region) = l.split_once('_').unwrap_or((l, "AA"));
    (2..=3).contains(&language.len())
        && language.bytes().all(|b| b.is_ascii_lowercase())
        && region_ok(region)
}

/// The longest name of a time zone, in bytes.
pub const MAX_ZONE: usize = 64;

/// Returns whether `z` has the form of a time zone's name (`Europe/Vienna`). It becomes a path
/// under `/usr/share/zoneinfo`, so each part begins with a letter and is plain.
pub fn zone_ok(z: &str) -> bool {
    z.len() <= MAX_ZONE
        && z.split('/').all(|p| {
            p.starts_with(|c: char| c.is_ascii_alphabetic())
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_+-".contains(&b))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every language that SealedOff has, or may have next, is on the list, and no language is on
    /// it twice.
    #[test]
    fn the_list_has_every_language_of_sealedoffs_and_no_other_twice() {
        // The languages of SealedOff itself, and those it may have next.
        for tag in [
            "en-US", "en-GB", "de", "fr", "es", "it", "pt-BR", "nl", "ja", "ko", "zh-Hans",
            "zh-Hant", "ar", "he", "tr", "ru", "pl", "sv", "hi", "id", "pt-PT", "es-419",
        ] {
            assert!(language(tag).is_some(), "{tag}");
        }
        let tags: std::collections::BTreeSet<_> = LANGUAGES.iter().map(|l| l.tag).collect();
        assert_eq!(tags.len(), LANGUAGES.len());
        for l in LANGUAGES {
            assert!(locale_ok(&l.locale(None)), "{}", l.tag);
            assert!(locale_ok(&l.locale(Some(l.home))), "{}", l.tag);
            assert_eq!(l.mozilla.is_empty(), l.tag == PLAIN, "{}", l.tag);
            assert_eq!(l.office.is_empty(), l.tag == PLAIN, "{}", l.tag);
        }
        assert!(language("qps").is_none() && language("").is_none());
    }

    #[test]
    fn a_language_takes_the_macs_region_unless_it_is_one_regions_own() {
        let of = |tag: &str, r| language(tag).unwrap().locale(r);
        assert_eq!(of("de", Some("AT")), "de_AT");
        assert_eq!(of("en-US", Some("DE")), "en_DE");
        assert_eq!(of("pt-BR", Some("DE")), "pt_BR");
        assert_eq!(of("zh-Hant", Some("CN")), "zh_TW");
        assert_eq!(of("es-419", Some("AR")), "es_AR");
        assert_eq!(of("es-419", Some("DE")), "es_MX");
        // When no region is told, none is named, unless the translations are found by it.
        assert_eq!(of("de", None), "de");
        assert_eq!(of("en-US", None), "en_US");
        assert_eq!(of("zh-Hans", None), "zh_CN");
        // The Mac names no region, or something that is not one.
        assert_eq!(of("ja", Some("")), "ja_JP");
        assert_eq!(of("eo", Some("419")), "eo");
    }

    #[test]
    fn a_locale_and_a_time_zone_are_plain_names() {
        for l in ["de", "de_AT", "kab_DZ"] {
            assert!(locale_ok(l), "{l}");
        }
        for l in [
            "",
            "d",
            "DE",
            "de_",
            "de_at",
            "de_AT.UTF-8",
            "../x",
            "de AT",
            "C",
        ] {
            assert!(!locale_ok(l), "{l}");
        }
        for z in [
            "UTC",
            "Europe/Vienna",
            "America/Argentina/Buenos_Aires",
            "Etc/GMT+5",
        ] {
            assert!(zone_ok(z), "{z}");
        }
        let long = "A".repeat(MAX_ZONE + 1);
        for z in [
            "",
            "/etc/passwd",
            "../../etc",
            "Europe/../x",
            "Europe//Vienna",
            "a b",
            ":UTC",
            &long,
        ] {
            assert!(!zone_ok(z), "{z}");
        }
    }
}
