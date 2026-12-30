// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks the limits of the messages about windows, keys and composed text.
//!
//! Where it fits:
//! - The limits are in `src/messages/window.rs`, and those of a key table in `src/keymap.rs`.

use crate::samples::*;
use sealedoff_protocol::*;

/// A guest can't use the bits of a window's number in which the Mac keeps the Space it belongs to.
#[test]
fn window_ids_leave_the_host_its_slot_bits() {
    // The Mac uses the top 8 bits. 0 is no window.
    for (window, ok) in [
        (1, true),
        (MAX_WINDOW_ID, true),
        (0, false),
        (MAX_WINDOW_ID + 1, false),
        (u32::MAX, false),
    ] {
        assert_eq!(
            GuestMsg::WindowClosed { window }.validate().is_ok(),
            ok,
            "{window:#x}"
        );
        let created = GuestMsg::WindowCreated {
            window,
            width: 10,
            height: 10,
            offset: 0,
            title: "t".into(),
        };
        assert_eq!(created.validate().is_ok(), ok, "{window:#x}");
    }
}

/// Composed text has a length and no control characters, what is selected in it lies between whole
/// characters, and a `Commit` replaces only so many characters.
#[test]
fn composed_text_holds_its_limits() {
    let preedit = |text: &str, from, to| {
        encode(&HostMsg::Preedit {
            window: 1,
            text: text.into(),
            from,
            to,
        })
        .is_ok()
    };
    assert!(preedit("", 0, 0));
    assert!(preedit("한글", 0, 6));
    assert!(!preedit("한글", 1, 6), "inside a character");
    assert!(!preedit("한글", 6, 3));
    assert!(!preedit("한글", 0, 7));
    let commit = |text: &str, replace| {
        encode(&HostMsg::Commit {
            window: 1,
            text: text.into(),
            replace,
        })
        .is_ok()
    };
    assert!(commit(&"a".repeat(MAX_COMPOSED), MAX_REPLACED));
    assert!(!commit(&"a".repeat(MAX_COMPOSED + 1), 0));
    assert!(!commit("a", MAX_REPLACED + 1));
    for bad in ["", "a\nb", "\u{1b}[A", "\0", "\u{7f}", "\u{85}"] {
        assert!(!commit(bad, 0), "{bad:?}");
    }
    let far = GuestMsg::TextField {
        window: 1,
        field: TextField::Text {
            kind: FieldKind::Plain,
            cursor: Some(Rect {
                x: u32::MAX,
                y: 0,
                w: 1,
                h: 1,
            }),
        },
    };
    assert!(encode(&far).is_err());
    let field = |window| GuestMsg::TextField {
        window,
        field: TextField::None,
    };
    assert!(encode(&field(u32::MAX)).is_err(), "the host's slot bits");
}

/// A key table holds only keys that type, each once, with only what a key can type.
#[test]
fn a_key_table_is_only_keys_that_type() {
    use keymap::Typed;
    let ok = |keys| encode(&HostMsg::KeyTable { keys }).is_ok();
    assert!(ok(every_key()), "the longest table fits a frame");
    assert!(!ok(vec![]));
    let one = |code, t: Typed| {
        let mut k = every_key()[0].clone();
        k.code = code;
        k.levels[0] = t;
        k
    };
    assert!(ok(vec![one(30, Typed::Dead('´'))]));
    assert!(!ok(vec![one(28, Typed::Char('a'))]), "Return types nothing");
    let twice = one(30, Typed::Nothing);
    assert!(!ok(vec![twice.clone(), twice]));
    for bad in [
        Typed::Char('\n'),
        Typed::Dead('\0'),
        Typed::Text("a".into()),
        Typed::Text("a\u{1b}".into()),
        Typed::Text("a".repeat(keymap::MAX_KEY_TEXT + 1)),
    ] {
        assert!(!ok(vec![one(30, bad)]));
    }
}
