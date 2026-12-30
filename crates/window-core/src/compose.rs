// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Decides what a window does with each key while the user composes text with the Mac's input
//! methods.
//!
//! Japanese, Chinese or Korean text is typed in two stages: the keys first make a provisional text
//! (AppKit calls it *marked* text), which the user then commits. A letter held down for its accents
//! works in a similar way: the chosen accent replaces the letter just typed. AppKit handles both on
//! the Mac's side. This file decides which keys AppKit gets, and turns its answers into what the
//! Space's app must be told.
//!
//! A key goes to AppKit only if the text cursor is in a field of this window that is not a
//! password's, and only if an input method or the accents could use it. Every other key goes to the
//! Space as an ordinary key (`keys.rs`), where shortcuts and the key repeat work as usual.
//!
//! How it works:
//! 1. [`Composer::way`] says where the key goes.
//! 2. For the Mac's text input, [`Composer::begin`] opens a turn. AppKit then calls
//!    [`insert`](Composer::insert), [`mark`](Composer::mark), [`unmark`](Composer::unmark) or
//!    [`command`](Composer::command), and [`Composer::end`] returns what to do for the Space, as a
//!    list of [`Do`].
//! 3. For the Space, [`Composer::raw`] first commits what is being composed.
//! 4. Outside a key, as with the emoji picker or dictation, the same calls return their list at
//!    once.
//!
//! What the user types is kept only as long as it is needed: the marked text until it is committed
//! or given up, and the last word because AppKit asks for the letter that an accent replaces. Both
//! are dropped when the cursor or the keyboard leaves. Neither [`Do`] nor [`Composer`] has a
//! `Debug`, so that no log can show the text.
//!
//! Where it fits:
//! - `crates/platform-macos/src/typing.rs` keeps one [`Composer`] for each window and passes
//!   AppKit's calls on from `typing.m`.
//! - AppKit counts text in UTF-16 units and the protocol in bytes; this file converts between them.

use crate::keys::MacKey;
use sealedoff_protocol::{FieldKind, TextField, MAX_COMPOSED, MAX_REPLACED};
use std::collections::BTreeSet;

/// One thing to do for the Space, of which the first is to send a key. A list of them is carried
/// out in order.
#[derive(Clone, PartialEq, Eq)]
pub enum Do {
    Key(MacKey),
    /// Show `text` as the text being composed, in place of what was shown before. The bytes from
    /// `from` to `to` are selected.
    Preedit {
        text: String,
        from: u32,
        to: u32,
    },
    /// Type `text` for good, in place of the `replace` characters before the cursor.
    Commit {
        text: String,
        replace: u32,
    },
    /// Make AppKit drop its own side of the composition, and its candidate window with it.
    Discard,
}

/// Where a key goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// To the Space, as an ordinary key.
    Raw,
    /// To the Mac's text input first: [`Composer::begin`], AppKit's calls, then [`Composer::end`].
    Text,
    /// Nowhere. It is a repeat from the Mac, and the Space repeats the key itself.
    Nowhere,
}

/// A key that was pressed, as AppKit describes it.
#[derive(Clone, Copy)]
pub struct Press<'a> {
    /// The macOS key code.
    pub code: u16,
    /// What the Mac's layout types for it.
    pub chars: &'a str,
    /// Whether the key was held down and this is a repeat.
    pub repeat: bool,
    pub command: bool,
    pub control: bool,
    pub option: bool,
}

/// A key that AppKit's text input is working on, and what has come of it so far.
struct Turn {
    code: u16,
    chars: String,
    repeat: bool,
    /// The key is sent pressed and released at once, so that the Space does not repeat it: its
    /// repeats belong to the Mac, for the accents.
    tap: bool,
    /// The Space gets the key itself, as an ordinary key.
    raw: bool,
    /// What to do for the Space at the end of the turn.
    out: Vec<Do>,
}

