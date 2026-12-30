// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The Mac's keyboard layout, and what a Space is told of it.
//!
//! A Space should type what is printed on the user's keys. The best way is to read from the layout
//! what each key types and send that as a table, which works for any layout, even one that the user
//! made. A Space with an older image does not take the table. It gets the name of the nearest
//! layout that Linux knows. If neither is possible, the Space types with the US layout, and
//! [`Layout::unknown`] says so, so that the user can be told.
//!
//! How it works:
//! 1. [`Layout::new`] reads every key in each state of [`STATES`], with a function that the Mac's
//!    side passes in.
//! 2. [`Layout::messages`] returns what to send to a Space.
//!
//! Where it fits:
//! - `crates/platform-macos/src/typing.rs` reads the layout from the Mac, whenever it changes.
//! - `crates/desktop-macos/src/typing.rs` sends the messages, and shows the user the notice for an
//!   unknown layout.
//! - Which keys are read, and the names of Linux's layouts, are in `keys.rs`.

use crate::keys::{typing_keys, xkb_from_mac};
use sealedoff_protocol::keymap::{key_table_ok, KeyChars, Typed, LEVELS, MAX_KEY_TEXT};
use sealedoff_protocol::HostMsg;

/// The modifier keys held in each of the [`LEVELS`], as macOS's `UCKeyTranslate` takes them:
/// Command is 1, Shift 2, Caps Lock 4 and Option 8.
pub const STATES: [u8; LEVELS] = [0, 2, 8, 10, 4, 6, 1, 3];

/// The layout that a Space types with if the Mac's is not known.
pub const INSTEAD: &str = "com.apple.keylayout.US";

/// A keyboard layout as it was read from the Mac.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Layout {
    /// macOS's id, such as `com.apple.keylayout.German`. Empty until the Mac has been asked.
    pub id: String,
    /// Its name in the Mac's own menu, in the Mac's language.
    pub name: String,
    /// The Mac's name for the layout [`INSTEAD`].
    pub instead: String,
    /// Whether the keyboard has the ISO shape, with an extra key left of Z.
    pub iso: bool,
    /// What each key types. Empty if the Mac does not give it.
    keys: Vec<KeyChars>,
}

impl Layout {
    /// Reads a layout. `read` returns what a key (its macOS code) types in a state (an index into
    /// [`STATES`]), and whether that is the accent of a dead key. `None` means that the Mac does
    /// not give this layout's keys.
    pub fn new(
        id: &str,
        iso: bool,
        read: Option<&mut dyn FnMut(u16, usize) -> (String, bool)>,
    ) -> Layout {
        let keys = read.map_or_else(Vec::new, |read| {
            typing_keys(iso)
                .into_iter()
                .map(|(mac, code)| KeyChars {
                    code,
                    levels: std::array::from_fn(|i| {
                        let (text, dead) = read(mac, i);
                        typed(&text, dead)
                    }),
                })
                .collect()
        });
        // A table that the protocol would refuse, or in which no key types anything, is left out.
        let types = |k: &KeyChars| k.levels.iter().any(|t| *t != Typed::Nothing);
        Layout {
            id: id.into(),
            iso,
            keys: if key_table_ok(&keys) && keys.iter().any(types) {
                keys
            } else {
                Vec::new()
            },
            ..Default::default()
        }
    }

    /// Returns the nearest Linux (xkb) layout and variant by name, or the Mac's US layout if none
    /// is near.
    pub fn named(&self) -> (&'static str, &'static str) {
        xkb_from_mac(&self.id).unwrap_or(("us", "mac"))
    }

    /// Returns the messages that tell a Space of this layout. `takes_keys` says whether the Space's
    /// image takes the table of keys.
    pub fn messages(&self, takes_keys: bool) -> Vec<HostMsg> {
        let (layout, variant) = self.named();
        let mut out = vec![HostMsg::Keymap {
            layout: layout.into(),
            variant: variant.into(),
        }];
        if takes_keys && !self.keys.is_empty() {
            out.push(HostMsg::KeyTable {
                keys: self.keys.clone(),
            });
        }
        out
    }

