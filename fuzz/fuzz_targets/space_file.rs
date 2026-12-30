// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! A whole Space file from a stranger, as the Mac reads it before anybody said yes.
//!
//! Where it fits: run by scripts/fuzz.sh.

#![no_main]
use libfuzzer_sys::fuzz_target;
use sealedoff_spacefile::container;
use std::io::Cursor;

fuzz_target!(|data: &[u8]| {
    // Without a password only: deriving a key takes far too long to try many files.
    let _ = container::open(&mut Cursor::new(data), None);
    let _ = container::check_all(&mut Cursor::new(data), None);
});
