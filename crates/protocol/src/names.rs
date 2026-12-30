// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes names and text from the other side safe to use and to show, in every script.
//!
//! One name can be spelled in two ways that look the same: *é* as one character, or as an *e*
//! followed by an accent. The Mac may give the second form, and Linux keeps whatever it is given. A
//! name can also hold characters that nobody sees, such as a direction mark that a chat program
//! left in it.
//!
//! How it works:
//! 1. Every name is brought to one spelling (Unicode NFC) before it crosses, and loses its
//!    invisible characters ([`plain_name`]). The user is not told that a file "cannot be sent" for
//!    such a reason.
//! 2. A name that is too long is cut between two characters as a person sees them, and keeps its
//!    extension ([`cut`]).
//! 3. Names that are the same on the other side after that get a number ([`Siblings`],
//!    [`Landing`]).
//! 4. In text that is only shown, [`shown`] puts a visible sign in place of each invisible
//!    character.
//!
//! Where it fits:
//! - Used for files that cross, by the agent (`crates/guest-agent`), the engine
//!   (`crates/engine/src/files.rs`) and the Mac's side of a send (`crates/desktop-macos`).
//! - Used for text, by `crates/window-core` for titles and by the engine for copied text and typed
//!   names.
//! - Which characters count as invisible is decided by [`sneaky`], in `messages/text.rs`.

use crate::{file_name_ok, sneaky, MAX_FILE_NAME};
use std::collections::{HashMap, HashSet};
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

/// The folder in a Space's home for files that were sent to it, with one folder in it for each
/// sender.
///
/// It has this name on the disk in every language, so that both sides find it. The name that the
/// user reads is translated.
pub const INCOMING: &str = "From other Spaces";

/// The flags of England, Scotland and Wales. They are written with characters that are otherwise
/// invisible.
const FLAGS: [&str; 3] = [
    "\u{1F3F4}\u{E0067}\u{E0062}\u{E0065}\u{E006E}\u{E0067}\u{E007F}",
    "\u{1F3F4}\u{E0067}\u{E0062}\u{E0073}\u{E0063}\u{E0074}\u{E007F}",
    "\u{1F3F4}\u{E0067}\u{E0062}\u{E0077}\u{E006C}\u{E0073}\u{E007F}",
];

/// Returns `s` in its one spelling (NFC): it looks the same, and equal text has equal bytes.
pub fn one_spelling(s: &str) -> String {
    s.nfc().collect()
}

/// Returns how many characters a person sees in `s` (grapheme clusters). A family emoji is one, and
/// so is a letter with its accent.
pub fn seen(s: &str) -> usize {
    s.graphemes(true).count()
}

/// Returns the beginning of `s` that fits in `most` bytes. It is not cut inside what a person sees
/// as one character, unless the first one alone is longer than that.
pub fn cut(s: &str, most: usize) -> &str {
    if s.len() <= most {
        return s;
    }
    // Go back to the start of a character of the encoding, and then to the start of one that is
    // seen.
    let mut at = most;
    while !s.is_char_boundary(at) {
        at -= 1;
    }
    let mut cursor = GraphemeCursor::new(at, s.len(), true);
    if cursor.is_boundary(s, 0).unwrap_or(true) {
        return &s[..at];
    }
    match cursor.prev_boundary(s, 0) {
        Ok(Some(b)) if b > 0 => &s[..b],
        _ => &s[..at],
    }
}

/// Returns the first `most` characters of `s`, as a person counts them.
pub fn first_seen(s: &str, most: usize) -> &str {
    match s.grapheme_indices(true).nth(most) {
        Some((at, _)) => &s[..at],
        None => s,
    }
}

/// Returns each character of `s` with whether it is hidden.
///
/// A [`sneaky`] character is hidden, unless it belongs to one of the [`FLAGS`]. A joiner or a
/// variation selector is hidden where it has nothing to join or vary, because text can be hidden in
/// a row of them.
fn hidden(s: &str) -> impl Iterator<Item = (char, bool)> + '_ {
    let mut before: Option<char> = None;
    let mut flag_ends = 0;
    s.char_indices().map(move |(i, c)| {
        if let Some(f) = FLAGS.iter().find(|f| s[i..].starts_with(**f)) {
            flag_ends = i + f.len();
        }
        let was = before.replace(c);
        let out = i >= flag_ends && (sneaky(c) || idle(c, was));
        (c, out)
    })
}

/// Returns whether `c` is a joiner or a variation selector that does nothing after `before`.
fn idle(c: char, before: Option<char>) -> bool {
    let b = before.unwrap_or('\0');
    match c {
        // Emoji and the Arabic and Indic scripts need the joiners. Latin, Greek and Cyrillic do
        // not.
        '\u{200C}' | '\u{200D}' => b < '\u{590}' || matches!(b, '\u{200C}' | '\u{200D}'),
        '\u{FE00}'..='\u{FE0F}' => {
            !(matches!(b, '0'..='9' | '#' | '*' | '©' | '®') || b >= '\u{1000}') || variation(b)
        }
        // These choose between the forms of a Chinese or Japanese character.
        '\u{E0100}'..='\u{E01EF}' => {
            !matches!(b, '\u{3400}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{3FFFF}')
        }
        _ => false,
    }
}

/// Returns whether `c` is a variation selector.
fn variation(c: char) -> bool {
    matches!(c, '\u{FE00}'..='\u{FE0F}' | '\u{E0100}'..='\u{E01EF}')
}

/// Returns whether `s` has a [`sneaky`] character that is not part of one of the [`FLAGS`].
pub(crate) fn has_sneaky(s: &str) -> bool {
    s.chars().any(sneaky) && {
        let rest = FLAGS.iter().fold(s.to_string(), |s, f| s.replace(f, ""));
        rest.chars().any(sneaky)
    }
}

