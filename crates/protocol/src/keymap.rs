// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Carries the Mac's keyboard layout to a Space, key by key, so that every layout types the same
//! there.
//!
//! Linux knows many layouts by name, but not all that a Mac has, and none that a user made. So the
//! Mac reads what each key types in each state of the keyboard, and sends that ([`KeyChars`]). Only
//! characters cross, never the text of a keymap: the Space has nothing to parse, and nothing sent
//! can name a file or an action.
//!
//! How it works:
//! 1. The Mac reads its layout and sends it as `HostMsg::KeyTable`, checked by [`key_table_ok`].
//! 2. The compositor turns the table into a keymap for xkb, the library that gives keys their
//!    meaning on Linux ([`xkb_keymap`]).
//! 3. xkb gives one character for a key. Where a key types more than one, the keymap has a stand-in
//!    ([`TEXT_MARK`]), and the compositor types the text in its place.
//!
//! Where it fits:
//! - `crates/window-core/src/layout.rs` makes the table on the Mac.
//! - `crates/guest-compositor/src/compositor/input.rs` uses the keymap in a Space.

use serde::{Deserialize, Serialize};

/// How many states of the keyboard a key is read in. In their order: plain, Shift, Option, Shift
/// and Option, Caps Lock, Shift with Caps Lock, Command, Shift and Command.
pub const LEVELS: usize = 8;
/// The most characters that one key types at once, as Arabic's lam-alef or a Devanagari cluster.
pub const MAX_KEY_TEXT: usize = 8;
/// The most keys in one table: every key of [`KEY_NAMES`], once.
pub const MAX_TABLE_KEYS: usize = KEY_NAMES.len();

/// What a key types in one state of the keyboard.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Typed {
    #[default]
    Nothing,
    Char(char),
    /// An accent that waits for the letter after it (a dead key). The character is the accent as it
    /// looks alone.
    Dead(char),
    /// More than one character.
    Text(String),
}

/// What one key types in every state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyChars {
    /// Linux's number for the key.
    pub code: u8,
    /// What it types in each state, in the order given at [`LEVELS`].
    pub levels: [Typed; LEVELS],
}

/// The keys that type something: Linux's number for each, and its name in xkb.
pub const KEY_NAMES: [(u8, &str); 52] = [
    (2, "AE01"),
    (3, "AE02"),
    (4, "AE03"),
    (5, "AE04"),
    (6, "AE05"),
    (7, "AE06"),
    (8, "AE07"),
    (9, "AE08"),
    (10, "AE09"),
    (11, "AE10"),
    (12, "AE11"),
    (13, "AE12"),
    (16, "AD01"),
    (17, "AD02"),
    (18, "AD03"),
    (19, "AD04"),
    (20, "AD05"),
    (21, "AD06"),
    (22, "AD07"),
    (23, "AD08"),
    (24, "AD09"),
    (25, "AD10"),
    (26, "AD11"),
    (27, "AD12"),
    (30, "AC01"),
    (31, "AC02"),
    (32, "AC03"),
    (33, "AC04"),
    (34, "AC05"),
    (35, "AC06"),
    (36, "AC07"),
    (37, "AC08"),
    (38, "AC09"),
    (39, "AC10"),
    (40, "AC11"),
    (41, "TLDE"),
    (43, "BKSL"),
    (44, "AB01"),
    (45, "AB02"),
    (46, "AB03"),
    (47, "AB04"),
    (48, "AB05"),
    (49, "AB06"),
    (50, "AB07"),
    (51, "AB08"),
    (52, "AB09"),
    (53, "AB10"),
    (57, "SPCE"),
    (83, "KPDL"),
    (86, "LSGT"),
    (89, "AB11"),
    (124, "AE13"),
];

/// Returns xkb's name for the key with the number `code`, if it is one that types.
fn name_of(code: u8) -> Option<&'static str> {
    KEY_NAMES.iter().find(|(c, _)| *c == code).map(|(_, n)| *n)
}

