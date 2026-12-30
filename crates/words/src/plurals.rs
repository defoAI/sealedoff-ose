// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Decides which form of a counted line a whole number takes in each language.
//!
//! English has two forms, "1 window" and "2 windows", other languages up to six. The rules are
//! those for cardinal numbers of the Unicode CLDR. They also cover some languages that SealedOff
//! has no texts for yet.
//!
//! Where it fits:
//! - `Words::plural` in `lib.rs` asks [`count`] for the form and looks up the line with its ending.
//! - A test compares the rules with `tests/plurals.json`, which `scripts/plurals-expected.mjs`
//!   writes from another implementation, JavaScript's `Intl`.

/// A form of a counted line, by its name in the CLDR.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Count {
    Zero,
    One,
    Two,
    Few,
    /// The form that the CLDR calls "many". The tables call it `.lots`, because their `.many` is
    /// the general form.
    Lots,
    /// The general form, which every language has.
    Other,
}

impl Count {
    /// Returns the ending that a key has in the tables for this form.
    pub fn ending(self) -> &'static str {
        match self {
            Count::Zero => "zero",
            Count::One => "one",
            Count::Two => "two",
            Count::Few => "few",
            Count::Lots => "lots",
            Count::Other => "many",
        }
    }
}

/// Returns the form that the language `tag` uses for `n`.
pub(crate) fn count(tag: &str, n: u64) -> Count {
    use Count::*;
    // The rules look at the last digit, the last two digits, and whether the number is a whole
    // count of millions.
    let (ten, hundred) = (n % 10, n % 100);
    let million = n != 0 && n.is_multiple_of(1_000_000);
    match tag.split('-').next().unwrap_or(tag) {
        "ja" | "ko" | "zh" | "id" | "th" | "vi" => Other,
        "fr" | "pt" if tag != "pt-PT" => match n {
            0 | 1 => One,
            _ if million => Lots,
            _ => Other,
        },
        "es" | "it" | "pt" => match n {
            1 => One,
            _ if million => Lots,
            _ => Other,
        },
        "hi" if n == 0 => One,
        "ar" => match n {
            0 => Zero,
            1 => One,
            2 => Two,
            _ if (3..=10).contains(&hundred) => Few,
            _ if hundred >= 11 => Lots,
            _ => Other,
        },
        "he" if n == 2 => Two,
        "ru" => match (ten, hundred) {
            (1, h) if h != 11 => One,
            (2..=4, h) if !(12..=14).contains(&h) => Few,
            _ => Lots,
        },
        "pl" => match (ten, hundred) {
            _ if n == 1 => One,
            (2..=4, h) if !(12..=14).contains(&h) => Few,
            _ => Lots,
        },
        _ if n == 1 => One,
        _ => Other,
    }
}
