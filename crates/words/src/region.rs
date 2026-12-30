// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Writes numbers as a region does, and says which clock it uses.
//!
//! The region is the Mac's setting and does not depend on the language: SealedOff in English on a
//! Mac set to Germany writes 1.234.
//!
//! Where it fits:
//! - `crates/platform-macos/src/language.rs` reads the region from the Mac. Where there is no Mac
//!   to ask, [`Region::usual`] gives what is usual for the language.
//! - `Words` in `lib.rs` uses it for counts and sizes, and hands [`Region::for_intl`] to the app's
//!   screen, which writes its dates and times with it.

use serde::{Deserialize, Serialize};

/// How a region writes numbers and times.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Region {
    /// The language and the region as the web names them, such as `de-AT`.
    pub locale: String,
    /// What stands before the decimals.
    pub decimal: String,
    /// What stands between groups of three digits.
    pub group: String,
    /// Whether times are shown on a 24-hour clock.
    pub hour24: bool,
}

impl Region {
    /// Returns what is usual where the language `tag` is spoken, or in Britain for a language that
    /// is not listed.
    pub fn usual(tag: &str) -> Self {
        let (locale, decimal, group, hour24) = match tag {
            "en-US" => ("en-US", ".", ",", false),
            "de" => ("de-DE", ",", ".", true),
            "fr" => ("fr-FR", ",", "\u{202f}", true),
            "es" => ("es-ES", ",", ".", true),
            "it" => ("it-IT", ",", ".", true),
            "pt-BR" => ("pt-BR", ",", ".", true),
            "nl" => ("nl-NL", ",", ".", true),
            "ja" => ("ja-JP", ".", ",", true),
            "ko" => ("ko-KR", ".", ",", false),
            "zh-Hans" => ("zh-Hans-CN", ".", ",", true),
            "zh-Hant" => ("zh-Hant-TW", ".", ",", false),
            "ar" => ("ar-SA", ".", ",", false),
            _ => ("en-GB", ".", ",", true),
        };
        Self {
            locale: locale.into(),
            decimal: decimal.into(),
            group: group.into(),
            hour24,
        }
    }

    /// Returns the two letters of the region, such as `AT`, if the locale names one.
    pub fn country(&self) -> Option<&str> {
        self.locale
            .split('-')
            .skip(1)
            .find(|p| p.len() == 2 && p.chars().all(|c| c.is_ascii_uppercase()))
    }

    /// Returns the locale for JavaScript's `Intl`, with which the app's screen writes dates and
    /// numbers.
    ///
    /// It asks for the clock that the Mac shows, and for the digits 0 to 9 in every language.
    /// Addresses, keys and versions are written with those, so a screen never mixes two kinds of
    /// digits.
    pub fn for_intl(&self) -> String {
        let clock = if self.hour24 { "h23" } else { "h12" };
        format!("{}-u-hc-{clock}-nu-latn", self.locale)
    }

    /// Returns `n` with its digits in groups of three, separated as the region does.
    pub fn number(&self, n: u64) -> String {
        let digits = n.to_string();
        // Spanish and the Portuguese of Portugal do not separate a number of four digits.
        let least = if self.locale.starts_with("es") || self.locale == "pt-PT" {
            5
        } else {
            4
        };
        if digits.len() < least {
            return digits;
        }
        let mut out = String::new();
        for (i, d) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i).is_multiple_of(3) {
                out.push_str(&self.group);
            }
            out.push(d);
        }
        out
    }

    /// Returns `v` with one decimal, or with none if it is a whole number.
    pub fn decimal(&self, v: f64) -> String {
        if v.fract() == 0.0 {
            self.number(v as u64)
        } else {
            format!("{v:.1}").replace('.', &self.decimal)
        }
    }
}
