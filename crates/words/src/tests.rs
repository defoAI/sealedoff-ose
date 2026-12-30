// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests which language is chosen, how texts and numbers are written, and that every table and the
//! English source can be read.
//!
//! Where it fits:
//! - `lib.rs` includes this file for its tests. The counted forms are compared with
//!   `tests/plurals.json`.
//! - `scripts/bundle-words.mjs` and `scripts/release-languages.mjs` deal with the same tables
//!   outside Rust.

use super::*;

/// Returns the language chosen for a Mac with this list of languages, if every language may be
/// offered.
fn asks(list: &[&str]) -> &'static str {
    choose_from(&owned(list), |_| true)
}

/// Returns the list as owned strings.
fn owned(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

/// A language that is still a draft is never chosen; the next one on the user's list is.
#[test]
fn a_language_is_spoken_once_its_reviewers_have_read_it() {
    let may = |t: &str| t == "fr" || t == "en-US";
    assert_eq!(choose_from(&owned(&["de-DE", "fr-FR"]), may), "fr");
    assert_eq!(choose_from(&owned(&["de-DE", "en-US"]), may), "en-US");
    assert_eq!(choose_from(&owned(&["de-DE"]), may), ENGLISH);
    assert!(offered(ENGLISH) && offered("en-US") && !offered("tlh"));
    let got = choose(&owned(&["de-DE"]));
    assert_eq!(got, if offered("de") { "de" } else { ENGLISH });
}

#[test]
fn the_macs_first_language_that_sealedoff_has_is_used() {
    assert_eq!(asks(&["de-DE"]), "de");
    assert_eq!(asks(&["de-AT", "en-GB"]), "de");
    assert_eq!(asks(&["th-TH", "fr-CA", "en-US"]), "fr");
    assert_eq!(asks(&["th-TH"]), ENGLISH);
    assert_eq!(asks(&[]), ENGLISH);
    assert_eq!(asks(&["en-US"]), "en-US");
    assert_eq!(asks(&["en"]), "en-US");
    assert_eq!(asks(&["en-AU"]), ENGLISH);
    assert_eq!(asks(&["pt-PT"]), "pt-BR");
    assert_eq!(asks(&["es-419"]), "es");
    // For Chinese, the script decides.
    assert_eq!(asks(&["zh-Hans-CN"]), "zh-Hans");
    assert_eq!(asks(&["zh-Hant-TW"]), "zh-Hant");
    assert_eq!(asks(&["zh-HK"]), "zh-Hant");
    assert_eq!(asks(&["zh_CN"]), "zh-Hans");
    assert_eq!(asks(&["zh-Hans-HK"]), "zh-Hans");
    assert_eq!(asks(&["yue-Hant-HK"]), "zh-Hant");
    // The made-up languages are never chosen for a Mac.
    assert_eq!(asks(&["qps"]), ENGLISH);
}

#[test]
fn every_table_reads_and_a_missing_line_is_english() {
    for l in LANGUAGES {
        let own: HashMap<String, String> =
            serde_json::from_str(l.table).unwrap_or_else(|e| panic!("{}: {e}", l.tag));
        for key in own.keys() {
            let base = key.rsplit_once('.').map(|(b, _)| format!("{b}.many"));
            assert!(
                english().contains_key(key) || base.is_some_and(|b| english().contains_key(&b)),
                "{}: {key} is not a line of the app",
                l.tag
            );
        }
    }
    let us = Words::of("en-US", None);
    assert_eq!(us.t("menu.file", &[]), "File");
    assert_eq!(us.t("no.such.key", &[]), "no.such.key");
}

/// The expected forms come from JavaScript's `Intl`, which is what a browser uses.
#[test]
fn counts_follow_each_languages_rules_as_the_browser_has_them() {
    let known: HashMap<String, HashMap<String, String>> =
        serde_json::from_str(include_str!("../tests/plurals.json")).unwrap();
    assert!(known.len() > 20);
    for (tag, answers) in known {
        for (n, want) in answers {
            let got = plurals::count(&tag, n.parse().unwrap()).ending();
            assert_eq!(got, want, "{tag} {n}");
        }
    }
}

#[test]
fn a_counted_line() {
    let en = Words::of(ENGLISH, None);
    assert_eq!(en.plural("template.apps", 1, &[]), "1 app");
    assert_eq!(en.plural("template.apps", 0, &[]), "0 apps");
    assert_eq!(en.plural("template.apps", 1234, &[]), "1,234 apps");
    let made = Words::of("qps", None);
    assert!(made.plural("template.apps", 3, &[]).starts_with("[3 "));
}

#[test]
fn names_are_joined_as_the_language_joins_them() {
    let en = Words::of(ENGLISH, None);
    assert_eq!(en.list(&[]), "");
    assert_eq!(en.list(&["Work"]), "Work");
    assert_eq!(en.list(&["Money", "Work"]), "Money and Work");
    assert_eq!(en.list(&["Money", "Work", "Me"]), "Money, Work and Me");
    assert_eq!(en.either(&["Money", "Work", "Me"]), "Money, Work or Me");
}

/// A value that runs in the other direction is enclosed in Unicode isolates.
#[test]
fn a_name_that_runs_the_other_way_is_kept_apart() {
    let en = Words::of(ENGLISH, None);
    let line = |w: &Words, from, to| w.t("paste.title", &[("from", from), ("to", to)]);
    assert_eq!(
        line(&en, "Work", "عمل"),
        "Paste from Work into \u{2068}عمل\u{2069}?"
    );
    let made = Words::of("qpr", None);
    assert!(made.rtl());
    assert!(line(&made, "Work", "עבודה").contains("\u{2068}Work\u{2069}"));
    // A value is put in as it is, even if it looks like a place for another.
    assert_eq!(line(&en, "{to}", "B"), "Paste from {to} into B?");
}

#[test]
fn numbers_and_sizes_are_the_regions() {
    let en = Words::of(ENGLISH, None);
    assert_eq!(en.number(1_234_567), "1,234,567");
    assert_eq!(en.size(4_100_000), "4.1 MB");
    assert_eq!(en.size(999_999), "1 MB");
    assert_eq!(en.size(250_000_000_000), "250 GB");
    let german = Words::of(ENGLISH, Some(Region::usual("de")));
    assert_eq!(german.number(1_234_567), "1.234.567");
    assert_eq!(german.size(4_100_000), "4,1 MB");
    assert_eq!(Region::usual("es").number(1234), "1234");
    assert_eq!(Region::usual("es").number(12345), "12.345");
    assert_eq!(Region::usual("zh-Hans").country(), Some("CN"));
    assert_eq!(Region::usual("de").for_intl(), "de-DE-u-hc-h23-nu-latn");
}

/// A name that is stored has no invisible marks, although the text it comes from has them.
#[test]
fn a_name_that_is_kept_has_nothing_unseen_in_it() {
    let made = Words::of("qpr", None);
    let from = made.t("files.fromSpace", &[("name", "Work")]);
    assert!(from.contains("\u{2068}Work\u{2069}"));
    assert!(!plain(&from).contains(['\u{2068}', '\u{2069}']) && plain(&from).contains("Work"));
}

/// SealedOff's other programs on the Mac are started with its language and its direction.
#[test]
fn the_other_programs_speak_the_same_language() {
    let of = |tag| Words::of(tag, None).mac_arguments();
    assert_eq!(of("zh-Hans"), ["-AppleLanguages", "(\"zh-Hans\")"]);
    assert_eq!(
        of("ar")[2..],
        [
            "-AppleTextDirection",
            "YES",
            "-NSForceRightToLeftWritingDirection",
            "YES"
        ]
    );
}

#[test]
fn what_the_screen_is_handed() {
    let s = Words::of("qpr", None).for_the_screen();
    let v: serde_json::Value = serde_json::from_str(&s).unwrap();
    assert_eq!(v["dir"], "rtl");
    assert_eq!(v["tag"], "qpr");
    assert!(v["table"]["menu.file"].is_string());
    // English comes along, for a line that the language lacks.
    assert_eq!(v["source"]["menu.file"], "File");
}

/// A program with only some of the lines still falls back to English for one that its language
/// lacks.
#[test]
fn a_program_can_carry_only_its_own_lines() {
    let parts = parts(|k| k.starts_with("size.unit."));
    assert_eq!(parts.len(), LANGUAGES.len() + 1);
    assert_eq!(parts[0].tag, ENGLISH);
    assert_eq!(parts[0].lines.len(), 6);
    assert!(parts.iter().any(|p| p.tag == "ar" && p.rtl));
    let source = Box::leak(Box::new(parts[0].lines.clone().into_iter().collect()));
    let own = HashMap::from([("size.unit.MB".to_string(), "{n} Mo".to_string())]);
    let w = Words::from_lines("fr", false, own, source, Region::usual("fr"));
    assert_eq!(w.size(4_100_000), "4,1 Mo");
    assert_eq!(w.size(4_100), "4,1 KB", "a line it lacks is English");
    assert_eq!(w.t("menu.file", &[]), "menu.file");
}

/// `words/en.js` is read line by line. A line that the reader missed, or read with its escape left
/// in, would be wrong in what the Mac draws and still right on the app's screen.
#[test]
fn every_line_of_the_source_is_read_as_it_is_meant() {
    let mut keys = 0;
    for line in SOURCE.lines().map(str::trim) {
        let Some((key, rest)) = line.strip_prefix('\'').and_then(|l| l.split_once("':")) else {
            continue;
        };
        keys += 1;
        assert!(english().contains_key(key), "not read: {line}");
        let escapes = rest.split('\\').skip(1);
        for e in escapes {
            assert!(e.starts_with(['\'', 'n']), "an escape in {key}: \\{e}");
        }
    }
    assert_eq!(keys, english().len());
    assert!(keys > 1000, "{keys}");
}

/// The tag on a Space's window, and the question before a paste, name the Spaces that they are
/// about.
#[test]
fn a_window_and_a_paste_name_whose_they_are() {
    let w = Words::of(ENGLISH, None);
    let social = w.t("tag.persona", &[("name", "Night Owl")]);
    assert_eq!(social, "Night Owl · Social");
    let through_tor = w.t("tag.net.tor", &[("tag", &social)]);
    assert_eq!(through_tor, "Night Owl · Social · through Tor");
    let ends = [("from", "Work"), ("to", "Personal")];
    assert_eq!(w.t("paste.title", &ends), "Paste from Work into Personal?");
    let asked = w.t("paste.personas.title", &ends);
    assert_eq!(asked, "Paste from Work into Personal?");
    let why = w.t("paste.personas.why", &[]);
    assert!(why.starts_with("The same words"), "{why}");
}
