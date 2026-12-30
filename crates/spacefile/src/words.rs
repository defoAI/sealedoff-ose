// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! The rules for the texts and the website names that a Space file may show to a user.
//!
//! A text could pretend to be SealedOff's own, hide something, or contain a link. A card with such
//! a text is refused as a whole. Nothing is taken out of a text and the rest shown, because the
//! bytes of a card are what its maker signed.
//!
//! How it works:
//! - [`plain`] is the rule for every text, and [`name`] the stricter one for names.
//! - [`website`] is the rule for the name of a website. It uses the Public Suffix List in
//!   `endings.txt`.
//!
//! Where it fits:
//! - `card.rs` checks each text and each website with these. The engine uses [`name`] for the names
//!   that an assistant gives to Spaces.

use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;

/// Counts the characters that a person sees in `s`. A letter with its accent counts as one, and so
/// does an emoji made of several parts.
pub fn seen(s: &str) -> usize {
    s.graphemes(true).count()
}

/// Returns whether `c` is invisible, or changes how the text after it is read.
pub fn sneaky(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{115F}' | '\u{1160}' | '\u{17B4}' | '\u{17B5}'
        | '\u{180B}'..='\u{180F}'
        | '\u{200B}' | '\u{200E}' | '\u{200F}'
        | '\u{2028}'..='\u{202F}'
        | '\u{205F}'..='\u{206F}'
        | '\u{3164}' | '\u{FEFF}' | '\u{FFA0}'
        | '\u{FFF0}'..='\u{FFFF}'
        | '\u{1D173}'..='\u{1D17A}'
        | '\u{E0000}'..='\u{E007F}'
        | '\u{E000}'..='\u{F8FF}'
        | '\u{F0000}'..='\u{10FFFF}')
        || (c as u32) & 0xFFFE == 0xFFFE
}

/// Returns whether `c` is a joiner or a variation selector that has no effect after `before`. Text
/// could be hidden in a row of them.
fn idle(c: char, before: Option<char>) -> bool {
    let b = before.unwrap_or('\0');
    match c {
        // Emoji and the Arabic and Indic scripts need the joiners. Latin, Greek and Cyrillic never
        // do.
        '\u{200C}' | '\u{200D}' => b < '\u{590}' || matches!(b, '\u{200C}' | '\u{200D}'),
        '\u{FE00}'..='\u{FE0F}' => {
            !(matches!(b, '0'..='9' | '#' | '*' | '©' | '®') || b >= '\u{1000}')
                || matches!(b, '\u{FE00}'..='\u{FE0F}')
        }
        '\u{E0100}'..='\u{E01EF}' => {
            !matches!(b, '\u{3400}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{3FFFF}')
        }
        _ => false,
    }
}

/// Returns the Latin letter that a small Cyrillic, Greek or other letter looks like in most
/// typefaces, or `c` itself.
fn looks_like(c: char) -> char {
    match c {
        'а' | 'α' | 'ɑ' => 'a',
        'в' | 'β' => 'b',
        'с' | 'ϲ' => 'c',
        'ԁ' => 'd',
        'е' | 'ε' => 'e',
        'ғ' => 'f',
        'ɡ' => 'g',
        'һ' | 'н' => 'h',
        'і' | 'ι' | 'ı' => 'i',
        'ј' => 'j',
        'к' | 'κ' => 'k',
        'ӏ' => 'l',
        'м' | 'μ' => 'm',
        'п' => 'n',
        'о' | 'ο' => 'o',
        'р' | 'ρ' => 'p',
        'ԛ' => 'q',
        'г' => 'r',
        'ѕ' => 's',
        'т' | 'τ' => 't',
        'υ' | 'ц' => 'u',
        'ν' | 'ѵ' => 'v',
        'ԝ' | 'ω' => 'w',
        'х' | 'χ' => 'x',
        'у' => 'y',
        c => c,
    }
}

