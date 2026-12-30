// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Prepares a file's name for showing it and for searching it.
//!
//! A name can be made to look like another one, with characters that are invisible or that turn the
//! text around them. Those are replaced before the name is shown. The name's exact bytes stay in
//! [`crate::listing::Entry`].
//!
//! Where it fits:
//! - [`shown`] is called by `listing.rs` for each entry, and by `app.rs` for the breadcrumb.
//! - [`folded`] is called by `app.rs` when the user types to find a name.

use std::ffi::OsStr;

use unicode_normalization::char::is_combining_mark;
use unicode_normalization::UnicodeNormalization;

/// The character shown in place of one that cannot or must not be shown.
const REPLACED: char = '\u{fffd}';

/// Returns the name as text that cannot mislead. Bytes that are not text, control characters, and
/// characters that are invisible or turn the text around them become "\u{fffd}". Otherwise
/// `photo<RLO>gpj.exe`, with a right-to-left override in it, would read `photoexe.jpg`.
pub fn shown(name: &OsStr) -> String {
    name.to_string_lossy()
        .chars()
        .map(|c| if misleads(c) { REPLACED } else { c })
        .collect()
}

/// Checks whether a character could make a name look like another one.
fn misleads(c: char) -> bool {
    c.is_control()
        || matches!(c,
            // Embeddings, overrides and isolates, which turn text around; line and paragraph
            // separators.
            '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{2028}' | '\u{2029}'
            // Characters that show nothing. The joiners are allowed, because Persian, Hindi and
            // emoji are written with them. So are the direction marks, which turn no letter around.
            | '\u{200b}' | '\u{2060}'..='\u{2065}' | '\u{206a}'..='\u{206f}' | '\u{feff}'
            | '\u{00ad}' | '\u{034f}' | '\u{115f}' | '\u{1160}' | '\u{3164}' | '\u{ffa0}'
            | '\u{fff9}'..='\u{fffb}')
}

/// Returns a name in the form that is compared in a search: without case or accents, and with one
/// width for each character. "Büro" is found by "buro", and "ｶﾞ" by "ガ".
pub fn folded(s: &str) -> String {
    s.nfkd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .nfkc()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Misleading characters are replaced, and names as people write them stay unchanged.
    #[test]
    fn a_name_cannot_pretend_to_be_another() {
        let s = |n: &str| shown(OsStr::new(n));
        assert_eq!(s("photo\u{202e}gpj.exe"), "photo\u{fffd}gpj.exe");
        assert_eq!(s("a\u{2067}b\u{2069}"), "a\u{fffd}b\u{fffd}");
        assert_eq!(s("line\nbreak\u{2028}"), "line\u{fffd}break\u{fffd}");
        assert_eq!(s("a\u{200b}b\u{7f}"), "a\u{fffd}b\u{fffd}");
        for n in [
            "日本語.txt",
            "می\u{200c}خواهم",
            "👨\u{200d}👩\u{200d}👧.png",
            "e\u{301}té",
            "שלום\u{200f}.pdf",
        ] {
            assert_eq!(s(n), n);
        }
    }

    #[test]
    fn looked_for_without_case_or_accents() {
        assert_eq!(folded("Büro"), "buro");
        assert_eq!(folded("e\u{301}TÉ"), "ete");
        assert_eq!(folded("ｶﾞイド"), folded("ガイド"));
        assert_eq!(folded("ＡＢＣ"), "abc");
        assert_eq!(folded("отчёт"), "отчет");
    }
}