    /// Returns whether a Space types with [`INSTEAD`] because it can't have this layout.
    /// `takes_keys` is as for [`messages`](Self::messages).
    pub fn unknown(&self, takes_keys: bool) -> bool {
        !self.id.is_empty()
            && xkb_from_mac(&self.id).is_none()
            && !(takes_keys && !self.keys.is_empty())
    }
}

/// Returns what a key types as the protocol's [`Typed`]: nothing for a control character or for a
/// text that is too long.
fn typed(text: &str, dead: bool) -> Typed {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        _ if text.chars().any(char::is_control) => Typed::Nothing,
        (None, _) => Typed::Nothing,
        (Some(c), None) if dead => Typed::Dead(c),
        (Some(c), None) => Typed::Char(c),
        _ if text.chars().count() > MAX_KEY_TEXT => Typed::Nothing,
        _ => Typed::Text(text.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sealedoff_protocol::Validate;

    /// Stands in for the Mac's layout, with a letter, a dead key, a key of two characters, a
    /// control character and a text that is too long.
    fn read(mac: u16, state: usize) -> (String, bool) {
        match (mac, state) {
            (0x00, 0) => ("ш".into(), false),
            (0x00, 1) => ("Ш".into(), false),
            (0x01, 0) => ("´".into(), true),
            (0x02, 0) => ("لا".into(), false),
            (0x03, 0) => ("\u{1b}".into(), false),
            (0x05, 0) => ("a".repeat(9), false),
            _ => (String::new(), false),
        }
    }

    /// A layout that the user made reaches the Space key by key.
    #[test]
    fn a_layout_of_its_owner_s_types_the_same_in_a_space() {
        let l = Layout::new("org.example.keylayout.mine", false, Some(&mut read));
        let said = l.messages(true);
        assert!(matches!(&said[0], HostMsg::Keymap { layout, .. } if layout == "us"));
        let HostMsg::KeyTable { keys } = &said[1] else {
            panic!("no keys")
        };
        assert!(said[1].validate().is_ok());
        let of = |code| &keys.iter().find(|k| k.code == code).unwrap().levels;
        assert_eq!(of(30)[0], Typed::Char('ш'));
        assert_eq!(of(30)[1], Typed::Char('Ш'));
        assert_eq!(of(31)[0], Typed::Dead('´'));
        assert_eq!(of(32)[0], Typed::Text("لا".into()));
        assert_eq!(of(33)[0], Typed::Nothing);
        assert_eq!(of(34)[0], Typed::Nothing);
        assert!(!l.unknown(true));
    }

    /// `unknown` is true exactly when a Space must type with the US layout instead.
    #[test]
    fn what_cannot_be_matched_is_said() {
        // An older image takes only a name, and there is none for this layout.
        let mine = Layout::new("org.example.keylayout.mine", false, Some(&mut read));
        assert_eq!(mine.messages(false).len(), 1);
        assert!(mine.unknown(false));
        // The Mac gives no keys, or keys that type nothing.
        let unread = Layout::new("org.example.keylayout.mine", false, None);
        assert!(unread.unknown(true));
        let silent = Layout::new(
            "org.example.keylayout.mine",
            false,
            Some(&mut |_, _| (String::new(), false)),
        );
        assert!(silent.unknown(true));
        // A layout that Linux knows by name.
        let german = Layout::new("com.apple.keylayout.German", true, None);
        assert_eq!(german.named(), ("de", "mac"));
        assert!(!german.unknown(false));
        // Before the Mac has been asked there is nothing to report.
        assert!(!Layout::default().unknown(true));
    }

    #[test]
    fn the_states_are_the_ones_the_levels_name() {
        // In the order of `LEVELS`: plain, Shift, Option, Shift-Option, Caps Lock, Shift with Caps
        // Lock, Command, Shift-Command.
        let (command, shift, caps, option) = (1, 2, 4, 8);
        assert_eq!(
            STATES,
            [
                0,
                shift,
                option,
                shift | option,
                caps,
                shift | caps,
                command,
                shift | command
            ]
        );
    }
}
