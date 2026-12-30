// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Draws the window for a secret into a PNG, with made-up words and nothing on the screen, for a look by eye.
//!
//! Run it with `cargo run -p sealedoff-platform-macos --features self-test --example secret-picture -- out.png`.
//!
//! Where it fits: run by hand after a change to `secret.m`, which draws the window.

use sealedoff_platform_macos::secret::{picture, Looks, Row};

/// Draws one window that has a row of every kind.
fn main() {
    let field = |id, label: &str, value: Option<&str>| Row::Field {
        id,
        label: label.into(),
        secret: true,
        shown: false,
        mono: false,
        value: value.map(Into::into),
    };
    let of = [
        ("day", "A day"),
        ("week", "A week"),
        ("twoWeeks", "Two weeks"),
        ("always", "Always ask"),
    ];
    let rows = vec![
        Row::Title {
            id: "title",
            text: "A password for Money".into(),
        },
        Row::Text {
            id: "lead",
            text: "Money then opens with its own password, on this Mac and on any other.".into(),
        },
        field("password", "Password", Some("made up words")),
        field("again", "Type it again", None),
        Row::Error {
            id: "error",
            text: "The two are not the same.".into(),
        },
        Row::Link {
            id: "suggest",
            text: "Suggest one".into(),
        },
        Row::Choice {
            id: "period",
            label: "Touch ID opens it for".into(),
            of: of.map(|(a, b)| (a.into(), b.into())).into(),
            on: "twoWeeks".into(),
        },
        Row::Note {
            id: "gone",
            text: "Without this password nobody can open Money again, not even DefoAI.".into(),
        },
        Row::Note {
            id: "empty",
            text: String::new(),
        },
    ];
    let looks = Looks {
        rows,
        ok: "Set password".into(),
        ok_on: true,
        cancel: "Cancel".into(),
        busy: false,
    };
    let out = std::env::args().nth(1).expect("where to write the picture");
    assert!(picture(&looks, out.as_ref()), "no picture");
}
