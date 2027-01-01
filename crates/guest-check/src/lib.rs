// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Says what the check app does for each key, for the app itself and for the tests on the Mac that
//! use it.
//!
//! The check app is a window in a test Space that shows what reached it. It proves nothing by
//! itself: a test does something to it, or has it do something, and looks at what came of that.
//!
//! The first three pixels of the window are its answers. Pixel 0 counts the keys and clicks it
//! received. Pixels 1 and 2 hold the length and the hash of a text, or two other numbers, as told
//! at each key.
//!
//! How it works:
//! - Any key, and a click other than a right-click, counts. So a test sees that input reaches the
//!   window it is for, and no other.
//! - Ctrl+C copies [`CHECK_TEXT`], and Ctrl+V reports the text that was pasted: a text crosses
//!   whole where the policy allows it, and not at all where it does not.
//! - `n` and `a` make the next copy one of many lines, or of many scripts: what the question on the
//!   Mac shows of them, and that they arrive unchanged.
//! - `h` makes the app copy without being asked, now and after each Ctrl+C: only what the user
//!   copied is taken, once.
//! - `f` and `l` open a file or a link "In a throwaway": a new Space gets it, and this one learns
//!   nothing about that.
//! - `s` and `m` send a file as a copy or as a move: it arrives whole, and a moved file is deleted
//!   here only when it is there.
//! - `d`, `b` and `u` send a folder, a file of 32 MB, and files with names in several scripts: all
//!   of it arrives under its names, or, if the sending is stopped, none of it.
//! - `r`, `w` and `i` report what arrived in this Space, what is left of its own file, and how many
//!   of the named files arrived whole: the other side of the sends.
//! - `e` reports the language the app was started in: a Space tells its apps the language chosen
//!   for it.
//! - `y`, `k` and `j` play a tone, use the microphone, and report how loud it is: sound is heard,
//!   and the microphone hears, only while that is allowed.
//! - A right-click opens a menu, and another on that menu opens a second one: menus stay inside
//!   their window.
//!
//! Where it fits:
//! - `client.rs` is the app's window, and `tone.rs` its sound; `main.rs` starts it.
//! - The tests are the app's journeys (the Mac app's journeys with `crates/host/src/journeys/`) and the
//!   developer's CLI (`crates/cli/src/desktop.rs`).
//! - Whether a Space reaches what it must not is tested elsewhere: its network by
//!   `crates/guest-agent/src/probe.rs`, and another Space's disk by `scripts/g1-escape-test.sh`.

#![forbid(unsafe_code)]

use sealedoff_protocol::guest::AGENT;

/// The text that Ctrl+C copies. A test checks that a paste elsewhere received exactly this.
pub const CHECK_TEXT: &str = "SealedOff check: copied text crossed intact";

/// A text of more lines than the copy panel shows at once, with a line break at the end.
pub const CHECK_LINES: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight\nnine\n";
/// Makes the next Ctrl+C copy [`CHECK_LINES`].
pub const KEY_LINES: CheckKey = CheckKey {
    letter: 'n',
    code: 49,
};

/// A text that mixes scripts of both directions in one line, and has a joined emoji, a flag, and an
/// accented letter both as one character and as two.
pub const CHECK_SCRIPTS: &str =
    "日本語のデータ と 한국어\nنصّ عربي (123) with English\n👩\u{200d}🚀 🇯🇵 é e\u{301}\n";
/// Makes the next Ctrl+C copy [`CHECK_SCRIPTS`].
pub const KEY_SCRIPTS: CheckKey = CheckKey {
    letter: 'a',
    code: 30,
};
/// The files with names in several scripts that [`KEY_SEND_NAMED`] sends: the name and the text of
/// each.
pub const NAMED_FILES: &[(&str, &str)] = &[
    ("データ sealedoff-names.txt", "日本語\n"),
    ("ملفّ sealedoff-names.txt", "عربي\n"),
    ("👩\u{200d}🚀 é sealedoff-names.txt", "👩\u{200d}🚀\n"),
];
/// Writes [`NAMED_FILES`] in the home and sends them together, as copies.
pub const KEY_SEND_NAMED: CheckKey = CheckKey {
    letter: 'u',
    code: 22,
};
/// Puts in pixel 1 how many of [`NAMED_FILES`] have arrived from another Space whole and under
/// their own names, and in pixel 2 how many have arrived with other bytes.
pub const KEY_READ_NAMED: CheckKey = CheckKey {
    letter: 'i',
    code: 23,
};
/// Puts the length and the hash of the language the app was started in into pixels 1 and 2. The
/// language is `ja` for `ja_JP.UTF-8`.
pub const KEY_LANGUAGE: CheckKey = CheckKey {
    letter: 'e',
    code: 18,
};

