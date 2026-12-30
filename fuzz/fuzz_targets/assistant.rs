// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! What an assistant sends: a frame, and the request in it.
//!
//! Where it fits: run by scripts/fuzz.sh.

#![no_main]
use libfuzzer_sys::fuzz_target;
fuzz_target!(|data: &[u8]| {
    if let Ok(b) = sealedoff_control::frame::read(&mut &data[..]) {
        let _ = serde_json::from_slice::<sealedoff_control::wire::Request>(&b);
    }
    let _ = serde_json::from_slice::<sealedoff_control::wire::Request>(data);
});
