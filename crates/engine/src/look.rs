// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The look of a Space: its name, its colour and its symbol.
//!
//! The look tells the user at a glance which Space a window belongs to, so it must be easy to tell
//! apart. A Space has one of eight named colours, each with a shade for a light and for a dark
//! background, and one of eighteen symbols. Sixteen symbols can be chosen; SealedOff keeps two for
//! the Vault and for Mac Spaces. Records hold only the names, so that every screen takes its shade
//! from the table here.
//!
//! Where it fits:
//! - `create.rs` picks a colour and changes a look, and `templates/manage.rs` cleans templates'
//!   names with [`clean_name`].
//! - The app, the window frames (`crates/desktop-macos/src/frame.rs`) and the developer's command
//!   line take their colours from here.
//! - Whether two names could be mistaken for each other is a stricter question;
//!   `assistants/names.rs` answers it.

use serde::{Deserialize, Deserializer, Serialize};
use unicode_normalization::UnicodeNormalization;

/// A Space's colour. Red is kept for Incognito and is not suggested for any other kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Color {
    Blue,
    Teal,
    Magenta,
    Amber,
    Green,
    Violet,
    Graphite,
    Red,
}

impl Color {
    /// Every colour, in the order in which a new Space gets one when its kind's is taken.
    pub const ALL: [Color; 8] = [
        Color::Blue,
        Color::Teal,
        Color::Magenta,
        Color::Amber,
        Color::Green,
        Color::Violet,
        Color::Graphite,
        Color::Red,
    ];

    /// Returns the name that the colour has in records and in the app. The names must not change,
    /// because old records hold them.
    pub fn key(self) -> &'static str {
        match self {
            Color::Blue => "blue",
            Color::Teal => "teal",
            Color::Magenta => "magenta",
            Color::Amber => "amber",
            Color::Green => "green",
            Color::Violet => "violet",
            Color::Graphite => "graphite",
            Color::Red => "red",
        }
    }

    /// Returns the colour that [`Self::key`] names `s`, if there is one.
    pub fn parse(s: &str) -> Option<Color> {
        Color::ALL.into_iter().find(|c| c.key() == s)
    }

    /// Returns the shade for a light background. White text can be read on it.
    pub fn light(self) -> [u8; 3] {
        match self {
            Color::Blue => [0x25, 0x63, 0xEB],
            Color::Teal => [0x0F, 0x76, 0x6E],
            Color::Magenta => [0xA2, 0x1C, 0xAF],
            Color::Amber => [0xB4, 0x53, 0x09],
            Color::Green => [0x15, 0x80, 0x3D],
            Color::Violet => [0x6D, 0x28, 0xD9],
            Color::Graphite => [0x4B, 0x55, 0x63],
            Color::Red => [0xC8, 0x1E, 0x1E],
        }
    }

    /// Returns the shade for a dark background. Nearly black text can be read on it.
    pub fn dark(self) -> [u8; 3] {
        match self {
            Color::Blue => [0x60, 0xA5, 0xFA],
            Color::Teal => [0x2D, 0xD4, 0xBF],
            Color::Magenta => [0xE8, 0x79, 0xF9],
            Color::Amber => [0xFB, 0xBF, 0x24],
            Color::Green => [0x4A, 0xDE, 0x80],
            Color::Violet => [0xA7, 0x8B, 0xFA],
            Color::Graphite => [0xA1, 0xA1, 0xAA],
            Color::Red => [0xF8, 0x71, 0x71],
        }
    }

    /// Returns the colour whose dark shade is nearest to `#RRGGBB`, or Graphite for a grey. Records
    /// of earlier versions hold such values.
    pub fn nearest(hex: &str) -> Option<Color> {
        let v = u32::from_str_radix(hex.strip_prefix('#')?, 16).ok()?;
        if hex.len() != 7 {
            return None;
        }
        let rgb = [(v >> 16) as u8, (v >> 8) as u8, v as u8];
        // A grey becomes Graphite, whatever colour it is nearest to.
        let (lo, hi) = (rgb.iter().min().unwrap(), rgb.iter().max().unwrap());
        if hi - lo < 32 {
            return Some(Color::Graphite);
        }
        let d = |c: Color| {
            c.dark()
                .iter()
                .zip(rgb)
                .map(|(a, b)| (*a as i32 - b as i32).pow(2))
                .sum::<i32>()
        };
        Color::ALL.into_iter().min_by_key(|c| d(*c))
    }

    /// Reads a colour from a record: a name, or a hex value from an earlier version.
    pub fn deserialize_any<'de, D: Deserializer<'de>>(d: D) -> Result<Color, D::Error> {
        let s = String::deserialize(d)?;
        Color::parse(&s)
            .or_else(|| Color::nearest(&s))
            .ok_or_else(|| serde::de::Error::custom(format!("unknown colour {s:?}")))
    }
}

