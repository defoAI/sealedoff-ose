// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The card of a Space file, and a Space file as a link.
//!
//! Where it fits: run by scripts/fuzz.sh.

#![no_main]
use libfuzzer_sys::fuzz_target;
use sealedoff_spacefile::{card::Card, link};

fuzz_target!(|data: &[u8]| {
    for marked in [false, true] {
        let (card, refused) = Card::read_all(data, marked);
        // A card that passed can be written and read again, and is the same.
        if let (Some(card), true) = (card, refused.is_empty()) {
            assert_eq!(Card::read(&card.to_bytes(), marked).as_ref(), Ok(&card));
        }
    }
    if let Ok(s) = std::str::from_utf8(data) {
        let _ = link::read(s);
    }
});
