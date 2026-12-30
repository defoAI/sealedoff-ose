// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Translates the user's keys on the Mac into keys for a Linux app (AP-3).
//!
//! macOS and Linux number the physical keys differently, and their apps expect other shortcuts.
//! This file turns macOS's virtual key codes into Linux's evdev codes, and the Mac's shortcuts into
//! those that Linux apps know. Which character a key types is not decided here: that is the Space's
//! keymap, which follows the Mac's layout (`layout.rs`).
//!
//! What becomes of the Mac's modifier keys:
//! - **Command acts as Ctrl**: ⌘C reaches the app as Ctrl+C, and so do ⌘T, ⌘W, ⌘Z and the others.
//! - **Editing text**: ⌘← and ⌘→ go to the start and the end of the line (Home, End), ⌘↑ and ⌘↓ to
//!   those of the document (Ctrl+Home, Ctrl+End). ⌥← and ⌥→ move by a word and ⌥⌫ deletes one (with
//!   Ctrl). Linux's own Alt+← would mean "back".
//! - **⌘H and ⌘M stay with the Mac**: they hide the app and minimise the window.
//! - **⌘V asks first** ([`HostAction::Paste`]): what was copied last may come from another Space.
//!   Only when the policy allows the paste (PO-1) does the Mac send [`PASTE_CHORD`].
//! - **Option types special characters**, as on a Mac. It is sent as Right Alt, which in xkb's
//!   `mac` layouts chooses a key's third character: ⌥L is @ on a German Mac.
//! - **Shift, Control and Caps Lock** are passed on as they are.
//!
//! How it works:
//! 1. AppKit's events come in as a [`MacKey`], and [`Keyboard::event`] returns what to do as a list
//!    of [`Out`].
//! 2. A key with Command or Option is sent as a whole chord at once: modifier down, key down, key
//!    up, modifier up. AppKit reports no key-up for a key typed with Command, and this way no key
//!    can stay pressed in the Space.
//! 3. When the window loses the keyboard, every key that is still pressed in the Space is released.
//!
//! Where it fits:
//! - `crates/platform-macos/src/windowhost.rs` passes AppKit's events in, and sends the keys to the
//!   Space.
//! - `compose.rs` decides before that whether a key goes to an input method instead.
//! - `layout.rs` uses [`typing_keys`] and [`xkb_from_mac`].

use sealedoff_protocol::evdev::{
    KEY_BACKSPACE, KEY_CAPSLOCK, KEY_DELETE, KEY_END, KEY_HOME, KEY_LEFT, KEY_LEFTCTRL, KEY_RIGHT,
    KEY_RIGHTALT, KEY_V,
};
use std::collections::BTreeSet;

/// An event of the Mac's keyboard. Each holds the macOS key code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacKey {
    Down(u16),
    Up(u16),
    /// A modifier key was pressed or released. AppKit's `flagsChanged:` does not say which, so each
    /// event is taken as a change of that key's state.
    Modifier(u16),
    /// The window lost the keyboard.
    FocusLost,
    /// A key pressed and released at once. It is for a letter that the Mac may still offer accents
    /// for, which must not repeat in the Space meanwhile.
    Tap(u16),
}

/// What to do for an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Out {
    /// Send a key to the Space: its evdev code, and whether it is pressed or released.
    Key(u32, bool),
    /// Do something on the Mac.
    Host(HostAction),
}

/// What the Mac does itself for a shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostAction {
    /// Hide the app.
    Hide,
    /// Minimise the window.
    Minimize,
    /// Ask whether the paste is allowed, and send [`PASTE_CHORD`] if it is.
    Paste,
}

/// The keys that paste in a Linux app, Ctrl+V, for a paste that was allowed.
pub const PASTE_CHORD: [u32; 2] = [KEY_LEFTCTRL, KEY_V];

// The macOS virtual key codes (`kVK_…`) of the modifier keys, left and right.
const CMD_L: u16 = 0x37;
const CMD_R: u16 = 0x36;
const SHIFT_L: u16 = 0x38;
const SHIFT_R: u16 = 0x3C;
const OPT_L: u16 = 0x3A;
const OPT_R: u16 = 0x3D;
const CTRL_L: u16 = 0x3B;
const CTRL_R: u16 = 0x3E;
const CAPS: u16 = 0x39;
const FN: u16 = 0x3F;

// The keys that mean something else while Command or Option is held.
const MAC_H: u16 = 0x04;
const MAC_M: u16 = 0x2E;
const MAC_V: u16 = 0x09;
const MAC_LEFT: u16 = 0x7B;
const MAC_RIGHT: u16 = 0x7C;
const MAC_DOWN: u16 = 0x7D;
const MAC_UP: u16 = 0x7E;
/// The key that deletes to the left, which is Linux's Backspace.
const MAC_DELETE: u16 = 0x33;
const MAC_FORWARD_DELETE: u16 = 0x75;
/// The key at the top left and the key beside the left Shift. On an ISO keyboard (such as a German
/// or British Mac's) macOS reports each of them with the code of the other.
const MAC_ISO_SECTION: u16 = 0x0A;
const MAC_GRAVE: u16 = 0x32;

