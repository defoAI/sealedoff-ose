// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! What the Mac app sends to the engine.
//!
//! Where it fits: run by scripts/fuzz.sh.

#![no_main]
use libfuzzer_sys::fuzz_target;
use sealedoff_api::{frame, ToEngine};

fuzz_target!(|data: &[u8]| {
    let mut from = data;
    while let Ok(Some(_)) = frame::read_up_to::<ToEngine>(&mut from, frame::MAX_CALL) {}
});
