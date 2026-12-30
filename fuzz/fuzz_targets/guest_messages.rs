// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! What a Space says to the Mac: frames from its agent and compositor, whole or in pieces.
//!
//! Where it fits: run by scripts/fuzz.sh.

#![no_main]
use libfuzzer_sys::fuzz_target;
use sealedoff_protocol::{Decoder, GuestMsg};
use sealedoff_window_core::Windows;

fuzz_target!(|data: &[u8]| {
    let mut d = Decoder::<GuestMsg>::new();
    let mut windows = Windows::new(256 << 20);
    // The first byte says how large the pieces are in which the rest arrives.
    let Some((size, rest)) = data.split_first() else { return };
    for piece in rest.chunks(usize::from(*size).max(1)) {
        d.push(piece);
        loop {
            let m = match d.next_msg() {
                Ok(Some(m)) => m,
                Ok(None) => break,
                Err(_) => return,
            };
            // A message that passed its check goes to the list of windows, as in the engine.
            let _ = windows.apply(&m);
        }
    }
});
