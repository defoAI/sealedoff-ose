// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes two languages that do not exist, for tests.
//!
//! They are made from the English table, so they have every line. A text that is written in the
//! code instead of the table stays English and stands out, and so does a layout that has room only
//! for the English widths.
//!
//! - `qps` has other letters and longer lines: "Settings" is `[Šéŧŧîñĝš~~~]`.
//! - `qpr` has letters that run from right to left, and longer lines too.
//!
//! Where it fits:
//! - `Words::of` in `lib.rs` asks [`table`] first, in tests and in builds with the feature
//!   `try-languages`.
//! - A tester chooses one with `SEALEDOFF_LANG`. No Mac asks for them by itself.

use std::collections::HashMap;

/// The tags of the two languages, and whether each runs from right to left.
pub const TAGS: [(&str, bool); 2] = [("qps", false), ("qpr", true)];

/// Returns the made-up language `tag`, made from the table `english`: its tag, whether it runs from
/// right to left, and its lines. Returns `None` for any other tag.
pub(crate) fn table(
    tag: &str,
    english: &HashMap<String, String>,
) -> Option<(&'static str, bool, HashMap<String, String>)> {
    let (tag, rtl) = TAGS.into_iter().find(|(t, _)| *t == tag)?;
    let own = english
        .iter()
        .map(|(k, v)| (k.clone(), made_up(k, v, rtl)))
        .collect();
    Some((tag, rtl, own))
}

/// Returns the English `line` of `key` in a made-up language: with other letters, in brackets, and
/// longer. What stands in `{…}` is the name of a value and stays as it is.
fn made_up(key: &str, line: &str, rtl: bool) -> String {
    // Words that join names, and the units of sizes, get no brackets and no more length.
    let short = key.starts_with("list.") || key.starts_with("size.unit.");
    let mut out = String::new();
    let mut inside = false;
    let mut letters = 0;
    for c in line.chars() {
        inside |= c == '{';
        if inside {
            out.push(c);
            inside = c != '}';
            continue;
        }
        letters += usize::from(c.is_alphabetic());
        out.push(letter(c, rtl));
    }
    if short {
        return out;
    }
    // A German text is about a third longer than the English, and a short word even more. So two
    // characters are added for every five letters, and at least one.
    format!("[{out}{}]", "~".repeat((letters * 2 / 5).max(1)))
}

/// Returns the letter that stands for `c`, or `c` itself if it is not a letter from a to z.
fn letter(c: char, rtl: bool) -> char {
    /// The English letters. The two lines below have the letter for each, in the same order.
    const FROM: &str = "abcdefghijklmnopqrstuvwxyz";
    /// What `qps` has for them.
    const ACCENTED: &str = "áƀçđéƒĝĥîĵķļɱñóƥɋřšŧúṽŵẋýž";
    /// What `qpr` has for them.
    const RTL: &str = "אבגדהוזחטיכלמנסעפצקרשתךםןף";
    let Some(at) = FROM.find(c.to_ascii_lowercase()) else {
        return c;
    };
    let to = if rtl { RTL } else { ACCENTED };
    let made = to.chars().nth(at).unwrap_or(c);
    if c.is_ascii_uppercase() {
        made.to_uppercase().next().unwrap_or(made)
    } else {
        made
    }
}