/// What one window knows about the text that is composed in it.
#[derive(Default)]
pub struct Composer {
    /// Where the text cursor is, as the Space says.
    field: TextField,
    /// Whether an input method is on, and not a plain keyboard layout.
    method: bool,
    /// Whether the Mac offers accents for a letter held down (a setting of the Mac's).
    accents: bool,
    /// The text being composed. Empty if there is none.
    marked: String,
    /// Where the selected part of `marked` begins and ends, in bytes.
    selected: (usize, usize),
    /// The end of the word before the cursor, which AppKit may want to replace in part.
    word: String,
    /// The keys that the Space has been sent since they were pressed.
    sent: BTreeSet<u16>,
    /// A letter's repeats went to the Mac, so its accents may be on the screen and any key may
    /// choose one.
    offering: bool,
    /// The key that AppKit is working on, between `begin` and `end`.
    turn: Option<Turn>,
}

/// The macOS key codes of the keys that stand for a line's end, a tab and deleting to the left.
const RETURN: u16 = 0x24;
const TAB: u16 = 0x30;
const DELETE: u16 = 0x33;

/// Returns the length of `s` in UTF-16 units, in which AppKit counts.
fn len16(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Returns the byte at which the UTF-16 unit number `n` of `s` begins, or the end if `s` is
/// shorter.
fn byte_at(s: &str, n: usize) -> usize {
    let mut units = 0;
    for (i, c) in s.char_indices() {
        if units >= n {
            return i;
        }
        units += c.len_utf16();
    }
    s.len()
}

/// Cuts `s` to at most `max` bytes, between two characters.
fn cut(s: &mut String, max: usize) {
    let mut end = max.min(s.len());
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
}

impl Composer {
    /// Notes where the text cursor is now ([`crate::Window::field`]). If it went to another kind of
    /// field, or to none, what was being composed is given up. Moving within a field changes
    /// nothing.
    pub fn set_field(&mut self, field: TextField) -> Vec<Do> {
        // The kind of field alone, without the cursor's place.
        let kind = |f: &TextField| match f {
            TextField::Text { kind, .. } => Some(Some(*kind)),
            TextField::Keys => Some(None),
            TextField::None => None,
        };
        let same = kind(&field) == kind(&self.field);
        self.field = field;
        if same {
            return Vec::new();
        }
        self.leave()
    }

    /// Returns where the text cursor is.
    pub fn field(&self) -> TextField {
        self.field
    }

    /// Notes the Mac's input source: whether it is an input method, and whether the Mac offers
    /// accents. When an input method is turned off, what was being composed is given up.
    pub fn set_source(&mut self, method: bool, accents: bool) -> Vec<Do> {
        let out = if self.method && !method {
            self.cancel()
        } else {
            Vec::new()
        };
        self.method = method;
        self.accents = accents;
        out
    }

    /// Forgets everything, because the keyboard has left the window. What was being composed is
    /// given up.
    pub fn leave(&mut self) -> Vec<Do> {
        self.word.clear();
        self.offering = false;
        self.sent.clear();
        self.cancel()
    }

    /// Commits what is being composed, because the mouse may have moved the cursor. The word before
    /// the cursor is no longer known.
    pub fn click(&mut self) -> Vec<Do> {
        let mut out = self.finish();
        self.word.clear();
        self.offering = false;
        if !out.is_empty() {
            out.push(Do::Discard);
        }
        out
    }

    /// Gives up the text being composed, in the Space and in AppKit.
    fn cancel(&mut self) -> Vec<Do> {
        if std::mem::take(&mut self.marked).is_empty() {
            return Vec::new();
        }
        self.selected = (0, 0);
        vec![
            Do::Preedit {
                text: String::new(),
                from: 0,
                to: 0,
            },
            Do::Discard,
        ]
    }

    /// Returns whether the Mac's text input may work in this window: there is a text cursor, and
    /// not in a password's field.
    pub fn open(&self) -> bool {
        match self.field {
            TextField::None => false,
            TextField::Keys => true,
            TextField::Text { kind, .. } => kind != FieldKind::Secret,
        }
    }

    /// Returns whether the Mac offers accents in this field. A terminal is left out, because
    /// letters repeat there.
    fn accents_here(&self) -> bool {
        self.accents
            && matches!(
                self.field,
                TextField::Text {
                    kind: FieldKind::Plain,
                    ..
                }
            )
    }

    /// Returns whether the key types a letter, without Control or Option.
    fn is_letter(p: &Press) -> bool {
        !p.control && !p.option && p.chars.chars().next().is_some_and(char::is_alphabetic)
    }

    /// Returns where the key goes. A shortcut with Command never goes to an input method.
    pub fn way(&self, p: &Press) -> Way {
        // AppKit gets the key if an input method is on, a text is being composed, or the key is a
        // letter that may be held for its accents or a key that may choose one.
        let text = self.open()
            && !p.command
            && (self.method
                || !self.marked.is_empty()
                || self.accents_here() && (self.offering || Self::is_letter(p)));
        match (text, p.repeat) {
            (true, _) => Way::Text,
            (false, false) => Way::Raw,
            (false, true) => Way::Nowhere,
        }
    }

    /// Prepares for a key that goes to the Space without the Mac's text input. What is being
    /// composed is committed first, so that a shortcut finds it in its place, as on a Mac.
    pub fn raw(&mut self) -> Vec<Do> {
        self.click()
    }

    /// Opens the turn of a key that goes to the Mac's text input. AppKit's calls follow, then
    /// [`Composer::end`].
    pub fn begin(&mut self, p: &Press) {
        let letter = Self::is_letter(p);
        if !p.repeat {
            self.sent.remove(&p.code);
        }
        // A letter that repeats is being held down, and the Mac now offers its accents.
        if p.repeat && letter && self.accents_here() && self.marked.is_empty() {
            self.offering = true;
        }
        self.turn = Some(Turn {
            code: p.code,
            chars: p.chars.into(),
            repeat: p.repeat,
            tap: letter && self.accents_here(),
            raw: false,
            out: Vec::new(),
        });
    }

    /// Closes the turn, and returns what to do for the Space. `handled` says whether the Mac's text
    /// input used the key.
    pub fn end(&mut self, handled: bool) -> Vec<Do> {
        let Some(mut t) = self.turn.take() else {
            return Vec::new();
        };
        // The next key either chose an accent or closed the list.
        if !t.repeat {
            self.offering = false;
        }
        // The Space gets the key itself, unless it is a repeat of one it already has: then the
        // Space repeats it, or the accents are showing.
        if t.raw || (!handled && t.out.is_empty()) {
            if !t.raw {
                self.word.clear();
            }
            if !(t.repeat && self.sent.contains(&t.code)) {
                t.out.push(Do::Key(if t.tap || t.repeat {
                    MacKey::Tap(t.code)
                } else {
                    MacKey::Down(t.code)
                }));
            }
            if !t.repeat {
                self.sent.insert(t.code);
            }
        }
        t.out
    }

    /// Adds `what` to the open turn, or returns it to be done at once if there is none.
    fn say(&mut self, what: Vec<Do>) -> Vec<Do> {
        match &mut self.turn {
            Some(t) => {
                t.out.extend(what);
                Vec::new()
            }
            None => what,
        }
    }

    /// AppKit's `insertText:`. Types finished text in place of `range`, or in place of the text
    /// being composed. `range` is in UTF-16 units of the text that AppKit was told about. Between
    /// two keys the text comes from the emoji picker, from dictation, or from an accent that was
    /// clicked.
    pub fn insert(&mut self, text: &str, range: Option<(usize, usize)>) -> Vec<Do> {
        if !self.open() {
            return Vec::new();
        }
        let composing = !self.marked.is_empty();
        // If the text is just the character that this key types, the Space gets the key itself, so
        // that shortcuts and repeats work as usual.
        if let Some(t) = &mut self.turn {
            let plain = range.is_none_or(|r| r.1 == 0)
                && !composing
                && text == t.chars
                && text.chars().count() == 1
                && !text.chars().any(char::is_control)
                // With an input method on, the Space's layout may type something else for the key,
                // so only plain ASCII is left to it.
                && (!self.method || text.is_ascii());
            if plain {
                // A letter held down is inserted again at each repeat, but is typed only once.
                if !(t.repeat && self.sent.contains(&t.code)) {
                    self.remember(text);
                }
                if let Some(t) = &mut self.turn {
                    t.raw = true;
                }
                return Vec::new();
            }
        }
        // Otherwise the text is committed, in place of what it replaces.
        let (replace, tail) = match range {
            Some(r) if !composing => self.replaced(r),
            _ => (0, String::new()),
        };
        self.marked.clear();
        self.selected = (0, 0);
        let mut out = Vec::new();
        let text = format!("{text}{tail}");
        self.commit(&text, replace, &mut out);
        // Nothing was committed, so the text being composed must still be taken away.
        if composing && !out.iter().any(|d| matches!(d, Do::Commit { .. })) {
            out.insert(
                0,
                Do::Preedit {
                    text: String::new(),
                    from: 0,
                    to: 0,
                },
            );
        }
        self.say(out)
    }

    /// Takes `range` (start and length) out of the word before the cursor. Returns how many
    /// characters must be deleted before the cursor to reach its start, and those that followed the
    /// range, which must be typed again.
    fn replaced(&mut self, (at, len): (usize, usize)) -> (u32, String) {
        let units = len16(&self.word);
        if len == 0 || at >= units {
            return (0, String::new());
        }
        let from = byte_at(&self.word, at);
        let to = byte_at(&self.word, at.saturating_add(len)).max(from);
        let tail = self.word[to..].to_string();
        let n = self.word[from..].chars().count() as u32;
        self.word.truncate(from);
        (n.min(MAX_REPLACED), tail)
    }

    /// Adds to `out` what types `text`, in pieces that fit into a message. Line ends and tabs
    /// become their keys, and other control characters are left out. `replace` characters before
    /// the cursor are deleted, with the Delete key if there is no text.
    fn commit(&mut self, text: &str, mut replace: u32, out: &mut Vec<Do>) {
        let mut piece = String::new();
        let text = text.replace("\r\n", "\n");
        for c in text.chars() {
            // A line's end or a tab is sent as its key, after the text before it.
            let key = match c {
                '\n' | '\r' | '\u{2028}' | '\u{2029}' => Some(RETURN),
                '\t' => Some(TAB),
                _ => None,
            };
            if key.is_some() || piece.len() + c.len_utf8() > MAX_COMPOSED {
                self.send(&mut piece, &mut replace, out);
            }
            match key {
                Some(k) => {
                    out.push(Do::Key(MacKey::Tap(k)));
                    self.word.clear();
                }
                None if c.is_control() => {}
                None => piece.push(c),
            }
        }
        self.send(&mut piece, &mut replace, out);
        // Still not 0 if no text was committed.
        for _ in 0..replace {
            out.push(Do::Key(MacKey::Tap(DELETE)));
        }
    }

    /// Adds `piece` to `out` as a commit, if it is not empty, and leaves it empty. The first commit
    /// does the replacing.
    fn send(&mut self, piece: &mut String, replace: &mut u32, out: &mut Vec<Do>) {
        if !piece.is_empty() {
            self.remember(piece);
            out.push(Do::Commit {
                text: std::mem::take(piece),
                replace: std::mem::take(replace),
            });
        }
    }

    /// Adds `text` to the word before the cursor. A space begins a new word, and only the last
    /// [`MAX_REPLACED`] characters are kept.
    fn remember(&mut self, text: &str) {
        for c in text.chars() {
            if c.is_whitespace() {
                self.word.clear();
            } else {
                self.word.push(c);
            }
        }
        let extra = self
            .word
            .chars()
            .count()
            .saturating_sub(MAX_REPLACED as usize);
        self.word = self.word.chars().skip(extra).collect();
    }

    /// AppKit's `setMarkedText:`. Shows `text` as the text being composed, with the range
    /// `selected` (start and length, in UTF-16 units) selected in it.
    pub fn mark(&mut self, text: &str, selected: (usize, usize)) -> Vec<Do> {
        if !self.open() {
            return Vec::new();
        }
        let mut text: String = text.chars().filter(|c| !c.is_control()).collect();
        cut(&mut text, MAX_COMPOSED);
        if text.is_empty() && self.marked.is_empty() {
            return Vec::new();
        }
        let from = byte_at(&text, selected.0);
        let to = byte_at(&text, selected.0.saturating_add(selected.1)).max(from);
        self.marked = text.clone();
        self.selected = (from, to);
        self.say(vec![Do::Preedit {
            text,
            from: from as u32,
            to: to as u32,
        }])
    }

    /// AppKit's `unmarkText`. Commits the text being composed as it is.
    pub fn unmark(&mut self) -> Vec<Do> {
        let out = self.finish();
        self.say(out)
    }

    /// Commits the text being composed, if there is any.
    fn finish(&mut self) -> Vec<Do> {
        let text = std::mem::take(&mut self.marked);
        self.selected = (0, 0);
        let mut out = Vec::new();
        self.commit(&text, 0, &mut out);
        out
    }

    /// AppKit's `doCommandBySelector:`. The input method has no use for the key, so the Space gets
    /// it.
    pub fn command(&mut self) {
        let delete = match &mut self.turn {
            Some(t) => {
                t.raw = true;
                t.code == DELETE
            }
            None => return,
        };
        // Delete takes the last character of the word. After any other key the word is no longer
        // known.
        if delete {
            self.word.pop();
        } else {
            self.word.clear();
        }
    }

    /// Returns the text being composed.
    pub fn marked(&self) -> &str {
        &self.marked
    }

    /// AppKit's `markedRange`: where the text being composed begins, and its length. AppKit is told
    /// of one text, which is the word before the cursor followed by the text being composed.
    pub fn marked_range(&self) -> Option<(usize, usize)> {
        (!self.marked.is_empty()).then(|| (len16(&self.word), len16(&self.marked)))
    }

    /// AppKit's `selectedRange`, in the same text: the cursor, or the selected part of the text
    /// being composed.
    pub fn selected_range(&self) -> (usize, usize) {
        let (from, to) = self.selected;
        (
            len16(&self.word) + len16(&self.marked[..from]),
            len16(&self.marked[from..to]),
        )
    }

    /// Returns the part of that text in a range (start and length), with the place where it begins.
    /// AppKit asks for the letter that an accent will replace.
    pub fn text_in(&self, (at, len): (usize, usize)) -> Option<(String, usize)> {
        let all = format!("{}{}", self.word, self.marked);
        let from = byte_at(&all, at);
        let to = byte_at(&all, at.saturating_add(len)).max(from);
        (from < to).then(|| (all[from..to].to_string(), len16(&all[..from])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const E: u16 = 0x0E;
    const LEFT: u16 = 0x7B;
    const TEXT: TextField = TextField::Text {
        kind: FieldKind::Plain,
        cursor: None,
    };

    /// Returns the press of a key without modifiers.
    fn press(code: u16, chars: &str) -> Press<'_> {
        Press {
            code,
            chars,
            repeat: false,
            command: false,
            control: false,
            option: false,
        }
    }

    /// Returns a repeat of the press `p`.
    fn again<'a>(p: &Press<'a>) -> Press<'a> {
        Press { repeat: true, ..*p }
    }

    /// Returns a window whose cursor is in `field`, with an input method on or off and accents on
    /// or off.
    fn at(field: TextField, method: bool, accents: bool) -> Composer {
        let mut c = Composer::default();
        c.set_source(method, accents);
        c.set_field(field);
        c
    }

    /// Writes the list out as text for a comparison, since [`Do`] has no `Debug`.
    fn show(out: &[Do]) -> String {
        out.iter()
            .map(|d| match d {
                Do::Key(k) => format!("{k:?}"),
                Do::Preedit { text, from, to } => format!("[{text}|{from}-{to}]"),
                Do::Commit { text, replace } => format!("+{text}-{replace}"),
                Do::Discard => "discard".into(),
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Presses a key for which AppKit inserts what the key types.
    fn typed(c: &mut Composer, p: Press) -> String {
        assert_eq!(c.way(&p), Way::Text);
        c.begin(&p);
        c.insert(p.chars, None);
        show(&c.end(true))
    }

    /// Without an input method or accents, or without a text cursor, keys go to the Space.
    #[test]
    fn ordinary_typing_stays_as_it_was() {
        let e = press(E, "e");
        for c in [
            at(TEXT, false, false),
            at(TextField::None, true, true),
            at(TextField::Keys, false, true),
        ] {
            assert_eq!(c.way(&e), Way::Raw);
            assert_eq!(c.way(&again(&e)), Way::Nowhere, "the Space repeats it");
        }
    }

    #[test]
    fn nothing_is_composed_in_a_password() {
        let secret = TextField::Text {
            kind: FieldKind::Secret,
            cursor: None,
        };
        let mut c = at(secret, true, true);
        assert_eq!(c.way(&press(E, "e")), Way::Raw);
        assert!(!c.open());
        assert!(c.mark("か", (1, 0)).is_empty());
        assert!(c.insert("か", None).is_empty());
        assert_eq!(c.marked_range(), None);
    }

    #[test]
    fn shortcuts_never_go_to_an_input_method() {
        let mut c = at(TEXT, true, true);
        let p = Press {
            command: true,
            ..press(0x08, "c")
        };
        assert_eq!(c.way(&p), Way::Raw);
        c.mark("한", (1, 0));
        assert_eq!(c.way(&p), Way::Raw);
        assert_eq!(show(&c.raw()), "+한-0 discard");
    }

    #[test]
    fn japanese_is_composed_then_committed() {
        let mut c = at(TEXT, true, false);
        c.begin(&press(0x28, "k"));
        c.mark("k", (1, 0));
        assert_eq!(show(&c.end(true)), "[k|1-1]");
        c.begin(&press(0x00, "a"));
        c.mark("か", (1, 0));
        assert_eq!(show(&c.end(true)), "[か|3-3]");
        assert_eq!(c.marked_range(), Some((0, 1)));
        assert_eq!(c.selected_range(), (1, 0));
        // An arrow that the input method uses itself does not reach the Space.
        c.begin(&press(LEFT, "\u{F702}"));
        assert_eq!(show(&c.end(true)), "");
        c.begin(&press(RETURN, "\r"));
        c.insert("蚊", None);
        assert_eq!(show(&c.end(true)), "+蚊-0");
        assert_eq!(c.marked_range(), None);
        // With nothing being composed, Return belongs to the Space.
        c.begin(&press(RETURN, "\r"));
        c.command();
        assert_eq!(show(&c.end(true)), "Down(36)");
    }

    #[test]
    fn a_key_can_finish_one_syllable_and_start_the_next() {
        let mut c = at(TEXT, true, false);
        c.begin(&press(0x01, "ㄴ"));
        c.mark("한", (1, 0));
        c.end(true);
        c.begin(&press(0x05, "ㅎ"));
        c.insert("한", None);
        c.mark("ㅎ", (1, 0));
        assert_eq!(show(&c.end(true)), "+한-0 [ㅎ|3-3]");
    }

    #[test]
    fn delete_repeats_past_the_end_of_what_was_composed() {
        let mut c = at(TEXT, true, false);
        c.begin(&press(E, "e"));
        c.mark("え", (1, 0));
        c.end(true);
        let del = press(DELETE, "\u{7F}");
        c.begin(&del);
        c.mark("", (0, 0));
        assert_eq!(show(&c.end(true)), "[|0-0]");
        for _ in 0..2 {
            c.begin(&again(&del));
            c.command();
            assert_eq!(show(&c.end(true)), "Tap(51)");
        }
    }

    /// The Space repeats a held key itself, so the Mac's repeats must not reach it.
    #[test]
    fn a_key_the_space_has_is_not_repeated_by_the_mac_too() {
        let mut c = at(TEXT, true, false);
        let left = press(LEFT, "\u{F702}");
        c.begin(&left);
        c.command();
        assert_eq!(show(&c.end(true)), "Down(123)");
        c.begin(&again(&left));
        c.command();
        assert_eq!(show(&c.end(true)), "");
    }

    #[test]
    fn a_letter_held_down_offers_its_accents() {
        let mut c = at(TEXT, false, true);
        let e = press(E, "e");
        assert_eq!(typed(&mut c, press(0x0F, "r")), "Tap(15)");
        assert_eq!(typed(&mut c, e), "Tap(14)", "it must not repeat");
        assert_eq!(typed(&mut c, again(&e)), "");
        assert_eq!(c.selected_range(), (2, 0));
        assert_eq!(c.text_in((1, 1)), Some(("e".into(), 1)));
        // While the accents are showing, the key 2 chooses the second one.
        let two = press(0x13, "2");
        assert_eq!(c.way(&two), Way::Text);
        c.begin(&two);
        c.insert("é", Some((1, 1)));
        assert_eq!(show(&c.end(true)), "+é-1");
        assert_eq!(c.way(&two), Way::Raw, "a digit is a digit again");
        assert_eq!(c.text_in((0, 9)), Some(("ré".into(), 0)));
    }

    #[test]
    fn an_accent_clicked_comes_without_a_key() {
        let mut c = at(TEXT, false, true);
        typed(&mut c, press(E, "e"));
        assert_eq!(show(&c.insert("ê", Some((0, 1)))), "+ê-1");
    }

    /// Everything from the replaced letter to the cursor is deleted, and what followed is typed
    /// again.
    #[test]
    fn a_replacement_further_back_keeps_what_follows_it() {
        let mut c = at(TEXT, false, true);
        for (k, s) in [(E, "e"), (0x2D, "n"), (0x2D, "n")] {
            typed(&mut c, press(k, s));
        }
        assert_eq!(show(&c.insert("é", Some((0, 1)))), "+énn-3");
    }

    #[test]
    fn a_terminal_repeats_its_letters() {
        let terminal = TextField::Text {
            kind: FieldKind::Terminal,
            cursor: None,
        };
        let c = at(terminal, false, true);
        assert_eq!(c.way(&press(E, "e")), Way::Raw);
        assert_eq!(at(terminal, true, true).way(&press(E, "e")), Way::Text);
    }

    #[test]
    fn dictation_and_emoji_arrive_without_a_key() {
        let mut c = at(TEXT, false, false);
        assert_eq!(show(&c.insert("👩‍🔬", None)), "+👩‍🔬-0");
        assert_eq!(
            show(&c.insert("one\ntwo\u{7}", None)),
            "+one-0 Tap(36) +two-0"
        );
        let long = "あ".repeat(1500);
        let out = c.insert(&long, None);
        let mut back = String::new();
        for d in &out {
            let Do::Commit { text, .. } = d else {
                panic!("only text")
            };
            assert!(sealedoff_protocol::composed_ok(text));
            back += text;
        }
        assert!(back == long);
    }

    #[test]
    fn leaving_the_field_gives_up_what_was_composed() {
        let mut c = at(TEXT, true, false);
        c.mark("か", (1, 0));
        // Moving the cursor within the field is not leaving it.
        let moved = TextField::Text {
            kind: FieldKind::Plain,
            cursor: Some(sealedoff_protocol::Rect {
                x: 1,
                y: 1,
                w: 1,
                h: 1,
            }),
        };
        assert!(c.set_field(moved).is_empty());
        assert_eq!(show(&c.set_field(TextField::None)), "[|0-0] discard");
        assert!(c.set_field(TextField::None).is_empty());
        c.set_field(TEXT);
        c.mark("か", (1, 0));
        assert_eq!(show(&c.leave()), "[|0-0] discard");
        c.mark("か", (1, 0));
        assert_eq!(show(&c.click()), "+か-0 discard");
        assert_eq!(c.text_in((0, 9)), None, "a click moved the cursor");
    }

    /// No range from AppKit may cause a panic, whether it is outside the text or in the middle of a
    /// character.
    #[test]
    fn any_range_the_mac_names_is_safe() {
        let mut c = at(TEXT, true, true);
        c.insert("a👩é", None);
        for at in [0, 1, 2, 3, 4, 5, usize::MAX] {
            for len in [0, 1, 2, 3, usize::MAX] {
                c.text_in((at, len));
                c.mark("x👩y", (at, len));
                c.selected_range();
                c.insert("", None);
                c.insert("é", Some((at, len)));
            }
        }
    }
}
