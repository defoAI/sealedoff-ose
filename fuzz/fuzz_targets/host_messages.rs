// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! What the Mac says to a Space, read by the agent inside it.
//!
//! Where it fits: run by scripts/fuzz.sh.

#![no_main]
use libfuzzer_sys::fuzz_target;
use sealedoff_protocol::{Decoder, HostMsg};

fuzz_target!(|data: &[u8]| {
    let mut d = Decoder::<HostMsg>::new();
    d.push(data);
    while let Ok(Some(_)) = d.next_msg() {}
});
