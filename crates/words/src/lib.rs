// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Gives every text that SealedOff shows, in the user's language, to the app's screen and to what
//! the Mac draws itself: the menu bar panel, notifications and questions.
//!
//! Each text has a key, and each language is a table from keys to lines. British English is the
//! source and has every key. A line that another table lacks is shown in English, never as its key.
//!
//! How it works:
//! - **The tables.** English is `words/en.js`. Each other language is `words/lang/<tag>.json`,
//!   a flat object with the same keys; `en-US` holds only the lines that differ. All are built into
//!   the program.
//! - **The language** is the first one on the Mac's list for this app that SealedOff has and may
//!   offer, else English ([`choose`], [`offered`]). It is set once, when the app starts
//!   ([`speak`]), and read with [`Words::load`].
//! - **Counts** follow the language's own rules, those of the Unicode CLDR ([`Words::plural`]). The
//!   key of a counted line has an ending: `.many` is the general form that every language has, and
//!   `.one` is English's form for one. Languages that need more add `.zero`, `.two`, `.few` and
//!   `.lots`, which is the form CLDR calls "many".
//! - **Right to left.** A value put into a sentence is enclosed in invisible Unicode marks
//!   (isolates) if it may run the other way. An Arabic name in an English sentence then reads
//!   correctly, and the reverse.
//!
//! The files:
//! - `plurals.rs`: which form of a counted line a number takes.
//! - `region.rs`: how a region writes numbers and times.
//! - `trying.rs`: two made-up languages for tests.
//! - `tests.rs`: the tests.
//!
//! Where it fits:
//! - `crates/platform-macos/src/language.rs` asks the Mac for its languages and its region and
//!   calls [`speak`]. The engine, the Mac's own windows and the app's Rust side then use [`Words`].
//! - The app's screen gets the table as it opens ([`Words::for_the_screen`]), and
//!   the Mac app applies the same rules there.
//! - Files, the app in every Space, carries only the lines it needs ([`parts`],
//!   [`Words::from_lines`]).

#![forbid(unsafe_code)]

use serde::Serialize;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, OnceLock, RwLock};

mod plurals;
mod region;
#[cfg(any(test, feature = "try-languages"))]
mod trying;

pub use plurals::Count;
pub use region::Region;

/// A language that SealedOff's texts are translated into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Language {
    /// Its BCP 47 tag, the name that the Mac and the web use for it.
    pub tag: &'static str,
    /// Its name in the language itself.
    pub name: &'static str,
    /// Whether it is written from right to left.
    pub rtl: bool,
    /// Its table, as the JSON text of `words/lang/<tag>.json`.
    table: &'static str,
}

// Writes the list of languages, with the table of each read from its file when this crate is built.
macro_rules! languages {
    ($($tag:literal $name:literal $rtl:literal,)*) => {
        &[$(Language {
            tag: $tag,
            name: $name,
            rtl: $rtl,
            table: include_str!(concat!("../../../words/lang/", $tag, ".json")),
        }),*]
    };
}

/// Every language in the program except British English, which is the source.
pub const LANGUAGES: &[Language] = languages! {
    "en-US" "English (US)" false,
    "de" "Deutsch" false,
    "fr" "Français" false,
    "es" "Español" false,
    "it" "Italiano" false,
    "pt-BR" "Português (Brasil)" false,
    "nl" "Nederlands" false,
    "ja" "日本語" false,
    "ko" "한국어" false,
    "zh-Hans" "简体中文" false,
    "zh-Hant" "繁體中文" false,
    "ar" "العربية" true,
};

/// Who has read each language's texts, as `scripts/release-languages.mjs` records it.
const REVIEWS: &str = include_str!("../../../release/languages.json");

