// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests the names that the engine gives to Spaces, in every language, when the user gave none.
//!
//! The language is set for the whole program. So this is a program of its own, and one single test.
//!
//! Where it fits:
//! - The names come from the crate `sealedoff_words` and are used in `src/create.rs` and
//!   `src/look.rs`.

mod common;

use common::*;
use sealedoff_engine::kinds::Kind;
use sealedoff_engine::*;
use sealedoff_words::{speak, Region, Words};

#[test]
fn what_the_engine_names_and_refuses_is_in_the_language() {
    // With a made-up language, a Space is named in it but gets the same id as in every other
    // language.
    speak("qps", Region::usual("qps"));
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    for kind in [Kind::Money, Kind::Work, Kind::Personal, Kind::Incognito] {
        let made = m.create(kind, None).unwrap();
        let english = kind.defaults().name;
        assert_eq!(made.name, kind.its_name());
        assert_ne!(made.name, english);
        assert_eq!(made.id, english.to_lowercase());
        // Asked again, the name is the same and no second Space is made.
        assert!(m.create(kind, None).is_err());
    }
    // A name that the user gave stays as it is.
    assert_eq!(m.create(Kind::Work, Some("Acme")).unwrap().name, "Acme");

    // In every language, the names are names that a Space may have, and every refusal has words.
    for l in sealedoff_words::LANGUAGES {
        speak(l.tag, Region::usual(l.tag));
        let words = Words::load();
        for kind in Kind::ALL {
            let name = kind.its_name();
            assert!(!name.starts_with("name."), "{kind:?}");
            assert_eq!(look::clean_name(&name), Some(name), "{}", l.tag);
        }
        for why in [
            sealedoff_protocol::vpn::RUNS_COMMANDS,
            sealedoff_protocol::vpn::OTHER_FILES,
            "anything else",
        ] {
            let key = vpnfile::refusal(why);
            assert_ne!(words.t(key, &[]), key, "{}", l.tag);
        }
    }
}