/// Reduces `s` to what a person would compare: one spelling, one width, small letters, no spaces or
/// hyphens, and Latin letters in place of others that look like them.
fn folded(s: &str) -> String {
    s.nfkc()
        .flat_map(char::to_lowercase)
        .map(looks_like)
        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '_' | '.' | '\u{2010}'..='\u{2015}'))
        .collect()
}

/// How many code points a character may have on average. This leaves room for a family emoji among
/// plain letters.
const MOST_PARTS: usize = 5;

/// Names that no Space and no app in it may have, because they are SealedOff's own.
const OURS: &[&str] = &[
    "vault",
    "incognito",
    "mac",
    "yourmac",
    "thismac",
    "yourspaces",
    "settings",
    "advanced",
    "touchid",
    "masterpassword",
    "recoverykey",
];

/// Returns whether `s` is plain text that a card may hold.
///
/// It must be one line in its normal spelling (NFC), with at least one character and at most `most`
/// as a person counts them. It may hold nothing invisible, nothing that changes the direction of
/// the text, no link, and not the name SealedOff.
pub fn plain(s: &str, most: usize) -> bool {
    if s.is_empty() || s.trim() != s {
        return false;
    }
    // A single letter can have any number of accents, so the number of code points is limited too.
    if seen(s) > most || s.chars().count() > most * MOST_PARTS {
        return false;
    }
    if s.nfc().ne(s.chars()) {
        return false;
    }
    let mut before = None;
    for c in s.chars() {
        if c.is_control() || sneaky(c) || idle(c, before) {
            return false;
        }
        // Only the ordinary space is allowed, and not a wide, thin or non-breaking one.
        if c.is_whitespace() && c != ' ' {
            return false;
        }
        before = Some(c);
    }
    if s.contains("  ") {
        return false;
    }
    let low = s.to_lowercase();
    if low.contains("://") || low.contains("www.") {
        return false;
    }
    !folded(s).contains("sealedoff")
}

/// Returns whether `s` may be the name of a Space or of an app in it: it must be [`plain`] and not
/// one of SealedOff's own names.
pub fn name(s: &str, most: usize) -> bool {
    plain(s, most) && !OURS.contains(&folded(s).as_str())
}

/// The endings under which anyone can register a name (the Public Suffix List, in plain ASCII). A
/// website's name must be more than one of them.
static ENDINGS: &str = include_str!("endings.txt");

/// Returns the list of endings as a set, which is made at the first call.
fn rules() -> &'static std::collections::HashSet<&'static str> {
    static RULES: std::sync::OnceLock<std::collections::HashSet<&'static str>> =
        std::sync::OnceLock::new();
    RULES.get_or_init(|| {
        ENDINGS
            .lines()
            .filter(|l| !l.is_empty() && !l.starts_with("//"))
            .collect()
    })
}

/// Returns how many of the last labels form an ending under which anyone can register (2 for
/// `co.uk`). It is 1 if the list has no entry, as the list itself prescribes.
fn ending_labels(labels: &[&str]) -> usize {
    let rules = rules();
    let mut longest = 1;
    for from in 0..labels.len() {
        let tail = labels[from..].join(".");
        let n = labels.len() - from;
        // An exception to a wildcard names a whole site, so its ending is one label shorter.
        if rules.contains(format!("!{tail}").as_str()) {
            return n - 1;
        }
        if rules.contains(tail.as_str()) {
            longest = longest.max(n);
        }
        if from + 1 < labels.len() {
            let wild = format!("*.{}", labels[from + 1..].join("."));
            if rules.contains(wild.as_str()) {
                longest = longest.max(n);
            }
        }
    }
    longest
}

/// Returns whether `n` is nothing but an ending. Allowing it would allow every site under it.
pub fn is_ending(n: &str) -> bool {
    let labels: Vec<&str> = n.split('.').collect();
    labels.len() <= ending_labels(&labels)
}

/// The longest name of a website that a card holds.
pub const MAX_WEBSITE: usize = 253;