/// A Space's symbol, named after what it shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Symbol {
    Briefcase,
    House,
    Bank,
    Code,
    Flask,
    Spark,
    Heart,
    School,
    Cart,
    People,
    Travel,
    Globe,
    Games,
    Leaf,
    Book,
    Camera,
    /// Kept for the Vault. The user cannot choose it.
    Key,
    /// Kept for Mac Spaces. The user cannot choose it.
    Laptop,
}

impl Symbol {
    /// Every symbol.
    pub const ALL: [Symbol; 18] = [
        Symbol::Briefcase,
        Symbol::House,
        Symbol::Bank,
        Symbol::Code,
        Symbol::Flask,
        Symbol::Spark,
        Symbol::Heart,
        Symbol::School,
        Symbol::Cart,
        Symbol::People,
        Symbol::Travel,
        Symbol::Globe,
        Symbol::Games,
        Symbol::Leaf,
        Symbol::Book,
        Symbol::Camera,
        Symbol::Key,
        Symbol::Laptop,
    ];

    /// Returns the name that the symbol has in records and in the app. It must not change either.
    pub fn key(self) -> &'static str {
        match self {
            Symbol::Briefcase => "briefcase",
            Symbol::House => "house",
            Symbol::Bank => "bank",
            Symbol::Code => "code",
            Symbol::Flask => "flask",
            Symbol::Spark => "spark",
            Symbol::Heart => "heart",
            Symbol::School => "school",
            Symbol::Cart => "cart",
            Symbol::People => "people",
            Symbol::Travel => "travel",
            Symbol::Globe => "globe",
            Symbol::Games => "games",
            Symbol::Leaf => "leaf",
            Symbol::Book => "book",
            Symbol::Camera => "camera",
            Symbol::Key => "key",
            Symbol::Laptop => "laptop",
        }
    }

    /// Returns the symbol that [`Self::key`] names `s`, if there is one.
    pub fn parse(s: &str) -> Option<Symbol> {
        Symbol::ALL.into_iter().find(|c| c.key() == s)
    }
}

/// The longest name a Space may have, in characters.
pub const MAX_NAME: usize = 40;

/// Returns a name for a Space or a template as it may be shown: trimmed, and without invisible
/// characters. Returns `None` if nothing is left, if it is longer than 40 characters as the user
/// counts them, or if it has control characters.
pub fn clean_name(name: &str) -> Option<String> {
    let n = sealedoff_protocol::without_hidden(name.trim());
    let n = n.trim();
    // What the user sees as one character can be a letter with many marks, so the number of code
    // points is limited as well.
    let fits = sealedoff_protocol::seen(n) <= MAX_NAME && n.chars().count() <= MAX_NAME * 5;
    (!n.is_empty() && fits && !n.chars().any(char::is_control)).then(|| n.to_string())
}