impl Typed {
    /// Returns whether a key could have typed this: no control character, and 2 to [`MAX_KEY_TEXT`]
    /// characters where it is a text.
    fn ok(&self) -> bool {
        match self {
            Typed::Nothing => true,
            Typed::Char(c) | Typed::Dead(c) => !c.is_control(),
            Typed::Text(s) => {
                (2..=MAX_KEY_TEXT).contains(&s.chars().count()) && !s.chars().any(char::is_control)
            }
        }
    }
}

/// Returns whether `keys` is a table that a compositor may use: it has at least one key, each types
/// something on a keyboard and comes once, and each value passes [`Typed::ok`].
pub fn key_table_ok(keys: &[KeyChars]) -> bool {
    let mut seen = std::collections::BTreeSet::new();
    !keys.is_empty()
        && keys.len() <= MAX_TABLE_KEYS
        && keys.iter().all(|k| {
            name_of(k.code).is_some() && seen.insert(k.code) && k.levels.iter().all(Typed::ok)
        })
}

/// Returns xkb's name for a dead key, from the accent as a Mac shows it alone. For `None` the
/// accent itself is typed.
fn dead_name(accent: char) -> Option<&'static str> {
    Some(match accent {
        '\u{00B4}' | '\u{0384}' | '\u{0301}' | '\u{02CA}' | '\'' => "dead_acute",
        '`' | '\u{0300}' | '\u{02CB}' => "dead_grave",
        '^' | '\u{02C6}' | '\u{0302}' => "dead_circumflex",
        '~' | '\u{02DC}' | '\u{0303}' => "dead_tilde",
        '\u{00A8}' | '\u{0308}' => "dead_diaeresis",
        '\u{02DA}' | '\u{00B0}' | '\u{030A}' => "dead_abovering",
        '\u{00B8}' | '\u{0327}' => "dead_cedilla",
        '\u{02DB}' | '\u{0328}' => "dead_ogonek",
        '\u{02C7}' | '\u{030C}' => "dead_caron",
        '\u{02D8}' | '\u{0306}' => "dead_breve",
        '\u{00AF}' | '\u{02C9}' | '\u{0304}' => "dead_macron",
        '\u{02D9}' | '\u{0307}' => "dead_abovedot",
        '\u{02DD}' | '\u{030B}' => "dead_doubleacute",
        '\u{0323}' => "dead_belowdot",
        '\u{0309}' => "dead_hook",
        '\u{031B}' => "dead_horn",
        '\u{0326}' => "dead_belowcomma",
        '\u{0345}' | '\u{037A}' => "dead_iota",
        '\u{1FBF}' | '\u{0313}' => "dead_psili",
        '\u{1FFE}' | '\u{0314}' => "dead_dasia",
        _ => return None,
    })
}

/// The first of the private characters that stand for a [`Typed::Text`] in the keymap. When the
/// compositor sees one, it types the text instead.
pub const TEXT_MARK: u32 = 0xE000;

/// Which level of a key each combination of modifiers selects, without Control. xkb counts the
/// levels from 1.
const PLAIN_MAPS: &str = "\
    map[Shift] = 2; map[LevelThree] = 3; map[Shift+LevelThree] = 4; \
    map[Lock] = 5; map[Shift+Lock] = 6; \
    map[Lock+LevelThree] = 3; map[Shift+Lock+LevelThree] = 4;";

/// The same with Control held.
///
/// Command arrives in a Space as Control (AP-3), and a Mac's shortcuts go by the letters that
/// Command gives. So Control selects those. `preserve` keeps Control visible to the app.
const COMMAND_MAPS: &str = "\
    map[Control] = 7; preserve[Control] = Control; \
    map[Shift+Control] = 8; preserve[Shift+Control] = Control; \
    map[Lock+Control] = 7; preserve[Lock+Control] = Control; \
    map[Shift+Lock+Control] = 8; preserve[Shift+Lock+Control] = Control; \
    map[LevelThree+Control] = 3; preserve[LevelThree+Control] = Control; \
    map[Shift+LevelThree+Control] = 4; preserve[Shift+LevelThree+Control] = Control; \
    map[Lock+LevelThree+Control] = 3; preserve[Lock+LevelThree+Control] = Control; \
    map[Shift+Lock+LevelThree+Control] = 4; preserve[Shift+Lock+LevelThree+Control] = Control;";

