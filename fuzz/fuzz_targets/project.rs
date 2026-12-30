// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! A project on its way into a Space, read by the agent there. Nothing is written to the disk.
//!
//! The first two bytes are how many entries and bytes the user agreed to. No more than these may ever
//! be passed on, and no path or link that a project may not hold.
//!
//! Where it fits: run by scripts/fuzz.sh.

#![no_main]
use libfuzzer_sys::fuzz_target;
use sealedoff_protocol::{project_entry_ok, project_link_ok, project_path_ok};
use sealedoff_spacefile::archive;

fuzz_target!(|data: &[u8]| {
    let [entries, bytes, stream @ ..] = data else {
        return;
    };
    let (entries, bytes) = (u64::from(*entries), u64::from(*bytes) * 16);
    let seen = std::cell::Cell::new(0u64);
    let may = |path: &[u8], to: Option<&[u8]>| {
        seen.set(seen.get() + 1);
        let ok = project_entry_ok(path, to);
        if ok {
            let path = std::str::from_utf8(path).expect("text");
            assert!(project_path_ok(path) && !path.split('/').any(|n| n == ".."));
            if let Some(to) = to {
                assert!(project_link_ok(path, std::str::from_utf8(to).expect("text")));
            }
        }
        ok
    };
    let got = archive::check_project(stream, entries, bytes, may);
    assert!(seen.get() <= entries);
    if let Ok(got) = got {
        assert!(got.entries <= entries && got.bytes <= bytes);
    }
});
