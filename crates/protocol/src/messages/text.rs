// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks the text that comes from the other side: a line, a clipboard type, a file name, a link.
//!
//! A guest's text is shown to the user and becomes names of files. So it has a length, holds no
//! control characters, and in a file name no characters that nobody can see.
//!
//! Where it fits:
//! - `validate.rs` and the other files here call these checks for each message.
//! - `file_name_ok`, `url_ok` and `sneaky` are also used by programs on both sides.
//! - `../names.rs` makes a name that passes out of one that does not.

/// The most types that one copy may be offered in.
pub const MAX_MIME_TYPES: usize = 16;
/// The most bytes of copied text in one message, so that it fits a frame.
pub const MAX_CLIPBOARD_CHUNK: usize = 60_000;
/// The longest text that can be copied out of a Space or pasted into one, in bytes. Both sides
/// count.
pub const MAX_CLIPBOARD: usize = 1 << 20;

/// The longest name of a clipboard type or of a file's type, in bytes.
pub(super) const MAX_MIME: usize = 128;

/// The longest name of a file, in bytes. Linux allows no longer one.
pub const MAX_FILE_NAME: usize = 255;
/// The longest link, in bytes.
pub const MAX_URL: usize = 2048;

/// Returns whether `n` is a plain name for a file: not empty or too long, not hidden (`.name`),
/// without a slash, a backslash or a control character, and with nothing invisible in it.
pub fn file_name_ok(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= MAX_FILE_NAME
        && !n.starts_with('.')
        && !n.contains('/')
        && !n.contains('\\')
        && !n.chars().any(char::is_control)
        && !crate::names::has_sneaky(n)
}

/// Returns whether `u` is an `http` or `https` link without spaces or control characters.
pub fn url_ok(u: &str) -> bool {
    let lower = u.get(..8).unwrap_or(u).to_ascii_lowercase();
    u.len() <= MAX_URL
        && (lower.starts_with("http://") || lower.starts_with("https://"))
        && u.len() > lower.find("//").map(|i| i + 2).unwrap_or(0)
        && !u.chars().any(|c| c.is_control() || c.is_whitespace())
}

/// Returns whether `c` is a character that changes how the text around it reads, or takes up room
/// in it, without being seen.
///
/// These are:
/// - The marks that change the direction of writing (U+202A–202E, U+2066–2069, U+200E, U+200F,
///   U+061C).
/// - Characters without a picture: the zero-width space, the word joiner and the invisible
///   operators, U+FEFF, U+180E, the soft hyphen, the grapheme joiner, the Hangul fillers, Khmer's
///   inherent vowels, the interlinear and musical marks, and the tag characters.
/// - The line and paragraph separators, which could begin a new line inside a question to the user.
///
/// The joiners U+200C and U+200D are not among them, because emoji and many scripts need them.
pub fn sneaky(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{034F}' | '\u{061C}' | '\u{180E}' | '\u{200B}' | '\u{200E}' | '\u{200F}'
        | '\u{115F}' | '\u{1160}' | '\u{3164}' | '\u{FFA0}' | '\u{E0000}'..='\u{E007F}'
        | '\u{17B4}' | '\u{17B5}' | '\u{2028}' | '\u{2029}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{206F}' | '\u{FEFF}'
        | '\u{FFF9}'..='\u{FFFB}' | '\u{1D173}'..='\u{1D17A}')
}

/// Returns whether `s` has at most `max` bytes and no control character but the end of a line.
pub(super) fn text(s: &str, max: usize) -> bool {
    s.len() <= max && !s.chars().any(|c| c.is_control() && c != '\n')
}

/// Returns whether `s` is empty or passes [`one_line`].
pub(super) fn one_line_or_empty(s: &str, max: usize) -> bool {
    s.is_empty() || one_line(s, max)
}

/// Returns whether `s` is one line of text: not empty, at most `max` bytes, without a control
/// character.
pub(super) fn one_line(s: &str, max: usize) -> bool {
    !s.is_empty() && s.len() <= max && !s.chars().any(|c| c.is_control())
}

/// Returns whether `types` is a list of 1 to [`MAX_MIME_TYPES`] types for a copy.
pub(super) fn mime_list(types: &[String]) -> bool {
    !types.is_empty() && types.len() <= MAX_MIME_TYPES && types.iter().all(|m| mime_ok(m))
}

/// Returns whether `m` can be the name of a type: one line of at most [`MAX_MIME`] bytes.
pub(super) fn mime_ok(m: &str) -> bool {
    !m.is_empty() && text(m, MAX_MIME) && !m.contains('\n')
}