/// Returns whether `n` is a website's name that a card or an answer may give.
///
/// It has lower-case ASCII letters, digits, hyphens and dots, and at least two labels. No label
/// begins or ends with a hyphen or begins with `xn--`. It is not an address made of numbers, and it
/// is more than an ending (`co.uk` is refused, `acme.co.uk` is a website). There is no port and no
/// path.
pub fn website(n: &str) -> bool {
    if n.is_empty() || n.len() > MAX_WEBSITE {
        return false;
    }
    let labels: Vec<&str> = n.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let label_ok = |l: &&str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && !l.starts_with("xn--")
            && l.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    if !labels.iter().all(label_ok) {
        return false;
    }
    // This excludes 10.0.0.1 and every other name whose last label could be read as a number.
    if labels
        .last()
        .is_some_and(|l| l.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    labels.len() > ending_labels(&labels)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_is_one_line_of_what_is_seen() {
        for ok in [
            "Acme Terminal",
            "Trade from a Space of its own.",
            "Büro",
            "عمل",
            "仕事",
            "Handeln in einem eigenen Space.",
            "Family 👨‍👩‍👧",
            "Heart ❤️",
        ] {
            assert!(plain(ok, 80), "{ok}");
        }
        for bad in [
            "",
            " Acme",
            "Acme ",
            "a\nb",
            "a\tb",
            "a  b",
            "a\u{200B}b",
            "a\u{202E}b",
            "a\u{2066}b",
            "a\u{00A0}b",
            "a\u{FEFF}",
            "a\u{200D}b",
            "a\u{FE0F}",
            "x\u{E0041}",
            "see https://acme.example",
            "www.acme.example",
            "SealedOff update",
            "Sealed-Off",
            "ＳｅａｌｅｄＯｆｆ",
            "sealed off",
            // Not in normal form: an e followed by a combining accent.
            "Cafe\u{301}",
        ] {
            assert!(!plain(bad, 80), "{bad:?}");
        }
        assert!(plain(&"é".repeat(40), 40));
        assert!(!plain(&"é".repeat(41), 40));
        // A letter with three hundred accents is one character, but far too much text.
        assert!(!plain(
            &format!("a{}", "\u{301}".repeat(300))
                .nfc()
                .collect::<String>(),
            40
        ));
    }

    #[test]
    fn a_name_is_never_one_of_sealedoffs_own() {
        assert!(name("Acme", 40));
        assert!(name("Vault of Acme", 40));
        // Ordinary words in those scripts are allowed.
        for theirs in ["Тестовый стенд", "Αρχείο", "μTorrent"] {
            assert!(name(theirs, 40), "{theirs}");
        }
        assert!(!plain("S\u{435}aledOff", 40));
        for ours in [
            "Vault",
            "VAULT",
            "Incognito",
            "Your Mac",
            "Mac",
            "Touch ID",
            "Ｖａｕｌｔ",
            // A Cyrillic а in the first, and Greek capitals with a Cyrillic С in the second.
            "V\u{430}ult",
            "\u{39c}\u{391}\u{421}",
        ] {
            assert!(!name(ours, 40), "{ours}");
        }
    }

    #[test]
    fn a_website_is_a_site_not_an_ending() {
        for ok in [
            "acme.example",
            "api.acme.example",
            "acme.co.uk",
            "acme.com",
            "owner.github.io",
            "a-b.acme.com",
            "www.ck",
            "x.y.ck",
        ] {
            assert!(website(ok), "{ok}");
        }
        for bad in [
            "",
            "com",
            "co.uk",
            "github.io",
            "localhost",
            "acme",
            "Acme.example",
            "acme.example.",
            ".acme.example",
            "acme..example",
            "acme.example:8443",
            "acme.example/path",
            "xn--acm-dma.example",
            "www.xn--80ak6aa92e.com",
            "аcme.example",
            "-acme.example",
            "acme-.example",
            "10.0.0.1",
            "192.168.1.10",
            "acme.123",
            "a b.example",
            "*.acme.example",
            "y.ck",
        ] {
            assert!(!website(bad), "{bad:?}");
        }
        assert!(!website(&format!("{}.example", "a".repeat(64))));
        assert!(website(&format!("{}.example", "a".repeat(63))));
    }
}
