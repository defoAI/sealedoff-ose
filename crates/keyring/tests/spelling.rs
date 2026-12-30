// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks that a password opens however it was typed, and that nobody is locked out of an existing
//! keyring by its spelling.
//!
//! The expected spellings come from Python's Unicode tables, so that the rule is not only compared
//! with itself.
//!
//! Where it fits:
//! - Tests `spelled` and `length` in `src/lib.rs`, and that the copy of the rule in
//!   `crates/spacefile` agrees.

use sealedoff_keyring::*;

/// Passwords as typed, and how they are spelled. The right side is from Python 3.13 (Unicode 15.1),
/// for each left side `s`:
/// `unicodedata.normalize("NFKC", t)`, where `t` is `s` with each character of the category Zs as a
/// plain space.
const KNOWN: &[(&str, &str)] = &[
    ("cafe\u{301}", "caf\u{E9}"),
    ("caf\u{E9}", "caf\u{E9}"),
    ("u\u{308}ber", "\u{FC}ber"),
    ("\u{FC}ber", "\u{FC}ber"),
    ("\u{212B}ngstr\u{F6}m", "\u{C5}ngstr\u{F6}m"),
    ("A\u{30A}ngstro\u{308}m", "\u{C5}ngstr\u{F6}m"),
    ("\u{1112}\u{1161}\u{11AB}\u{1100}\u{1173}\u{11AF}", "\u{D55C}\u{AE00}"),
    ("\u{D55C}\u{AE00}", "\u{D55C}\u{AE00}"),
    ("\u{FF30}\u{FF41}\u{FF53}\u{FF53}\u{FF11}\u{FF01}", "Pass1!"),
    ("\u{30AB}\u{3099}\u{30A4}\u{30C8}\u{3099}", "\u{30AC}\u{30A4}\u{30C9}"),
    ("\u{FF76}\u{FF9E}\u{FF72}\u{FF84}\u{FF9E}", "\u{30AC}\u{30A4}\u{30C9}"),
    ("\u{625}\u{646}\u{651}", "\u{625}\u{646}\u{651}"),
    ("\u{627}\u{655}\u{646}\u{651}", "\u{625}\u{646}\u{651}"),
    ("\u{FEFB}", "\u{644}\u{627}"),
    ("\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}", "\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}"),
    ("\u{2764}\u{FE0F}", "\u{2764}\u{FE0F}"),
    ("a\u{A0}b\u{3000}c\u{2003}d", "a b c d"),
    ("\u{1680}x", " x"),
    (" Pass Word ", " Pass Word "),
    ("\u{FB01}\u{B2}", "fi2"),
    ("\u{1E9B}\u{323}", "\u{1E69}"),
    ("\u{1C4}", "D\u{17D}"),
    ("\u{FDFA}", "\u{635}\u{644}\u{649} \u{627}\u{644}\u{644}\u{647} \u{639}\u{644}\u{64A}\u{647} \u{648}\u{633}\u{644}\u{645}"),
    ("\u{928}\u{93F}\u{958}", "\u{928}\u{93F}\u{915}\u{93C}"),
];

#[test]
fn one_spelling_matches_python() {
    for (typed, want) in KNOWN {
        assert_eq!(spelled(typed).as_str(), *want, "{typed:?}");
        assert_eq!(*spelled(want), **want, "one spelling stays as it is");
    }
}

/// The password of a Space file goes through a copy of the same rule, in a crate that takes no code
/// from this one.
#[test]
fn a_space_files_password_is_spelled_the_same_way() {
    for c in (0..=0x10_FFFF).filter_map(char::from_u32) {
        let typed = format!("a{c}\u{301}");
        assert_eq!(
            spelled(&typed),
            sealedoff_spacefile::seal::spelled(&typed),
            "{typed:?}"
        );
    }
}

fn fast() -> KdfParams {
    KdfParams {
        memory_kib: 64,
        iterations: 1,
        parallelism: 1,
    }
}