/// The state of the keyboard: which keys are held, on the Mac and in the Space.
#[derive(Default)]
pub struct Keyboard {
    /// The Mac's modifier keys that are held, by their macOS codes.
    mods: BTreeSet<u16>,
    /// The keys that are pressed in the Space at this moment, by their evdev codes.
    held: BTreeSet<u32>,
    /// The Mac's keys that were already sent as a whole chord. If AppKit does report their key-up,
    /// it is ignored.
    chorded: BTreeSet<u16>,
    /// Whether it is an ISO keyboard, on which [`MAC_ISO_SECTION`] and [`MAC_GRAVE`] change places.
    iso: bool,
}

impl Keyboard {
    /// Returns a keyboard on which no key is held.
    pub fn new() -> Self {
        Self::default()
    }

    /// Says whether the keyboard has the ISO shape, which macOS knows (`KBGetLayoutType`).
    pub fn set_iso(&mut self, iso: bool) {
        self.iso = iso;
    }

    /// Returns the evdev code for the macOS key code `k`, with the two exchanged keys of an ISO
    /// keyboard put right.
    fn code(&self, k: u16) -> Option<u32> {
        let k = match (self.iso, k) {
            (true, MAC_ISO_SECTION) => MAC_GRAVE,
            (true, MAC_GRAVE) => MAC_ISO_SECTION,
            _ => k,
        };
        evdev_from_mac(k)
    }

    /// Returns whether a Command key is held.
    fn command(&self) -> bool {
        self.mods.contains(&CMD_L) || self.mods.contains(&CMD_R)
    }

    /// Returns whether an Option key is held.
    fn option(&self) -> bool {
        self.mods.contains(&OPT_L) || self.mods.contains(&OPT_R)
    }

    /// Takes one event of the Mac's keyboard, and returns the keys for the Space or what the Mac
    /// does itself.
    pub fn event(&mut self, ev: MacKey) -> Vec<Out> {
        let mut out = Vec::new();
        match ev {
            MacKey::Modifier(k) => self.modifier(k, &mut out),
            MacKey::Down(k) => self.down(k, &mut out),
            MacKey::Tap(k) if self.command() || self.option() => self.down(k, &mut out),
            MacKey::Tap(k) => {
                self.chorded.insert(k);
                if let Some(e) = self.code(k) {
                    self.chord(&[e], &mut out);
                }
            }
            MacKey::Up(k) => {
                if self.chorded.remove(&k) {
                    return out;
                }
                if let Some(e) = self.code(k) {
                    self.release(e, &mut out);
                }
            }
            MacKey::FocusLost => {
                for e in std::mem::take(&mut self.held) {
                    out.push(Out::Key(e, false));
                }
                self.mods.clear();
                self.chorded.clear();
            }
        }
        out
    }

    /// Presses the key `e` in the Space, unless it is pressed already.
    fn press(&mut self, e: u32, out: &mut Vec<Out>) {
        if self.held.insert(e) {
            out.push(Out::Key(e, true));
        }
    }

    /// Releases the key `e` in the Space, if it is pressed.
    fn release(&mut self, e: u32, out: &mut Vec<Out>) {
        if self.held.remove(&e) {
            out.push(Out::Key(e, false));
        }
    }

    /// Handles a change of the modifier key `k`.
    fn modifier(&mut self, k: u16, out: &mut Vec<Out>) {
        // The event does not say whether the key went down or up, so it is the opposite of before.
        let down = if self.mods.contains(&k) {
            self.mods.remove(&k);
            false
        } else {
            self.mods.insert(k);
            true
        };
        match k {
            // Command and Option are only sent as part of a chord. Fn means nothing in a Space.
            CMD_L | CMD_R | OPT_L | OPT_R | FN => {}
            // Caps Lock is a switch: AppKit reports each change once, and each is one full press.
            CAPS => {
                self.mods.remove(&CAPS);
                out.push(Out::Key(KEY_CAPSLOCK, true));
                out.push(Out::Key(KEY_CAPSLOCK, false));
            }
            // Shift and Control are held in the Space as long as on the Mac.
            SHIFT_L | SHIFT_R | CTRL_L | CTRL_R => {
                let e = evdev_from_mac(k).expect("modifier has a code");
                if down {
                    self.press(e, out)
                } else {
                    self.release(e, out)
                }
            }
            _ => {}
        }
    }

    /// Presses `keys` in their order and releases them in reverse. A key that is pressed in the
    /// Space already stays pressed.
    fn chord(&mut self, keys: &[u32], out: &mut Vec<Out>) {
        let fresh: Vec<u32> = keys
            .iter()
            .copied()
            .filter(|e| !self.held.contains(e))
            .collect();
        for &e in &fresh {
            out.push(Out::Key(e, true));
        }
        for &e in fresh.iter().rev() {
            out.push(Out::Key(e, false));
        }
    }