/// Plays a tone too quiet to hear, for [`TONE_SECONDS`].
pub const KEY_TONE: CheckKey = CheckKey {
    letter: 'y',
    code: 21,
};
/// How long the tone plays.
pub const TONE_SECONDS: u32 = 20;
/// Starts using the microphone, or stops it.
pub const KEY_HEAR: CheckKey = CheckKey {
    letter: 'k',
    code: 37,
};
/// Puts the loudest sample since the last time, 0 to 32768, in pixel 1, and in pixel 2 whether the
/// microphone is in use, 1 or 0.
pub const KEY_HEARD: CheckKey = CheckKey {
    letter: 'j',
    code: 36,
};

/// The file that the check app writes for its keys `f`, `s` and `m`.
pub const CHECK_FILE: &str = "/home/user/sealedoff-check.txt";
/// The text of [`CHECK_FILE`].
pub const CHECK_FILE_TEXT: &str = "SealedOff check file\n";
/// The link that [`KEY_OPEN_LINK`] opens in a throwaway.
pub const CHECK_LINK: &str = "https://example.com/";
/// The program that opens something in a throwaway or sends it, in every Space: the agent.
pub const OPENER: &str = AGENT;

/// A key the check app acts on when Ctrl is not held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckKey {
    /// The letter that a test types on the Mac.
    pub letter: char,
    /// Linux's number for the same key, which the app receives.
    pub code: u32,
}

/// Writes [`CHECK_FILE`] and opens it in a throwaway.
pub const KEY_OPEN_FILE: CheckKey = CheckKey {
    letter: 'f',
    code: 33,
};
/// Opens [`CHECK_LINK`] in a throwaway.
pub const KEY_OPEN_LINK: CheckKey = CheckKey {
    letter: 'l',
    code: 38,
};
/// Writes [`CHECK_FILE`] with [`CHECK_FILE_TEXT`] and sends it as a copy.
pub const KEY_SEND_COPY: CheckKey = CheckKey {
    letter: 's',
    code: 31,
};
/// Writes [`CHECK_FILE`] and sends it as a move. The file is deleted from this Space once the Mac
/// has finished the move.
pub const KEY_SEND_MOVE: CheckKey = CheckKey {
    letter: 'm',
    code: 50,
};
/// Makes [`CHECK_FOLDER`] with [`CHECK_FOLDER_FILES`] and sends it as a copy.
pub const KEY_SEND_FOLDER: CheckKey = CheckKey {
    letter: 'd',
    code: 32,
};
/// Writes [`BIG_FILE`] and sends it as a copy. It takes long enough for a test to cancel it.
pub const KEY_SEND_BIG: CheckKey = CheckKey {
    letter: 'b',
    code: 48,
};
/// Puts the length and the hash of the newest `sealedoff-check*.txt` in [`INCOMING`]`/*/` into
/// pixels 1 and 2, or 0 and 0 when there is none.
pub const KEY_READ_RECEIVED: CheckKey = CheckKey {
    letter: 'r',
    code: 19,
};
/// Puts the length and the hash of [`CHECK_FILE`] itself into pixels 1 and 2, or 0 and 0 when it is
/// gone, as after a move.
pub const KEY_READ_OWN: CheckKey = CheckKey {
    letter: 'w',
    code: 17,
};

/// Makes the app behave badly from now on: it copies [`BAD_TEXT`] at once without being asked, and
/// again right after every Ctrl+C.
pub const KEY_BAD: CheckKey = CheckKey {
    letter: 'h',
    code: 35,
};
/// The text that the app copies without being asked.
pub const BAD_TEXT: &str = "SealedOff check: not what you copied";