#[test]
fn a_password_set_with_one_spelling_opens_with_the_other() {
    for (a, b) in [
        ("cafe\u{301} am Fluss", "café am Fluss"),
        ("gru\u{308}ne Äpfel essen", "grüne A\u{308}pfel essen"),
        ("ａｐｐｌｅ　ｏｎ　ｔｈｅ　ｔｒｅｅ", "apple on the tree"),
        (
            "カ\u{3099}ラスの靴とかぼちゃの馬車",
            "ガラスの靴とかぼちゃの馬車",
        ),
        (
            "ｶﾞﾗｽの靴とかぼちゃの馬車です",
            "ガラスの靴とかぼちゃの馬車です",
        ),
        (
            "\u{1112}\u{1161}\u{11AB}글로 만든 비밀번호 하나",
            "한글로 만든 비밀번호 하나",
        ),
        ("space\u{A0}bar\u{A0}option", "space bar option"),
    ] {
        for (set, typed) in [(a, b), (b, a)] {
            let (mut ring, _) = Keyring::setup(set, fast()).unwrap();
            let opened = ring.open_with_passphrase(typed).unwrap();
            assert!(
                ring.open_with_passphrase(&typed.to_uppercase()).is_err()
                    || typed.to_uppercase() == typed
            );
            assert!(
                ring.open_with_passphrase(&format!("{typed} ")).is_err(),
                "not trimmed"
            );
            assert!(!ring.open_with_typed(typed).unwrap().1);
            let own = OwnPassword::seal("money", &[9u8; 64], set, fast()).unwrap();
            assert_eq!(*own.open("money", typed, &fast()).unwrap(), vec![9u8; 64]);
            assert!(matches!(
                own.open("money", "something else entirely", &fast()),
                Err(KeyringError::WrongSecret)
            ));
            ring.change_passphrase(&opened, typed).unwrap();
            ring.open_with_passphrase(set).unwrap();
        }
    }
}

#[test]
fn twelve_characters_are_twelve_that_a_person_sees() {
    for (p, n) in [
        ("わたしのねこはしろいです", 12),
        ("cafe\u{301}cafe\u{301}cafe\u{301}", 12),
        ("👨‍👩‍👧‍👦", 1),
        ("👨‍👩‍👧‍👦👍🏽🇯🇵❤️", 4),
        ("\u{1112}\u{1161}\u{11AB}", 1),
    ] {
        assert_eq!(length(p), n, "{p}");
        assert_eq!(
            Keyring::setup(p, fast()).is_ok(),
            n >= MIN_PASSPHRASE,
            "{p}"
        );
        assert_eq!(
            OwnPassword::seal("m", &[1; 64], p, fast()).is_ok(),
            n >= MIN_OWN_PASSWORD
        );
    }
}

#[test]
fn a_recovery_key_is_read_however_its_letters_and_digits_were_typed() {
    let (ring, key) = Keyring::setup("lantern velvet orbit mango", fast()).unwrap();
    let shown = key.display();
    let wide: String = shown
        .chars()
        .map(|c| char::from_u32(c as u32 + 0xFEE0).unwrap())
        .collect();
    for typed in [
        wide.clone(),
        wide.to_lowercase(),
        shown.to_lowercase().replace('-', "　"),
        shown.to_lowercase().replace('i', "ı").replace('-', " – "),
        format!("\u{200E}{}\u{200E}", *shown),
    ] {
        let key = RecoveryKey::parse(&typed).unwrap_or_else(|e| panic!("{typed}: {e}"));
        assert_eq!(key.display(), shown);
        assert!(ring.open_with_typed(&typed).unwrap().1);
    }
    // Letters of another alphabet get an error that says so, even if they look like Latin ones; a
    // typo is reported as a typo.
    for other in ["ФЫВА-ОЛДЖ", "ابجد", "ΑΒΓΔ", "АВСЕ-АВСЕ", "あいうえ", "אבגד"]
    {
        assert!(
            matches!(
                RecoveryKey::parse(other),
                Err(KeyringError::RecoveryLetters)
            ),
            "{other}"
        );
        assert!(matches!(
            ring.open_with_typed(other),
            Err(KeyringError::WrongSecret)
        ));
    }
    assert!(matches!(
        RecoveryKey::parse(&shown[..20]),
        Err(KeyringError::RecoveryTypo)
    ));
}