    /// Handles the press of the key `k`, which with Command or Option is a shortcut.
    fn down(&mut self, k: u16, out: &mut Vec<Out>) {
        let Some(e) = self.code(k) else {
            return;
        };
        if self.command() {
            self.chorded.insert(k);
            match k {
                MAC_H => out.push(Out::Host(HostAction::Hide)),
                MAC_M => out.push(Out::Host(HostAction::Minimize)),
                MAC_V => out.push(Out::Host(HostAction::Paste)),
                MAC_LEFT => self.chord(&[KEY_HOME], out),
                MAC_RIGHT => self.chord(&[KEY_END], out),
                MAC_UP => self.chord(&[KEY_LEFTCTRL, KEY_HOME], out),
                MAC_DOWN => self.chord(&[KEY_LEFTCTRL, KEY_END], out),
                _ => self.chord(&[KEY_LEFTCTRL, e], out),
            }
        } else if self.option() {
            self.chorded.insert(k);
            match k {
                MAC_LEFT => self.chord(&[KEY_LEFTCTRL, KEY_LEFT], out),
                MAC_RIGHT => self.chord(&[KEY_LEFTCTRL, KEY_RIGHT], out),
                MAC_DELETE => self.chord(&[KEY_LEFTCTRL, KEY_BACKSPACE], out),
                MAC_FORWARD_DELETE => self.chord(&[KEY_LEFTCTRL, KEY_DELETE], out),
                _ => self.chord(&[KEY_RIGHTALT, e], out),
            }
        } else {
            self.press(e, out);
        }
    }
}

/// Returns the Mac's keys that type a character: the macOS code and the evdev code of each. A
/// [`KeyTable`] is read for these keys. Of the keypad only the decimal separator is among them,
/// because its digits are the same in every layout.
///
/// [`KeyTable`]: sealedoff_protocol::HostMsg::KeyTable
pub fn typing_keys(iso: bool) -> Vec<(u16, u8)> {
    let keys = Keyboard {
        iso,
        ..Default::default()
    };
    (0..0x80u16)
        .filter_map(|k| Some((k, u8::try_from(keys.code(k)?).ok()?)))
        .filter(|(_, e)| {
            sealedoff_protocol::keymap::KEY_NAMES
                .iter()
                .any(|(c, _)| c == e)
        })
        .collect()
}

/// Returns the Linux evdev code (`KEY_…`) for a macOS virtual key code (`kVK_…`), or `None` for a
/// key that has none. Both number the physical keys, whatever is printed on them.
pub fn evdev_from_mac(k: u16) -> Option<u32> {
    Some(match k {
        0x00 => 30,
        0x01 => 31,
        0x02 => 32,
        0x03 => 33,
        0x04 => 35,
        0x05 => 34,
        0x06 => 44,
        0x07 => 45,
        0x08 => 46,
        0x09 => 47,
        0x0A => 86, // The extra key of an ISO keyboard, left of Z: KEY_102ND
        0x0B => 48,
        0x0C => 16,
        0x0D => 17,
        0x0E => 18,
        0x0F => 19,
        0x10 => 21,
        0x11 => 20,
        0x12 => 2,
        0x13 => 3,
        0x14 => 4,
        0x15 => 5,
        0x16 => 7,
        0x17 => 6,
        0x18 => 13,
        0x19 => 10,
        0x1A => 8,
        0x1B => 12,
        0x1C => 9,
        0x1D => 11,
        0x1E => 27,
        0x1F => 24,
        0x20 => 22,
        0x21 => 26,
        0x22 => 23,
        0x23 => 25,
        0x24 => 28,
        0x25 => 38,
        0x26 => 36,
        0x27 => 40,
        0x28 => 37,
        0x29 => 39,
        0x2A => 43,
        0x2B => 51,
        0x2C => 53,
        0x2D => 49,
        0x2E => 50,
        0x2F => 52,
        0x30 => 15,
        0x31 => 57,
        0x32 => 41,
        0x33 => 14,
        0x35 => 1,
        CMD_L => 125,
        CMD_R => 126,
        SHIFT_L => 42,
        SHIFT_R => 54,
        CAPS => 58,
        OPT_L => 56,
        OPT_R => 100,
        CTRL_L => 29,
        CTRL_R => 97,
        0x75 => 111,
        0x73 => 102,
        0x77 => 107,
        0x74 => 104,
        0x79 => 109,
        0x7B => 105,
        0x7C => 106,
        0x7D => 108,
        0x7E => 103,
        0x7A => 59,
        0x78 => 60,
        0x63 => 61,
        0x76 => 62,
        0x60 => 63,
        0x61 => 64,
        0x62 => 65,
        0x64 => 66,
        0x65 => 67,
        0x6D => 68,
        0x67 => 87,
        0x6F => 88,
        // The keypad. Its Clear key (0x47) has no code among Linux's first 255.
        0x41 => 83,
        0x43 => 55,
        0x45 => 78,
        0x4B => 98,
        0x4C => 96,
        0x4E => 74,
        0x51 => 117,
        0x52 => 82,
        0x53 => 79,
        0x54 => 80,
        0x55 => 81,
        0x56 => 75,
        0x57 => 76,
        0x58 => 77,
        0x59 => 71,
        0x5B => 72,
        0x5C => 73,
        0x5F => 121, // JIS keypad comma
        0x5D => 124, // JIS ¥: KEY_YEN
        0x5E => 89,  // JIS _: KEY_RO
        _ => return None,
    })
}