/// Returns whether the user would read two names as the same, apart from capitals, spelling and
/// width of the letters.
pub fn same_name(a: &str, b: &str) -> bool {
    let key = |s: &str| {
        s.nfkc()
            .flat_map(char::to_lowercase)
            .filter(|c| !matches!(c, '\u{200C}' | '\u{200D}' | '\u{FE00}'..='\u{FE0F}'))
            .map(|c| if c == 'ς' { 'σ' } else { c })
            .nfkc()
            .collect::<String>()
    };
    key(a) == key(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip() {
        for c in Color::ALL {
            assert_eq!(Color::parse(c.key()), Some(c));
        }
        for s in Symbol::ALL {
            assert_eq!(Symbol::parse(s.key()), Some(s));
        }
        // A Space file may ask for exactly the symbols that the user can choose.
        let kept = |s: &Symbol| matches!(s, Symbol::Key | Symbol::Laptop);
        let offered: Vec<_> = Symbol::ALL.into_iter().filter(|s| !kept(s)).collect();
        let named: Vec<_> = offered.iter().map(|s| s.key()).collect();
        assert_eq!(named, sealedoff_spacefile::card::SYMBOLS);
        assert_eq!(Color::parse("pink"), None);
        assert_eq!(Symbol::parse("skull"), None);
    }

    #[test]
    fn colours_of_earlier_versions_map_to_their_names() {
        // The values that the kinds had in earlier versions.
        let old = [
            ("#A78BFA", Color::Violet),
            ("#60A5FA", Color::Blue),
            ("#2DD4BF", Color::Teal),
            ("#FBBF24", Color::Amber),
            ("#F87171", Color::Red),
            ("#ECEEF1", Color::Graphite),
        ];
        for (hex, c) in old {
            assert_eq!(Color::nearest(hex), Some(c), "{hex}");
        }
        assert_eq!(Color::nearest("blue"), None);
        assert_eq!(Color::nearest("#12345"), None);
    }

    /// Returns the relative luminance of an sRGB colour, as WCAG defines it.
    fn luminance(c: [u8; 3]) -> f64 {
        let ch = |v: u8| {
            let v = v as f64 / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(c[0]) + 0.7152 * ch(c[1]) + 0.0722 * ch(c[2])
    }

    fn contrast(a: [u8; 3], b: [u8; 3]) -> f64 {
        let (x, y) = (luminance(a), luminance(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn every_shade_reads_on_its_background_and_carries_its_text() {
        // LK-9 asks for a contrast of 3:1 for a Space's colour against the page, and of 4.5:1 for
        // the text drawn on it.
        let (white, light_bg) = ([255, 255, 255], [0xF5, 0xF5, 0xF7]);
        let (dark_bg, ink) = ([0x1F, 0x20, 0x23], [0x11, 0x12, 0x14]);
        for c in Color::ALL {
            assert!(contrast(c.light(), light_bg) >= 3.0, "{c:?} on light");
            assert!(contrast(c.light(), white) >= 4.5, "white text on {c:?}");
            assert!(contrast(c.dark(), dark_bg) >= 3.0, "{c:?} on dark");
            assert!(contrast(c.dark(), ink) >= 4.5, "dark text on {c:?}");
        }
    }

    #[test]
    fn names_are_one_line_and_short() {
        assert_eq!(clean_name("  Acme  ").as_deref(), Some("Acme"));
        assert_eq!(clean_name(""), None);
        assert_eq!(clean_name("a\nb"), None);
        assert_eq!(clean_name(&"x".repeat(41)), None);
        assert!(clean_name(&"é".repeat(40)).is_some());
        // Forty characters as the user sees them, in any script.
        for one in ["e\u{301}", "नि", "ก็", "👨‍👩‍👧", "한"] {
            assert!(clean_name(&one.repeat(40)).is_some(), "{one}");
            assert_eq!(clean_name(&one.repeat(41)), None, "{one}");
        }
        assert_eq!(clean_name(&format!("a{}", "\u{301}".repeat(300))), None);
        assert_eq!(
            clean_name("\u{200F}עבודה\u{200E}").as_deref(),
            Some("עבודה")
        );
        assert_eq!(clean_name("\u{200B} \u{202E}"), None);
    }

    #[test]
    fn two_names_a_person_reads_as_one_are_one() {
        for (a, b) in [
            ("Büro", "BU\u{308}RO"),
            ("ガイド", "ｶﾞｲﾄﾞ"),
            ("Ｗｏｒｋ", "work"),
            ("ΦΊΛΟΣ", "φίλος"),
            ("한글", "\u{1112}\u{1161}\u{11AB}\u{1100}\u{1173}\u{11AF}"),
        ] {
            assert!(same_name(a, b), "{a} {b}");
        }
        for (a, b) in [
            ("仕事", "家"),
            ("عمل", "بيت"),
            ("Buro", "Büro"),
            ("かき", "かぎ"),
        ] {
            assert!(!same_name(a, b), "{a} {b}");
        }
    }
}
