// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The language and the region that Files uses: its words, its clock and numbers, and the order of
//! names.
//!
//! They are those of the Space. The agent gives them to every app in its environment:
//! `SEALEDOFF_WORDS` is the language SealedOff itself uses; `LC_ALL` and `LANG` name a language and
//! a region in the way every Linux program reads them. Without any of them Files uses British
//! English.
//!
//! How it works:
//! 1. The language is read from the environment and matched with the tables that `build.rs` wrote.
//! 2. If its translation is still a draft, the words are English instead.
//! 3. The region decides the clock and the separators in numbers.
//!
//! Where it fits:
//! - `shell.rs` reads it once, when Files starts.
//! - `words.rs` and `human.rs` write with [`Language::words`], `listing.rs` sorts with
//!   [`Language::compare`], and `shell.rs` passes [`Language::han`] to `text.rs`.
//! - The agent's side is in `crates/guest-agent/src/language.rs`.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::OnceLock;

use icu_collator::options::CollatorOptions;
use icu_collator::preferences::CollationNumericOrdering;
use icu_collator::{Collator, CollatorBorrowed, CollatorPreferences};
use icu_locale_core::Locale;
use sealedoff_words::{closest, Region, Words, ENGLISH};

use crate::text::Han;

/// One language: its tag, whether it runs right to left, and its lines by their keys.
type Table = (&'static str, bool, &'static [(&'static str, &'static str)]);

// `OFFERED`, the languages that may be shown, and `TABLES`, with English first. Written by
// `build.rs`.
include!(concat!(env!("OUT_DIR"), "/tables.rs"));

/// The countries that use a 12-hour clock, by the hours that CLDR prefers. A browser's `Intl`
/// answers the same.
const TWELVE_HOURS: &str = "AE AG AL AR AU BB BD BH BM BN BO BS BT CA CL CO CR CU CY DJ DM DO DZ \
    EC EG ER ET FJ FM GD GH GM GR GT GU GY HK HN IN IQ JM JO KH KI KN KP KR KW LB LC LR LS LY MO \
    MR MW MX MY NA NI NZ OM PA PE PG PH PK PR PS PW PY QA SA SB SD SG SL SO SS SV SY SZ TD TN TO \
    TT TW US UY VC VE VU WS YE ZM";

/// A language as Files uses it.
pub struct Language {
    /// The language's lines, and its region's numbers and clock.
    pub words: Words,
    /// The region whose shapes of Chinese characters are used when the text itself does not tell.
    pub han: Han,
    /// The language's order of names, or `None` when there are no rules for it.
    collator: Option<CollatorBorrowed<'static>>,
}

/// Returns the English lines, which stand in for a line that a language lacks.
fn english() -> &'static HashMap<String, String> {
    // Made once, when they are first needed.
    static ENGLISH_LINES: OnceLock<HashMap<String, String>> = OnceLock::new();
    ENGLISH_LINES.get_or_init(|| owned(TABLES[0].2))
}