/// Returns whether SealedOff may offer the language `tag` to its users.
///
/// These are English and each language that has a reviewer and two readings of the texts about
/// safety in `release/languages.json`. The others can be tried with `SEALEDOFF_LANG` in a
/// build made for that.
pub fn offered(tag: &str) -> bool {
    /// One language's entry in the file.
    #[derive(serde::Deserialize)]
    struct Read {
        /// Who has read the whole table.
        reviewed: Option<serde_json::Value>,
        /// Who has read the texts about safety, one entry for each reading.
        safety: Vec<serde_json::Value>,
    }
    static READ: OnceLock<HashMap<String, Read>> = OnceLock::new();
    // `scripts/release-languages.mjs` checks this file for the gate. If it cannot be read, only
    // English is offered.
    let read = READ.get_or_init(|| serde_json::from_str(REVIEWS).unwrap_or_default());
    matches!(tag, ENGLISH | "en-US")
        || read
            .get(tag)
            .is_some_and(|r| r.reviewed.is_some() && r.safety.len() >= 2)
}

/// The tag of the source language, British English.
pub const ENGLISH: &str = "en-GB";
/// The file with the English lines. It is JavaScript, because the app's screen loads it too.
const SOURCE: &str = include_str!("../../../words/en.js");

/// Returns the English table, read from [`SOURCE`] at the first call.
///
/// Each line of the file holds one key and its text, in one pair of quotes, and with no escapes but
/// `\'` and `\n`. A test makes sure that the file keeps to that.
fn english() -> &'static HashMap<String, String> {
    static TABLE: OnceLock<HashMap<String, String>> = OnceLock::new();
    TABLE.get_or_init(|| {
        let mut map = HashMap::new();
        for line in SOURCE.lines() {
            let Some((key, rest)) = line
                .trim()
                .strip_prefix('\'')
                .and_then(|l| l.split_once("': "))
            else {
                continue;
            };
            let value = rest.trim_end_matches(',');
            if let Some(q @ ('\'' | '"')) = value.chars().next() {
                if value.len() >= 2 && value.ends_with(q) {
                    let said = value[1..value.len() - 1]
                        .replace("\\'", "'")
                        .replace("\\n", "\n");
                    map.insert(key.to_string(), said);
                }
            }
        }
        map
    })
}

/// Returns the tag of the language to use on a Mac whose list of languages for this app is
/// `preferred`, the best first.
///
/// It is the first that SealedOff has and may offer ([`offered`]), else English. A language counts
/// wherever it is spoken, so Austrian German gets German. For Chinese, the script decides.
pub fn choose(preferred: &[String]) -> &'static str {
    choose_from(preferred, offered)
}

/// Does the work of [`choose`], with `may` in the place of [`offered`], so that tests can offer any
/// language.
fn choose_from(preferred: &[String], may: impl Fn(&str) -> bool) -> &'static str {
    let tags = || LANGUAGES.iter().map(|l| l.tag).filter(|t| may(t));
    preferred
        .iter()
        .find_map(|p| closest(p, tags()))
        .unwrap_or(ENGLISH)
}

/// Returns the one of `tags` that suits a user who asked for the language `asked`, or `None` if
/// none does. British English is always returned for English from outside the United States,
/// whether or not it is among `tags`.
pub fn closest<'a>(asked: &str, mut tags: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let asked = asked.replace('_', "-");
    let mut parts = asked.split('-');
    let language = parts.next()?.to_ascii_lowercase();
    let rest: Vec<String> = parts.map(|p| p.to_ascii_lowercase()).collect();
    let has = |x: &str| rest.iter().any(|p| p == x);
    let tag = match language.as_str() {
        // The Mac means American English by "en" alone. English of any other country is British
        // here.
        "en" if rest.is_empty() || has("us") => "en-US",
        "en" => return Some(ENGLISH),
        "pt" => "pt-BR",
        "zh" if has("hant") || (!has("hans") && (has("tw") || has("hk") || has("mo"))) => "zh-Hant",
        "yue" if !has("hans") => "zh-Hant",
        "zh" | "yue" => "zh-Hans",
        l => l,
    };
    tags.find(|t| *t == tag)
}

