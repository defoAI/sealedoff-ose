// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The archive in a Space file with its maker's programs and files. Nothing is unpacked to the disk.
//!
//! Where it fits: run by scripts/fuzz.sh.

#![no_main]
use libfuzzer_sys::fuzz_target;
use sealedoff_spacefile::{archive, card::{Part, PartKind}};

fuzz_target!(|data: &[u8]| {
    for kind in [PartKind::Programs, PartKind::Startup, PartKind::Files] {
        let part = Part {
            kind,
            size: data.len() as u64,
            sha256: sealedoff_spacefile::sha256_hex(data),
            entries: 1000,
            bytes: 1 << 20,
        };
        let _ = archive::list(data, &part);
        let _ = archive::links(data, &part);
    }
});