/// Returns the Linux (xkb) layout and variant nearest to a layout of the Mac's, by its id
/// (`com.apple.keylayout.German`). `None` if xkb has nothing like it.
///
/// This is the fallback for a Space whose image does not take the layout key by key. By name alone,
/// some layouts differ in what Option types.
pub fn xkb_from_mac(source_id: &str) -> Option<(&'static str, &'static str)> {
    let name = source_id.strip_prefix("com.apple.keylayout.")?;
    Some(match name {
        "US" | "ABC" | "USExtended" | "ABC-Extended" | "ABC-India" | "Australian"
        | "UnicodeHexInput" | "Samoan" | "Tongan" => ("us", "mac"),
        "USInternational-PC" => ("us", "intl"),
        "Dvorak" | "DVORAK-QWERTYCMD" => ("us", "dvorak-mac"),
        "Dvorak-Left" => ("us", "dvorak-l"),
        "Dvorak-Right" => ("us", "dvorak-r"),
        "Colemak" => ("us", "colemak"),
        "Cherokee-Nation" | "Cherokee-QWERTY" => ("us", "chr"),
        "Hawaiian" => ("us", "haw"),
        "British" | "Welsh" => ("gb", "mac"),
        "British-PC" => ("gb", ""),
        "Irish" | "IrishExtended" => ("ie", ""),
        "German" | "ABC-QWERTZ" => ("de", "mac"),
        "Austrian" => ("at", "mac"),
        "SwissGerman" => ("ch", "de_mac"),
        "SwissFrench" => ("ch", "fr_mac"),
        "French" | "French-numerical" | "ABC-AZERTY" => ("fr", "mac"),
        "French-PC" => ("fr", ""),
        "Belgian" => ("be", ""),
        "Dutch" => ("nl", "mac"),
        "Italian-Pro" => ("it", "mac"),
        "Italian" => ("it", "ibm"),
        "Spanish" | "Spanish-ISO" => ("es", ""),
        "Portuguese" => ("pt", "mac"),
        "Brazilian-ABNT2" => ("br", ""),
        "Brazilian" | "Brazilian-Pro" => ("us", "alt-intl"),
        "LatinAmerican" => ("latam", ""),
        "Canadian" => ("ca", "eng"),
        "Canadian-CSA" => ("ca", "multix"),
        "CanadianFrench-PC" => ("ca", ""),
        "Swedish" | "Swedish-Pro" => ("se", "mac"),
        "SwedishSami-PC" => ("se", "smi"),
        "Norwegian" | "NorwegianExtended" => ("no", "mac"),
        "NorwegianSami-PC" | "NorthernSami" | "Sami-PC" => ("no", "smi"),
        "Danish" => ("dk", "mac"),
        "Finnish" | "FinnishExtended" => ("fi", "mac"),
        "FinnishSami-PC" => ("fi", "smi"),
        "Icelandic" => ("is", "mac"),
        "Faroese" => ("fo", ""),
        "Estonian" => ("ee", ""),
        "Latvian" => ("lv", ""),
        "Lithuanian" => ("lt", ""),
        "PolishPro" => ("pl", ""),
        "Polish" => ("pl", "qwertz"),
        "Czech" => ("cz", ""),
        "Czech-QWERTY" => ("cz", "qwerty-mac"),
        "Slovak" => ("sk", ""),
        "Slovak-QWERTY" => ("sk", "qwerty"),
        "Hungarian" => ("hu", ""),
        "Hungarian-QWERTY" => ("hu", "qwerty"),
        "Romanian" | "Romanian-Standard" => ("ro", ""),
        "Croatian" | "Croatian-PC" => ("hr", ""),
        "Slovenian" => ("si", ""),
        "Serbian-Latin" => ("rs", "latin"),
        "Serbian" => ("rs", ""),
        "Macedonian" => ("mk", ""),
        "Bulgarian" => ("bg", ""),
        "Bulgarian-Phonetic" => ("bg", "phonetic"),
        "Albanian" => ("al", ""),
        "Maltese" => ("mt", ""),
        "Turkish-QWERTY" | "Turkish-QWERTY-PC" => ("tr", ""),
        "Turkish" | "Turkish-Standard" => ("tr", "f"),
        "Kurdish-Kurmanji" => ("tr", "ku"),
        "Kurdish-Sorani" => ("iq", "ku_ara"),
        "Azeri" => ("az", ""),
        "Turkmen" => ("tm", ""),
        "Russian" => ("ru", "mac"),
        "RussianWin" => ("ru", ""),
        "Russian-Phonetic" => ("ru", "phonetic"),
        "Ukrainian" => ("ua", "macOS"),
        "Ukrainian-PC" => ("ua", ""),
        "Ukrainian-QWERTY" => ("ua", "phonetic"),
        "Byelorussian" => ("by", ""),
        "Kazakh" => ("kz", ""),
        "Kyrgyz-Cyrillic" => ("kg", ""),
        "Mongolian-Cyrillic" => ("mn", ""),
        "Tajik-Cyrillic" => ("tj", ""),
        "Uzbek-Cyrillic" => ("uz", ""),
        "Georgian-QWERTY" => ("ge", ""),
        "Armenian-HMQWERTY" => ("am", "phonetic"),
        "Armenian-WesternQWERTY" => ("am", "western"),
        "Greek" => ("gr", ""),
        "GreekPolytonic" => ("gr", "polytonic"),
        "Hebrew" | "Hebrew-PC" => ("il", ""),
        "Hebrew-QWERTY" | "Yiddish-QWERTY" => ("il", "phonetic"),
        "Arabic" | "Arabic-NorthAfrica" => ("ara", "mac"),
        "ArabicPC" => ("ara", ""),
        "Arabic-AZERTY" => ("ara", "azerty"),
        "Arabic-QWERTY" => ("ara", "mac-phonetic"),
        "Syriac-Arabic" => ("sy", "syc"),
        "Syriac-QWERTY" => ("sy", "syc_phonetic"),
        "Persian" | "Persian-ISIRI2901" => ("ir", ""),
        "AfghanDari" => ("af", ""),
        "AfghanPashto" => ("af", "ps"),
        "AfghanUzbek" => ("af", "uz"),
        "Urdu" => ("pk", ""),
        "Sindhi" => ("pk", "snd"),
        "Uyghur" => ("cn", "ug"),
        "Jawi-QWERTY" => ("my", "phonetic"),
        "Dhivehi-QWERTY" => ("mv", ""),
        "Devanagari"
        | "Bodo"
        | "Dogri"
        | "Kashmiri-Devanagari"
        | "Konkani"
        | "Maithili"
        | "Nepali-IS16350"
        | "Sanskrit"
        | "Santali-Devanagari"
        | "Sindhi-Devanagari" => ("in", ""),
        "Devanagari-QWERTY" => ("in", "hin-kagapa"),
        "Marathi" => ("in", "marathi"),
        "Nepali" => ("np", ""),
        "Bangla" | "Assamese" | "Manipuri-Bengali" => ("in", "ben"),
        "Bangla-QWERTY" => ("in", "ben-kagapa"),
        "Gujarati" => ("in", "guj"),
        "Gujarati-QWERTY" => ("in", "guj-kagapa"),
        "Gurmukhi" => ("in", "guru"),
        "Gurmukhi-QWERTY" => ("in", "jhelum"),
        "Kannada" => ("in", "kan"),
        "Kannada-QWERTY" => ("in", "kan-kagapa"),
        "Malayalam" => ("in", "mal"),
        "Malayalam-QWERTY" => ("in", "mal_lalitha"),
        "Manipuri-MeeteiMayek" => ("in", "mni"),
        "Oriya" => ("in", "ori"),
        "Oriya-QWERTY" => ("in", "ori-bolnagri"),
        "Santali-OlChiki" => ("in", "sat"),
        "Tamil99" => ("in", "tamilnet"),
        "Telugu" => ("in", "tel"),
        "Telugu-QWERTY" => ("in", "tel-kagapa"),
        "Sinhala" => ("lk", ""),
        "Sinhala-QWERTY" => ("lk", "us"),
        "Thai" => ("th", ""),
        "Thai-PattaChote" => ("th", "pat"),
        "Lao" => ("la", ""),
        "Khmer" => ("kh", ""),
        "Myanmar" | "Myanmar-QWERTY" => ("mm", ""),
        "Dzongkha" => ("bt", ""),
        "TibetanOtaniUS" | "Tibetan-QWERTY" | "Tibetan-Wylie" => ("cn", "tib"),
        "Geez-QWERTY" => ("et", ""),
        "Akan" => ("gh", "akan"),
        "Hausa" => ("ng", "hausa"),
        "Igbo" => ("ng", "igbo"),
        "Yoruba" => ("ng", "yoruba"),
        "Maori" => ("nz", "mao"),
        "Inuktitut-Nattilik" | "Inuktitut-Nunavut" | "Inuktitut-Nutaaq" | "Inuktitut-QWERTY"
        | "InuttitutNunavik" => ("ca", "ike"),
        "Japanese" | "JIS" => ("jp", "mac"),
        "Vietnamese" => ("vn", ""),
        "German-DIN-2137" => ("de", "e1"),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: u16 = 0x00;
    const C: u16 = 0x08;
    const LEFT: u16 = 0x7B;

    /// Returns only the keys in `out`, without what the Mac does itself.
    fn keys(out: &[Out]) -> Vec<(u32, bool)> {
        out.iter()
            .filter_map(|o| match o {
                Out::Key(e, p) => Some((*e, *p)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn common_keys_map_to_evdev() {
        // In this order: A, S, Z, 1, Return, Space, Delete (Backspace), Escape, Tab, left arrow,
        // Command.
        let pairs = [
            (0x00, 30),
            (0x01, 31),
            (0x06, 44),
            (0x12, 2),
            (0x24, 28),
            (0x31, 57),
            (0x33, 14),
            (0x35, 1),
            (0x30, 15),
            (0x7B, 105),
            (0x37, 125),
        ];
        for (mac, ev) in pairs {
            assert_eq!(evdev_from_mac(mac), Some(ev), "mac 0x{mac:02x}");
        }
        assert_eq!(evdev_from_mac(0xFF), None);
    }

    #[test]
    fn no_two_mac_keys_send_the_same_linux_key() {
        let mut seen = std::collections::HashMap::new();
        for k in 0..=0xFFu16 {
            if let Some(e) = evdev_from_mac(k) {
                assert!(
                    seen.insert(e, k).is_none(),
                    "evdev {e} from 0x{k:02x} and 0x{:02x}",
                    seen[&e]
                );
            }
        }
    }

    #[test]
    fn a_plain_key_goes_down_and_up() {
        let mut k = Keyboard::new();
        assert_eq!(keys(&k.event(MacKey::Down(A))), [(30, true)]);
        assert_eq!(keys(&k.event(MacKey::Up(A))), [(30, false)]);
    }

    #[test]
    fn shift_reaches_the_guest_so_capitals_work() {
        let mut k = Keyboard::new();
        assert_eq!(keys(&k.event(MacKey::Modifier(SHIFT_L))), [(42, true)]);
        assert_eq!(keys(&k.event(MacKey::Down(A))), [(30, true)]);
        assert_eq!(keys(&k.event(MacKey::Up(A))), [(30, false)]);
        assert_eq!(keys(&k.event(MacKey::Modifier(SHIFT_L))), [(42, false)]);
    }

    #[test]
    fn command_c_is_ctrl_c_as_one_chord() {
        let mut k = Keyboard::new();
        assert!(k.event(MacKey::Modifier(CMD_L)).is_empty());
        assert_eq!(
            keys(&k.event(MacKey::Down(C))),
            [(29, true), (46, true), (46, false), (29, false)]
        );
        // Whether or not AppKit reports the key-up, nothing more reaches the Space.
        assert!(k.event(MacKey::Up(C)).is_empty());
        assert!(k.event(MacKey::Modifier(CMD_L)).is_empty());
        assert_eq!(keys(&k.event(MacKey::Down(C))), [(46, true)]);
    }

    /// The chord must not release a Ctrl key that the user is holding.
    #[test]
    fn command_with_the_control_key_held_does_not_release_control() {
        let mut k = Keyboard::new();
        k.event(MacKey::Modifier(CTRL_L));
        k.event(MacKey::Modifier(CMD_L));
        assert_eq!(keys(&k.event(MacKey::Down(C))), [(46, true), (46, false)]);
    }

    #[test]
    fn mac_text_editing_becomes_its_linux_equivalent() {
        let mut k = Keyboard::new();
        k.event(MacKey::Modifier(CMD_L));
        assert_eq!(
            keys(&k.event(MacKey::Down(LEFT))),
            [(102, true), (102, false)]
        );
        k.event(MacKey::Modifier(CMD_L));
        k.event(MacKey::Modifier(OPT_L));
        assert_eq!(
            keys(&k.event(MacKey::Down(LEFT))),
            [(29, true), (105, true), (105, false), (29, false)],
            "word left, not Alt+Left (back)"
        );
    }

    #[test]
    fn shift_command_left_selects_to_the_line_start() {
        let mut k = Keyboard::new();
        k.event(MacKey::Modifier(SHIFT_L));
        k.event(MacKey::Modifier(CMD_L));
        assert_eq!(
            keys(&k.event(MacKey::Down(LEFT))),
            [(102, true), (102, false)]
        );
        assert!(k.held.contains(&42), "Shift still held in the guest");
    }

    #[test]
    fn hide_and_minimize_stay_with_the_mac() {
        let mut k = Keyboard::new();
        k.event(MacKey::Modifier(CMD_R));
        assert_eq!(k.event(MacKey::Down(0x04)), [Out::Host(HostAction::Hide)]);
        assert_eq!(
            k.event(MacKey::Down(0x2E)),
            [Out::Host(HostAction::Minimize)]
        );
    }

    /// ⌘V sends nothing to the Space by itself.
    #[test]
    fn command_v_waits_for_the_host() {
        let mut k = Keyboard::new();
        k.event(MacKey::Modifier(CMD_L));
        assert_eq!(k.event(MacKey::Down(0x09)), [Out::Host(HostAction::Paste)]);
        assert!(k.event(MacKey::Up(0x09)).is_empty());
        assert!(k.held.is_empty(), "nothing reached the guest yet");
    }

    #[test]
    fn losing_focus_releases_everything_held() {
        let mut k = Keyboard::new();
        k.event(MacKey::Modifier(SHIFT_L));
        k.event(MacKey::Down(A));
        let mut out = keys(&k.event(MacKey::FocusLost));
        out.sort();
        assert_eq!(out, [(30, false), (42, false)]);
        // When the window has the keyboard again, no modifier is stuck.
        assert_eq!(keys(&k.event(MacKey::Down(C))), [(46, true)]);
    }

    #[test]
    fn option_types_the_third_level_like_a_mac() {
        // ⌥L: Right Alt (level 3) + L, which de(mac) makes @.
        let mut k = Keyboard::new();
        k.event(MacKey::Modifier(OPT_L));
        assert_eq!(
            keys(&k.event(MacKey::Down(0x25))),
            [(100, true), (38, true), (38, false), (100, false)]
        );
        // ⇧⌥ keeps Shift held in the guest: level 4.
        k.event(MacKey::Modifier(SHIFT_L));
        assert_eq!(
            keys(&k.event(MacKey::Down(0x25))),
            [(100, true), (38, true), (38, false), (100, false)]
        );
        assert!(k.held.contains(&42));
    }

    /// On an ISO keyboard each of the two exchanged keys gets the code of the place where it is.
    #[test]
    fn an_iso_keyboard_swaps_its_two_odd_keys_back() {
        let mut ansi = Keyboard::new();
        assert_eq!(keys(&ansi.event(MacKey::Down(0x32))), [(41, true)]);
        let mut iso = Keyboard::new();
        iso.set_iso(true);
        // The key at the top left (^ on a German Mac), then the key left of Z (<).
        assert_eq!(keys(&iso.event(MacKey::Down(0x0A))), [(41, true)]);
        assert_eq!(keys(&iso.event(MacKey::Down(0x32))), [(86, true)]);
        assert_eq!(
            keys(&iso.event(MacKey::Up(0x0A))),
            [(41, false)],
            "released as the key it was pressed as"
        );
    }

    #[test]
    fn mac_input_sources_have_an_xkb_keymap() {
        assert_eq!(xkb_from_mac("com.apple.keylayout.US"), Some(("us", "mac")));
        assert_eq!(xkb_from_mac("com.apple.keylayout.ABC"), Some(("us", "mac")));
        assert_eq!(
            xkb_from_mac("com.apple.keylayout.German"),
            Some(("de", "mac"))
        );
        assert_eq!(
            xkb_from_mac("com.apple.keylayout.SwissGerman"),
            Some(("ch", "de_mac"))
        );
        assert_eq!(xkb_from_mac("com.apple.keylayout.Klingon"), None);
        assert_eq!(xkb_from_mac("com.apple.inputmethod.Kotoeri"), None);
    }

    /// The layouts that macOS brings (`com.apple.keylayout.…`), without those in the two lists
    /// below.
    const LAYOUTS: &[&str] = &[
        "ABC",
        "ABC-AZERTY",
        "ABC-India",
        "ABC-QWERTZ",
        "AfghanDari",
        "AfghanPashto",
        "AfghanUzbek",
        "Akan",
        "Albanian",
        "Arabic",
        "Arabic-AZERTY",
        "Arabic-NorthAfrica",
        "ArabicPC",
        "Arabic-QWERTY",
        "Armenian-HMQWERTY",
        "Armenian-WesternQWERTY",
        "Assamese",
        "Australian",
        "Austrian",
        "Azeri",
        "Bangla",
        "Bangla-QWERTY",
        "Belgian",
        "Bodo",
        "Brazilian",
        "Brazilian-ABNT2",
        "Brazilian-Pro",
        "British",
        "British-PC",
        "Bulgarian",
        "Bulgarian-Phonetic",
        "Byelorussian",
        "Canadian",
        "Canadian-CSA",
        "CanadianFrench-PC",
        "Cherokee-Nation",
        "Cherokee-QWERTY",
        "Colemak",
        "Croatian",
        "Croatian-PC",
        "Czech",
        "Czech-QWERTY",
        "Danish",
        "Devanagari",
        "Devanagari-QWERTY",
        "Dhivehi-QWERTY",
        "Dogri",
        "Dutch",
        "Dvorak",
        "Dvorak-Left",
        "DVORAK-QWERTYCMD",
        "Dvorak-Right",
        "Dzongkha",
        "Estonian",
        "Faroese",
        "Finnish",
        "FinnishExtended",
        "FinnishSami-PC",
        "French",
        "French-numerical",
        "French-PC",
        "Geez-QWERTY",
        "Georgian-QWERTY",
        "German",
        "German-DIN-2137",
        "Greek",
        "GreekPolytonic",
        "Gujarati",
        "Gujarati-QWERTY",
        "Gurmukhi",
        "Gurmukhi-QWERTY",
        "Hausa",
        "Hawaiian",
        "Hebrew",
        "Hebrew-PC",
        "Hebrew-QWERTY",
        "Hungarian",
        "Hungarian-QWERTY",
        "Icelandic",
        "Igbo",
        "Inuktitut-Nattilik",
        "Inuktitut-Nunavut",
        "Inuktitut-Nutaaq",
        "Inuktitut-QWERTY",
        "InuttitutNunavik",
        "Irish",
        "IrishExtended",
        "Italian",
        "Italian-Pro",
        "Jawi-QWERTY",
        "Kannada",
        "Kannada-QWERTY",
        "Kashmiri-Devanagari",
        "Kazakh",
        "Khmer",
        "Konkani",
        "Kurdish-Kurmanji",
        "Kurdish-Sorani",
        "Kyrgyz-Cyrillic",
        "Lao",
        "LatinAmerican",
        "Latvian",
        "Lithuanian",
        "Macedonian",
        "Maithili",
        "Malayalam",
        "Malayalam-QWERTY",
        "Maltese",
        "Manipuri-Bengali",
        "Manipuri-MeeteiMayek",
        "Maori",
        "Marathi",
        "Mongolian-Cyrillic",
        "Myanmar",
        "Myanmar-QWERTY",
        "Nepali",
        "Nepali-IS16350",
        "NorthernSami",
        "Norwegian",
        "NorwegianExtended",
        "NorwegianSami-PC",
        "Oriya",
        "Oriya-QWERTY",
        "Persian",
        "Persian-ISIRI2901",
        "Polish",
        "PolishPro",
        "Portuguese",
        "Romanian",
        "Romanian-Standard",
        "Russian",
        "Russian-Phonetic",
        "RussianWin",
        "Sami-PC",
        "Samoan",
        "Sanskrit",
        "Santali-Devanagari",
        "Santali-OlChiki",
        "Serbian",
        "Serbian-Latin",
        "Sindhi",
        "Sindhi-Devanagari",
        "Sinhala",
        "Sinhala-QWERTY",
        "Slovak",
        "Slovak-QWERTY",
        "Slovenian",
        "Spanish",
        "Spanish-ISO",
        "Swedish",
        "Swedish-Pro",
        "SwedishSami-PC",
        "SwissFrench",
        "SwissGerman",
        "Syriac-Arabic",
        "Syriac-QWERTY",
        "Tajik-Cyrillic",
        "Tamil99",
        "Telugu",
        "Telugu-QWERTY",
        "Thai",
        "Thai-PattaChote",
        "TibetanOtaniUS",
        "Tibetan-QWERTY",
        "Tibetan-Wylie",
        "Tongan",
        "Turkish",
        "Turkish-QWERTY",
        "Turkish-QWERTY-PC",
        "Turkish-Standard",
        "Turkmen",
        "Ukrainian",
        "Ukrainian-PC",
        "Ukrainian-QWERTY",
        "UnicodeHexInput",
        "Urdu",
        "US",
        "USExtended",
        "USInternational-PC",
        "Uyghur",
        "Uzbek-Cyrillic",
        "Vietnamese",
        "Welsh",
        "Yiddish-QWERTY",
        "Yoruba",
    ];

    /// Layouts for which xkb has nothing. A Space gets them key by key; one with an older image
    /// can't type them.
    const NOT_IN_XKB: &[&str] = &[
        "Adlam-QWERTY",
        "Hanifi-Rohingya-QWERTY",
        "Persian-QWERTY",
        "Anjal",
        "Apache",
        "Chickasaw",
        "Choctaw",
        "Navajo",
    ];

    /// Parts of Apple's input methods, which are never chosen as a layout. The Mac's Latin layout
    /// stands for them.
    const OF_INPUT_METHODS: &[&str] = &[
        "2SetHangul",
        "390Hangul",
        "3SetHangul",
        "GJCRomaja",
        "HNCRomaja",
        "KANA",
        "CangjieKeyboard",
        "PinyinKeyboard",
        "TraditionalPinyinKeyboard",
        "WubihuaKeyboard",
        "TraditionalWubihuaKeyboard",
        "ZhuyinBopomofo",
        "ZhuyinEten",
        "Transliteration-bn",
        "Transliteration-gu",
        "Transliteration-hi",
        "Transliteration-kn",
        "Transliteration-ml",
        "Transliteration-mr",
        "Transliteration-pa",
        "Transliteration-ta",
        "Transliteration-te",
        "Transliteration-ur",
    ];

    /// Every layout of macOS leads to a layout that is in xkb's own list (`xkb-layouts.txt`).
    #[test]
    fn every_layout_macos_ships_has_a_keymap_that_exists() {
        let known: std::collections::HashSet<&str> = include_str!("xkb-layouts.txt")
            .lines()
            .filter(|l| !l.starts_with('#'))
            .collect();
        for name in LAYOUTS {
            let (layout, variant) = xkb_from_mac(&format!("com.apple.keylayout.{name}"))
                .unwrap_or_else(|| panic!("{name} has no keymap"));
            let pair = format!("{layout} {variant}");
            assert!(known.contains(pair.trim()), "{name}: {pair}");
        }
        for name in NOT_IN_XKB.iter().chain(OF_INPUT_METHODS) {
            let id = format!("com.apple.keylayout.{name}");
            assert_eq!(xkb_from_mac(&id), None, "{name}");
        }
        assert_eq!(
            LAYOUTS.len() + NOT_IN_XKB.len() + OF_INPUT_METHODS.len(),
            216
        );
    }

    /// The keys that are read are exactly those that the protocol's table has, on both shapes of
    /// keyboard.
    #[test]
    fn every_key_that_types_is_read_from_the_mac() {
        for iso in [false, true] {
            let mut codes: Vec<u8> = typing_keys(iso).iter().map(|k| k.1).collect();
            codes.sort();
            let mut all: Vec<u8> = sealedoff_protocol::keymap::KEY_NAMES
                .iter()
                .map(|k| k.0)
                .collect();
            all.sort();
            assert_eq!(codes, all);
        }
        assert!(typing_keys(true).contains(&(0x0A, 41)));
        assert!(typing_keys(false).contains(&(0x32, 41)));
    }

    #[test]
    fn a_tap_leaves_nothing_held() {
        let mut k = Keyboard::new();
        k.event(MacKey::Modifier(SHIFT_L));
        assert_eq!(keys(&k.event(MacKey::Tap(A))), [(30, true), (30, false)]);
        assert!(k.event(MacKey::Up(A)).is_empty());
        assert!(k.held.contains(&42), "Shift is still held");
    }

    #[test]
    fn caps_lock_is_one_press_per_change() {
        let mut k = Keyboard::new();
        for _ in 0..2 {
            assert_eq!(
                keys(&k.event(MacKey::Modifier(CAPS))),
                [(58, true), (58, false)]
            );
        }
    }
}