/// Returns `s` with U+FFFD in place of each hidden character.
///
/// It is for text from a guest that the user decides by, such as a window's title or a paste. Emoji
/// and every script stay as they are.
pub fn shown(s: &str) -> String {
    hidden(s)
        .map(|(c, h)| if h { '\u{FFFD}' } else { c })
        .collect()
}

/// Returns `s` without its hidden characters and in its one spelling, for a name that was typed or
/// pasted.
pub fn without_hidden(s: &str) -> String {
    one_spelling(
        &hidden(s)
            .filter(|(_, h)| !h)
            .map(|(c, _)| c)
            .collect::<String>(),
    )
}

/// Returns the name under which the file `raw` crosses.
///
/// It has one spelling and nothing invisible, `_` in place of a slash, a backslash or a control
/// character, and at most [`MAX_FILE_NAME`] bytes. Returns `None` for a file that does not cross: a
/// hidden one (`.name`), or one without a name.
pub fn plain_name(raw: &str) -> Option<String> {
    let name: String = without_hidden(raw)
        .chars()
        .map(|c| match c {
            '/' | '\\' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let (stem, ext) = parts(&name, false);
    let name = format!("{}{ext}", cut(stem, MAX_FILE_NAME - ext.len()));
    file_name_ok(&name).then_some(name)
}

/// Splits a name into its stem and its extension with the dot. The extension is empty for a folder,
/// and when what follows the last dot is too long to be one.
fn parts(name: &str, folder: bool) -> (&str, &str) {
    match name.rfind('.') {
        Some(i) if !folder && i > 0 && i + 1 < name.len() && name.len() - i <= 64 => {
            name.split_at(i)
        }
        _ => (name, ""),
    }
}

/// Returns `name` with the number `n`.
///
/// For a file it goes before the last extension ("invoice 2.pdf", "archive.tar 2.gz"), and for a
/// folder or a name without one at the end ("Photos 2", "README 2"). The name is cut if needed, so
/// that the result has at most [`MAX_FILE_NAME`] bytes.
pub fn numbered(name: &str, n: u32, folder: bool) -> String {
    let suffix = format!(" {n}");
    let (stem, ext) = parts(name, folder);
    let room = MAX_FILE_NAME - suffix.len() - ext.len();
    format!("{}{suffix}{ext}", cut(stem, room))
}

/// The names that are taken in one folder on the other side. Two names that differ here only in
/// their spelling would be the same there, so the second gets a number.
#[derive(Debug, Default)]
pub struct Siblings {
    /// The names that are taken, as [`Siblings::key`] writes them.
    taken: HashSet<String>,
    /// The last number that was given to names that are the same; the ones before it are taken. The
    /// key is how such a name reads with a 2. The search goes on from there, so ten thousand names
    /// that are the same on the other side do not take fifty million tries.
    last: HashMap<String, u32>,
    /// Whether *A.txt* and *a.txt* are one name on the other side, as on the Mac's disks.
    caseless: bool,
}

impl Siblings {
    /// Makes an empty folder in which capitals make no difference.
    pub fn caseless() -> Self {
        Self {
            caseless: true,
            ..Self::default()
        }
    }

    /// Returns the form in which `name` is compared with the others.
    fn key(&self, name: &str) -> String {
        if self.caseless {
            name.to_uppercase().to_lowercase().nfc().collect()
        } else {
            one_spelling(name)
        }
    }

    /// Returns `name` and takes it. If it is taken, returns it with the first number that makes it
    /// free.
    pub fn give(&mut self, name: String, folder: bool) -> String {
        if self.taken.insert(self.key(&name)) {
            return name;
        }
        let first = self.key(&numbered(&name, 2, folder));
        let mut n = self.last.get(&first).map_or(2, |last| last + 1);
        loop {
            let given = numbered(&name, n, folder);
            if self.taken.insert(self.key(&given)) {
                self.last.insert(first, n);
                return given;
            }
            n += 1;
        }
    }
}

/// Where each file and folder of a send arrives.
///
/// It turns the path that the source gave into a path of plain names, no two of which are the same
/// on the other side. A folder has to be given before what is in it.
#[derive(Debug, Default)]
pub struct Landing {
    /// Whether capitals make no difference on the other side.
    caseless: bool,
    /// The path that each path of the source was given.
    given: HashMap<Vec<String>, Vec<String>>,
    /// The names that are taken in each folder on the other side.
    inside: HashMap<Vec<String>, Siblings>,
}

impl Landing {
    /// Makes one for a send into a Space, where names that differ in capitals are different.
    pub fn in_a_space() -> Self {
        Self::default()
    }

    /// Makes one for a send to the Mac, whose disks take them for one name.
    pub fn on_the_mac() -> Self {
        Self {
            caseless: true,
            ..Self::default()
        }
    }

    /// Returns the path for `path`, and the same one when it is given again.
    ///
    /// Returns `None` for a path that must not be used: its name has no plain form (`..`, a hidden
    /// file), or its folder was not given before.
    pub fn of(&mut self, path: &[String], folder: bool) -> Option<Vec<String>> {
        if let Some(p) = self.given.get(path) {
            return Some(p.clone());
        }
        let (name, parent) = path.split_last()?;
        let name = plain_name(name)?;
        let mut at = match parent {
            [] => Vec::new(),
            _ => self.given.get(parent)?.clone(),
        };
        let caseless = self.caseless;
        let siblings = self.inside.entry(at.clone()).or_insert_with(|| Siblings {
            caseless,
            ..Siblings::default()
        });
        at.push(siblings.give(name, folder));
        self.given.insert(path.to_vec(), at.clone());
        Some(at)
    }
}