/// Returns the lines for the keypad. It always types digits, because a Mac has no Num Lock.
fn keypad() -> String {
    (0..10)
        .map(|n| (format!("KP{n}"), format!("KP_{n}")))
        .chain([("KPDL".into(), "KP_Decimal".into())])
        .map(|(key, sym)| {
            format!(
                "  replace key <{key}> {{ type[Group1] = \"ONE_LEVEL\", symbols[Group1] = [ {sym} ] }};\n"
            )
        })
        .collect()
}

/// Returns the keymap for `keys` as xkb's text, and the texts that its stand-ins are for: the first
/// belongs to [`TEXT_MARK`], the next to the character after it.
///
/// `keysym` returns xkb's number for a character. It is xkb's own function (`utf32_to_keysym`),
/// because accents are composed with the older numbers for Greek and Cyrillic letters. A key that
/// is not in `keys` keeps its usual meaning.
pub fn xkb_keymap(keys: &[KeyChars], keysym: &dyn Fn(char) -> u32) -> (String, Vec<String>) {
    let mut texts: Vec<String> = Vec::new();
    let mut symbols = String::new();
    for k in keys {
        let Some(name) = name_of(k.code) else {
            continue;
        };
        let mut levels = k.levels.clone();
        // On a Mac, Command with Shift gives the small letter; apps on Linux expect the capital.
        let command = matches!(levels[6], Typed::Char(_)) && levels[6] != levels[0];
        if command {
            if let Typed::Char(c) = levels[6] {
                let mut up = c.to_uppercase();
                if let (true, Some(u), None) = (c.is_alphabetic(), up.next(), up.next()) {
                    levels[7] = Typed::Char(u);
                }
            }
        }
        // A key that Command does not change needs only the first six levels.
        let shown = if command { LEVELS } else { 6 };
        // A text gets the next free stand-in, or the one it already has.
        let mut mark = |s: String| {
            let i = texts.iter().position(|t| *t == s).unwrap_or_else(|| {
                texts.push(s);
                texts.len() - 1
            });
            format!("0x{:x}", 0x0100_0000 + TEXT_MARK + i as u32)
        };
        // Write what the key types in each state.
        let row: Vec<String> = levels[..shown]
            .iter()
            .map(|t| match t {
                Typed::Nothing => "NoSymbol".into(),
                Typed::Char(c) if !(TEXT_MARK..TEXT_MARK + 0x400).contains(&(*c as u32)) => {
                    format!("0x{:x}", keysym(*c))
                }
                Typed::Dead(c) => match dead_name(*c) {
                    Some(n) => n.into(),
                    None => format!("0x{:x}", keysym(*c)),
                },
                // A character of the layout that is itself one of the stand-ins is typed as a text;
                // otherwise it would stand for another text.
                Typed::Char(c) => mark(c.to_string()),
                Typed::Text(s) => mark(s.clone()),
            })
            .collect();
        let kind = if command {
            "SEALEDOFF_COMMAND"
        } else {
            "SEALEDOFF"
        };
        symbols += &format!(
            "  replace key <{name}> {{ type[Group1] = \"{kind}\", symbols[Group1] = [ {} ] }};\n",
            row.join(", ")
        );
    }
    // Put the keys into a complete keymap, with the two types of key that select the levels.
    let text = format!(
        "xkb_keymap {{\n\
         xkb_keycodes {{ include \"evdev+aliases(qwerty)\" }};\n\
         xkb_types {{ include \"complete\"\n\
         \x20 virtual_modifiers LevelThree;\n\
         \x20 type \"SEALEDOFF\" {{ modifiers = Shift+Lock+LevelThree; {PLAIN_MAPS} }};\n\
         \x20 type \"SEALEDOFF_COMMAND\" {{ modifiers = Shift+Lock+LevelThree+Control; {PLAIN_MAPS} {COMMAND_MAPS} }};\n\
         }};\n\
         xkb_compatibility {{ include \"complete\" }};\n\
         xkb_symbols {{ include \"pc+us+inet(evdev)+level3(ralt_switch)\"\n\
         \x20 name[Group1] = \"Mac\";\n\
         {}{symbols}}};\n\
         }};\n",
        keypad()
    );
    (text, texts)
}