/// Copies a table into a map.
fn owned(lines: &[(&str, &str)]) -> HashMap<String, String> {
    lines
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// Turns a Linux locale into a language tag: `ja_JP.UTF-8` into `ja-JP`. Returns `None` for `C` and
/// `POSIX`, which name no language.
fn tag_of(locale: &str) -> Option<String> {
    let name = locale.split(['.', '@']).next()?.replace('_', "-");
    (!matches!(name.as_str(), "" | "C" | "POSIX")).then_some(name)
}

impl Language {
    /// Reads the Space's language from this program's environment. A draft is not shown: its words
    /// are English.
    pub fn from_env() -> Self {
        Self::read(|name| std::env::var(name).ok()).spoken(OFFERED)
    }

    /// Returns this language with English words, unless `offered` holds it. Numbers are then
    /// written as in English, but the region's clock, the order of names and the shapes of Chinese
    /// characters stay.
    fn spoken(mut self, offered: &[&str]) -> Self {
        if !offered.contains(&self.words.tag()) {
            let locale = self.words.region().locale.clone();
            self.words = Self::of(ENGLISH, Some(&locale)).words;
        }
        self
    }

    /// Reads the language from an environment, whose variables `get` returns. The words are in the
    /// language of `SEALEDOFF_WORDS`, or else in the locale's; dates and numbers go by the locale.
    pub fn read(get: impl Fn(&str) -> Option<String>) -> Self {
        let locale = ["LC_ALL", "LANG"]
            .iter()
            .filter_map(|n| get(n))
            .find(|v| !v.is_empty())
            .and_then(|v| tag_of(&v));
        let has = |asked: &str| closest(asked, TABLES.iter().map(|t| t.0));
        let tag = get("SEALEDOFF_WORDS")
            .and_then(|w| has(&w))
            .or_else(|| locale.as_deref().and_then(has))
            .unwrap_or(ENGLISH);
        Self::of(tag, locale.as_deref())
    }

    /// Returns the language `tag` with the region of `locale`, such as `de-AT`. An unknown tag
    /// gives English.
    pub fn of(tag: &str, locale: Option<&str>) -> Self {
        let table = TABLES.iter().find(|t| t.0 == tag).unwrap_or(&TABLES[0]);
        Self::with(table.0, table.1, owned(table.2), locale)
    }

    /// Puts a language together from its parts. Tests use it for languages that Files does not
    /// have.
    pub(crate) fn with(
        tag: &'static str,
        rtl: bool,
        own: HashMap<String, String>,
        locale: Option<&str>,
    ) -> Self {
        let region = region(tag, locale);
        let country = region.country().unwrap_or_default();
        // A shared Chinese character is drawn differently in each region.
        let han = match tag {
            "ja" => Han::Japanese,
            "ko" => Han::Korean,
            "zh-Hant" if matches!(country, "HK" | "MO") => Han::HongKong,
            "zh-Hant" => Han::Traditional,
            _ => Han::Simplified,
        };
        // Numbers within names are compared by their value, so `file2` comes before `file10`.
        let collator = tag.parse::<Locale>().ok().and_then(|l| {
            let mut how = CollatorPreferences::from(&l);
            how.numeric_ordering = Some(CollationNumericOrdering::True);
            Collator::try_new(how, CollatorOptions::default()).ok()
        });
        Language {
            words: Words::from_lines(tag, rtl, own, english(), region),
            han,
            collator,
        }
    }

    /// Returns whether the language runs right to left.
    pub fn rtl(&self) -> bool {
        self.words.rtl()
    }

    /// Compares two names in the language's order. Numbers in them count by their value. Without
    /// rules for the language, lower-case letters are compared.
    pub fn compare(&self, a: &str, b: &str) -> Ordering {
        match &self.collator {
            Some(c) => c.compare(a, b),
            None => a.to_lowercase().cmp(&b.to_lowercase()),
        }
    }
}

/// Returns how numbers and times are written: in the way usual for the language `tag`, changed
/// where the Space's own region does otherwise.
fn region(tag: &str, locale: Option<&str>) -> Region {
    let mut r = Region::usual(tag);
    let language = |t: &str| t.split('-').next().unwrap_or_default().to_ascii_lowercase();
    let Some(locale) = locale.filter(|l| language(l) == language(tag)) else {
        // The locale is for another language, so its separators do not fit these words. Its region
        // still tells which clock the user reads.
        if let Some(l) = locale {
            r.hour24 = hour24(l).unwrap_or(r.hour24);
        }
        return r;
    };
    r.locale = locale.to_string();
    r.hour24 = hour24(locale).unwrap_or(r.hour24);
    // Regions that write numbers otherwise than most speakers of their language.
    let (decimal, group) = match (language(tag).as_str(), r.country().unwrap_or_default()) {
        ("de", "CH" | "LI") | ("it", "CH") => (".", "’"),
        ("de", "AT") => (",", "\u{a0}"),
        ("es", "MX" | "US" | "PR" | "GT" | "HN" | "NI" | "SV" | "PA" | "DO" | "PE" | "CU") => {
            (".", ",")
        }
        ("en", "ZA") => (",", "\u{a0}"),
        _ => return r,
    };
    r.decimal = decimal.into();
    r.group = group.into();
    r
}

/// Returns whether the locale's country uses a 24-hour clock, or `None` when the locale names no
/// country.
fn hour24(locale: &str) -> Option<bool> {
    // In Canada, French uses the 24-hour clock and English the 12-hour one.
    if locale == "fr-CA" {
        return Some(true);
    }
    let country = locale
        .split('-')
        .skip(1)
        .find(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_uppercase()))?;
    Some(!TWELVE_HOURS.split_whitespace().any(|c| c == country))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads the language from these variables only.
    fn read(vars: &[(&str, &str)]) -> Language {
        Language::read(|n| {
            vars.iter()
                .find(|(k, _)| *k == n)
                .map(|(_, v)| v.to_string())
        })
    }

    /// `SEALEDOFF_WORDS` comes first, then `LC_ALL`, then `LANG`, then English.
    #[test]
    fn the_space_says_which_language() {
        let tag = |v: &[(&str, &str)]| read(v).words.tag();
        assert_eq!(tag(&[]), ENGLISH);
        assert_eq!(tag(&[("LANG", "C.UTF-8")]), ENGLISH);
        assert_eq!(tag(&[("LANG", "ja_JP.UTF-8")]), "ja");
        assert_eq!(tag(&[("LANG", "zh_TW.UTF-8")]), "zh-Hant");
        assert_eq!(tag(&[("LANG", "en_US.UTF-8")]), "en-US");
        assert_eq!(tag(&[("LANG", "de_AT@euro")]), "de");
        assert_eq!(
            tag(&[("LANG", "de_DE.UTF-8"), ("LC_ALL", "fr_FR.UTF-8")]),
            "fr"
        );
        assert_eq!(tag(&[("LC_ALL", ""), ("LANG", "nl_NL.UTF-8")]), "nl");
        // `SEALEDOFF_WORDS` comes first, and a language that Files does not have is skipped.
        let both = |w| tag(&[("SEALEDOFF_WORDS", w), ("LANG", "it_IT.UTF-8")]);
        assert_eq!(both("zh-Hant"), "zh-Hant");
        assert_eq!(both("en-GB"), ENGLISH);
        assert_eq!(both("tlh"), "it");
        assert!(read(&[("LANG", "ar_EG.UTF-8")]).rtl());
    }

    /// A language that is not offered shows English words, and keeps its Chinese characters.
    #[test]
    fn a_draft_is_not_shown() {
        let ja = || read(&[("LANG", "ja_JP.UTF-8")]);
        assert_eq!(ja().spoken(&[ENGLISH, "ja"]).words.tag(), "ja");
        let held = ja().spoken(&[ENGLISH]);
        assert_eq!((held.words.tag(), held.han), (ENGLISH, Han::Japanese));
        assert!(OFFERED.contains(&ENGLISH));
    }

    #[test]
    fn the_region_says_how_times_and_numbers_are_written() {
        let r = |lang: &str| read(&[("LANG", lang)]).words.region().clone();
        assert!(r("en_GB.UTF-8").hour24 && !r("en_US.UTF-8").hour24);
        assert!(!r("en_AU.UTF-8").hour24 && r("fr_CA.UTF-8").hour24);
        assert_eq!(r("de_CH.UTF-8").group, "’");
        assert_eq!(r("es_MX.UTF-8").decimal, ".");
        assert_eq!(r("es_ES.UTF-8").decimal, ",");
        // With the words in one language and the region of another, the region gives the clock but
        // not the separators.
        let mixed = read(&[("SEALEDOFF_WORDS", "en-GB"), ("LANG", "ko_KR.UTF-8")]);
        assert!(!mixed.words.region().hour24);
        assert_eq!(mixed.words.region().decimal, ".");
    }

    #[test]
    fn chinese_characters_are_the_languages_own() {
        let han = |lang: &str| read(&[("LANG", lang)]).han;
        assert_eq!(han("ja_JP.UTF-8"), Han::Japanese);
        assert_eq!(han("ko_KR.UTF-8"), Han::Korean);
        assert_eq!(han("zh_CN.UTF-8"), Han::Simplified);
        assert_eq!(han("zh_TW.UTF-8"), Han::Traditional);
        assert_eq!(han("zh_HK.UTF-8"), Han::HongKong);
        assert_eq!(han("de_DE.UTF-8"), Han::Simplified);
    }

    /// Each language sorts in its own order, ignoring case, with numbers by their value.
    #[test]
    fn names_sort_as_the_language_sorts() {
        let sorted = |tag: &str, names: &[&str]| {
            let l = Language::of(tag, None);
            let mut v: Vec<String> = names.iter().map(|s| s.to_string()).collect();
            v.sort_by(|a, b| l.compare(a, b));
            v.join(" ")
        };
        assert_eq!(
            sorted("de", &["Zug", "Äpfel", "apfel", "file10", "File2"]),
            "apfel Äpfel File2 file10 Zug"
        );
        assert_eq!(sorted("ja", &["日本", "カ", "あ"]), "あ カ 日本");
        assert_eq!(sorted("zh-Hans", &["张", "李", "阿"]), "阿 李 张");
        // The order does not depend on Files having a translation: Swedish has none here.
        let swedish = Language::with("sv", false, HashMap::new(), None);
        assert_eq!(swedish.compare("zebra", "ärta"), Ordering::Less);
    }
}