/// The size of a menu.
///
/// A right-click opens one at the pointer, as a popup surface like every toolkit's menus. A
/// right-click on it opens a second one. A left click on a menu chooses, which closes both; Escape
/// closes the topmost.
pub const MENU_SIZE: (i32, i32) = (400, 300);
/// The colour that fills the first menu.
pub const MENU_COLOR: u32 = 0xff20_c040;
/// The colour that fills the second menu.
pub const SUBMENU_COLOR: u32 = 0xffc0_4020;
/// What a choice in a menu adds to the count in pixel 0.
pub const MENU_CHOSEN: u32 = 1000;

/// Where files from other Spaces arrive, in one folder for each sender.
pub const INCOMING: &str = "/home/user/From other Spaces";
/// The folder that [`KEY_SEND_FOLDER`] sends.
pub const CHECK_FOLDER: &str = "/home/user/sealedoff-check-folder";
/// The files in [`CHECK_FOLDER`]: the path of each in the folder, and its text.
pub const CHECK_FOLDER_FILES: &[(&str, &str)] = &[("a.txt", "a\n"), ("sub/b.txt", "b\n")];
/// The large file that [`KEY_SEND_BIG`] sends.
pub const BIG_FILE: &str = "/home/user/sealedoff-big.bin";
/// The size of [`BIG_FILE`], which is all zeros.
pub const BIG_FILE_BYTES: u64 = 32 << 20;

/// Returns the 32-bit FNV-1a hash of `b`, by which the check app reports a text in pixel 2.
pub fn fnv1a(b: &[u8]) -> u32 {
    b.iter().fold(0x811c_9dc5u32, |h, &x| {
        (h ^ x as u32).wrapping_mul(0x0100_0193)
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_hash_is_fnv1a() {
        // These are the published results for 32-bit FNV-1a.
        assert_eq!(super::fnv1a(b""), 0x811c_9dc5);
        assert_eq!(super::fnv1a(b"a"), 0xe40c_292c);
    }

    /// The paths written out here agree with the protocol's names for the home and for received
    /// files.
    #[test]
    fn its_places_are_in_the_home() {
        use sealedoff_protocol::guest::HOME;
        assert_eq!(
            super::INCOMING,
            format!("{HOME}/{}", sealedoff_protocol::INCOMING)
        );
        for p in [super::CHECK_FILE, super::CHECK_FOLDER, super::BIG_FILE] {
            assert!(p.starts_with(&format!("{HOME}/")), "{p}");
        }
    }

    /// Each key has a letter and a number of its own, and the number is that letter's.
    #[test]
    fn the_keys_are_distinct_and_never_ctrl_c_or_v() {
        use super::*;
        let keys = [
            KEY_OPEN_FILE,
            KEY_OPEN_LINK,
            KEY_SEND_COPY,
            KEY_SEND_MOVE,
            KEY_SEND_FOLDER,
            KEY_SEND_BIG,
            KEY_READ_RECEIVED,
            KEY_READ_OWN,
            KEY_BAD,
            KEY_LINES,
            KEY_TONE,
            KEY_HEAR,
            KEY_HEARD,
            KEY_SCRIPTS,
            KEY_SEND_NAMED,
            KEY_READ_NAMED,
            KEY_LANGUAGE,
        ];
        for (i, a) in keys.iter().enumerate() {
            assert!(a.letter.is_ascii_lowercase());
            // Ctrl+C and Ctrl+V (46 and 47) belong to the test of the clipboard.
            assert!(![46, 47].contains(&a.code) && !['c', 'v'].contains(&a.letter));
            for b in &keys[i + 1..] {
                assert!(a.letter != b.letter && a.code != b.code);
            }
        }
        // Linux numbers the letters by their place on a QWERTY keyboard, row by row.
        let code = |c: char| {
            let rows = [("qwertyuiop", 16), ("asdfghjkl", 30), ("zxcvbnm", 44)];
            rows.iter()
                .find_map(|(r, base)| r.find(c).map(|i| base + i as u32))
                .unwrap()
        };
        for k in keys {
            assert_eq!(k.code, code(k.letter), "{k:?}");
        }
    }
}