/// The lines of one language that a program needs, for a program that does not carry all of them.
/// Files, the app in every Space, is one.
pub struct Part {
    /// The language's BCP 47 tag.
    pub tag: &'static str,
    /// Whether the language is written from right to left.
    pub rtl: bool,
    /// The texts by their keys.
    pub lines: BTreeMap<String, String>,
}

/// Returns, for every language, the lines whose key `keep` accepts, with English first.
///
/// A build script calls this and writes the result into its program, which reads the lines back
/// with [`Words::from_lines`].
pub fn parts(keep: impl Fn(&str) -> bool) -> Vec<Part> {
    let some = |all: &HashMap<String, String>| {
        all.iter()
            .filter(|(k, _)| keep(k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    };
    let source = Part {
        tag: ENGLISH,
        rtl: false,
        lines: some(english()),
    };
    let others = LANGUAGES.iter().map(|l| Part {
        tag: l.tag,
        rtl: l.rtl,
        // A table that cannot be read counts as empty, as in [`Words::of`]. The tests find it
        // before that.
        lines: some(&serde_json::from_str(l.table).unwrap_or_default()),
    });
    std::iter::once(source).chain(others).collect()
}

/// The texts of one language, with English for the lines it lacks, and the region's way of writing
/// numbers. A clone is cheap, because all clones share the same tables.
#[derive(Clone)]
pub struct Words(Arc<Inner>);

/// What the clones of a [`Words`] share.
struct Inner {
    /// The language's BCP 47 tag.
    tag: &'static str,
    /// Whether the language is written from right to left.
    rtl: bool,
    /// The language's own lines.
    own: HashMap<String, String>,
    /// The English lines, for those that are missing in `own`.
    source: &'static HashMap<String, String>,
    /// How numbers and times are written.
    region: Region,
}

/// Returns the place that holds the language SealedOff uses now, which is English until [`speak`]
/// is called.
fn now() -> &'static RwLock<Words> {
    static NOW: OnceLock<RwLock<Words>> = OnceLock::new();
    NOW.get_or_init(|| RwLock::new(Words::of(ENGLISH, None)))
}

/// Sets the language and the region for everything that is shown from now on.
pub fn speak(tag: &str, region: Region) {
    *now().write().unwrap_or_else(|e| e.into_inner()) = Words::of(tag, Some(region));
}

/// Returns `words` without the invisible marks that keep text of the two directions apart. A name
/// that is stored, or given to a file, must not contain them.
pub fn plain(words: &str) -> String {
    words.replace(['\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}'], "")
}

/// Returns the language that `SEALEDOFF_LANG` asks for instead of the Mac's. Only a build with the
/// feature `try-languages` reads it; any other returns `None`.
pub fn asked_to_try() -> Option<String> {
    #[cfg(feature = "try-languages")]
    return std::env::var("SEALEDOFF_LANG")
        .ok()
        .filter(|s| !s.is_empty());
    #[cfg(not(feature = "try-languages"))]
    None
}

impl Words {
    /// Returns the texts in the language that [`speak`] set last, or in English if it was not
    /// called yet.
    pub fn load() -> Self {
        now().read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Returns the texts of the language `tag`, or English if SealedOff does not have it. Without a
    /// `region`, numbers are written as is usual for the language.
    pub fn of(tag: &str, region: Option<Region>) -> Self {
        let region_of = |t: &str| region.clone().unwrap_or_else(|| Region::usual(t));
        #[cfg(any(test, feature = "try-languages"))]
        if let Some((tag, rtl, own)) = trying::table(tag, english()) {
            return Self(Arc::new(Inner {
                tag,
                rtl,
                own,
                source: english(),
                region: region_of(tag),
            }));
        }
        let Some(l) = LANGUAGES.iter().find(|l| l.tag == tag) else {
            return Self(Arc::new(Inner {
                tag: ENGLISH,
                rtl: false,
                own: HashMap::new(),
                source: english(),
                region: region_of(ENGLISH),
            }));
        };
        Self(Arc::new(Inner {
            tag: l.tag,
            rtl: l.rtl,
            // The gate and this crate's tests check every table. One that cannot be read leaves
            // only English.
            own: serde_json::from_str(l.table).unwrap_or_default(),
            source: english(),
            region: region_of(l.tag),
        }))
    }

    /// Returns the texts of a program that carries only some lines, which it got from [`parts`].
    /// `source` holds the English ones. A program that uses only this does not have the whole
    /// tables linked into it.
    pub fn from_lines(
        tag: &'static str,
        rtl: bool,
        own: HashMap<String, String>,
        source: &'static HashMap<String, String>,
        region: Region,
    ) -> Self {
        Self(Arc::new(Inner {
            tag,
            rtl,
            own,
            source,
            region,
        }))
    }

    /// Returns the language's BCP 47 tag.
    pub fn tag(&self) -> &'static str {
        self.0.tag
    }

    /// Returns whether the language is written from right to left.
    pub fn rtl(&self) -> bool {
        self.0.rtl
    }

    /// Returns how numbers and times are written.
    pub fn region(&self) -> &Region {
        &self.0.region
    }

    /// Returns whether there is a line for `key`, in the language or in English.
    pub fn has(&self, key: &str) -> bool {
        self.raw(key).is_some()
    }

    /// Returns the line for `key` as it is in the table, from the language or else from English.
    fn raw(&self, key: &str) -> Option<&str> {
        self.0
            .own
            .get(key)
            .or_else(|| self.0.source.get(key))
            .map(String::as_str)
    }

    /// Returns the text for `key`, with each `{name}` in it replaced by its value in `vars`. A key
    /// without a line is returned itself.
    pub fn t(&self, key: &str, vars: &[(&str, &str)]) -> String {
        self.fill(self.raw(key).unwrap_or(key), vars)
    }

    /// Returns the line `base` for the count `n`, in the form that the language's rules ask for.
    /// `{n}` becomes the number as the region writes it, unless `vars` has a value for it.
    pub fn plural(&self, base: &str, n: u64, vars: &[(&str, &str)]) -> String {
        let written = self.number(n);
        let mut all = vec![("n", written.as_str())];
        all.retain(|(k, _)| !vars.iter().any(|(v, _)| v == k));
        all.extend_from_slice(vars);
        // The line is taken whole from one language. If this one has neither the right form nor the
        // general one, English is used with the rules of English.
        let from = |table: &HashMap<String, String>, tag: &str| {
            [plurals::count(tag, n).ending(), "many"]
                .iter()
                .find_map(|e| table.get(&format!("{base}.{e}")).cloned())
        };
        let line = from(&self.0.own, self.0.tag).or_else(|| from(self.0.source, ENGLISH));
        self.fill(line.as_deref().unwrap_or(base), &all)
    }

    /// Returns several names as one phrase: "Money, Work and Personal".
    pub fn list(&self, names: &[&str]) -> String {
        self.joined("list.last", names)
    }

    /// Returns several names as a choice: "Money, Work or Personal".
    pub fn either(&self, names: &[&str]) -> String {
        self.joined("list.lastOr", names)
    }

    /// Joins `names`, the last two with the line `last` and the others with `list.middle`.
    fn joined(&self, last: &str, names: &[&str]) -> String {
        let Some((end, start)) = names.split_last() else {
            return String::new();
        };
        let Some((first, middle)) = start.split_first() else {
            return end.to_string();
        };
        let so_far = middle.iter().fold(first.to_string(), |a, b| {
            self.t("list.middle", &[("a", &a), ("b", b)])
        });
        self.t(last, &[("a", &so_far), ("b", end)])
    }

    /// Returns a whole number as the region writes it, such as 12.345 in Germany.
    pub fn number(&self, n: u64) -> String {
        self.0.region.number(n)
    }

    /// Returns a size as the Mac shows it, in units of 1000: "4.1 MB".
    pub fn size(&self, bytes: u64) -> String {
        /// The keys of the units, each a thousand times the one before.
        const UNITS: [&str; 6] = [
            "size.unit.B",
            "size.unit.KB",
            "size.unit.MB",
            "size.unit.GB",
            "size.unit.TB",
            "size.unit.PB",
        ];
        let mut v = bytes as f64;
        let mut unit = 0;
        // Below ten, one decimal is shown; above, none. The unit is chosen by the rounded number,
        // so that 999,999 bytes are "1 MB" and not "1,000 KB".
        let round = |v: f64| {
            if v < 9.95 {
                (v * 10.0).round() / 10.0
            } else {
                v.round()
            }
        };
        while unit + 1 < UNITS.len() && round(v) >= 1000.0 {
            v /= 1000.0;
            unit += 1;
        }
        self.t(UNITS[unit], &[("n", &self.0.region.decimal(round(v)))])
    }

    /// Returns `line`, a text that was already looked up, with each `{name}` in it replaced by its
    /// value in `vars`. A place without a value stays as it is.
    pub fn fill(&self, line: &str, vars: &[(&str, &str)]) -> String {
        let mut out = String::with_capacity(line.len() + 32);
        let mut rest = line;
        // The line is read once, from left to right. A value that itself contains `{to}` is
        // therefore shown as it is, and nothing is put into it.
        while let Some(at) = rest.find('{') {
            let Some(end) = rest[at..].find('}') else {
                break;
            };
            let name = &rest[at + 1..at + end];
            out.push_str(&rest[..at]);
            match vars.iter().find(|(k, _)| *k == name) {
                Some((_, v)) if self.apart(v) => {
                    out.push('\u{2068}');
                    out.push_str(v);
                    out.push('\u{2069}');
                }
                Some((_, v)) => out.push_str(v),
                None => out.push_str(&rest[at..=at + end]),
            }
            rest = &rest[at + end + 1..];
        }
        out.push_str(rest);
        out
    }

    /// Returns whether `value` must be kept apart from the sentence around it, because it runs in
    /// the other direction, or may do so.
    fn apart(&self, value: &str) -> bool {
        if self.0.rtl {
            value.chars().any(|c| c.is_alphabetic())
        } else {
            value.chars().any(runs_right_to_left)
        }
    }

    /// Returns the arguments that make macOS use SealedOff's language and direction in one of its
    /// helper programs, whatever the Mac's own settings are. They go after the program's other
    /// arguments.
    pub fn mac_arguments(&self) -> Vec<String> {
        let mut a = vec!["-AppleLanguages".into(), format!("(\"{}\")", self.0.tag)];
        if self.0.rtl {
            for k in ["-AppleTextDirection", "-NSForceRightToLeftWritingDirection"] {
                a.extend([k.into(), "YES".into()]);
            }
        }
        a
    }

    /// Returns what the app's screen gets as `window.SOLang` before its first script runs: the
    /// language, its direction, its region, its table and the English one, as JSON. The app adds the
    /// lines that only its page has.
    pub fn for_the_screen(&self) -> String {
        /// The JSON object, whose field names the Mac app reads.
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Screen<'a> {
            tag: &'a str,
            dir: &'a str,
            locale: String,
            table: &'a HashMap<String, String>,
            source: &'a HashMap<String, String>,
        }
        serde_json::to_string(&Screen {
            tag: self.0.tag,
            dir: if self.0.rtl { "rtl" } else { "ltr" },
            locale: self.0.region.for_intl(),
            table: &self.0.own,
            source: self.0.source,
        })
        .unwrap_or_else(|_| "null".into())
    }
}

/// Returns whether `c` belongs to a script that is written from right to left, such as Hebrew or
/// Arabic.
pub fn runs_right_to_left(c: char) -> bool {
    matches!(c as u32,
        0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF)
}

#[cfg(test)]
mod tests;
