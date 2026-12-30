// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Finds the character that a key types, from the keymap the compositor hands out.
//!
//! Only searching for a name by typing it needs this. Shortcuts go by the key itself, whatever it
//! types.
//!
//! Where it fits:
//! - Used by `shell.rs`, which receives the keymap, the modifiers and the keys.
//! - The work is done by libxkbcommon.

use xkbcommon::xkb;

/// How much larger xkb's number for a key is than evdev's.
const XKB: u32 = 8;

/// The keyboard's layout, with the modifiers held now.
pub struct Keymap(xkb::State);

impl Keymap {
    /// Reads a keymap in xkb's text format. Returns `None` for one that cannot be read; typing then
    /// finds nothing.
    pub fn read(text: &[u8]) -> Option<Self> {
        let text = text.split(|b| *b == 0).next()?;
        let map = xkb::Keymap::new_from_string(
            &xkb::Context::new(xkb::CONTEXT_NO_DEFAULT_INCLUDES),
            String::from_utf8(text.to_vec()).ok()?,
            xkb::KEYMAP_FORMAT_TEXT_V1,
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )?;
        Some(Self(xkb::State::new(&map)))
    }

    /// Sets which modifiers are held, latched and locked, and which layout is on, as the compositor
    /// sent them.
    pub fn set(&mut self, depressed: u32, latched: u32, locked: u32, group: u32) {
        self.0.update_mask(depressed, latched, locked, 0, 0, group);
    }

    /// Returns the character that the key types now, or `None` when it types nothing or a control
    /// character.
    pub fn typed(&self, evdev: u32) -> Option<char> {
        let c = char::from_u32(self.0.key_get_utf32((evdev + XKB).into()))?;
        (!c.is_control()).then_some(c)
    }
}
