// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Opens a state folder that SealedOff 0.6.3 wrote, whose records are plain.
//!
//! Where it fits: run by hand with `OLD_FOLDER`, a folder made by the code of 0.6.3 with the development
//! key store. Without it there is nothing to test, and it passes.

mod common;

use common::*;
use sealedoff_engine::audit::LogState;
use sealedoff_engine::devkeys::DevKeyStore;
use sealedoff_engine::getback::Standing;
use std::path::Path;

/// Copies folder `from` to `to`.
fn copy(from: &Path, to: &Path) {
    let done = std::process::Command::new("/bin/cp")
        .arg("-Rc")
        .arg(from)
        .arg(to)
        .status();
    assert!(done.unwrap().success());
}

/// Returns whether any record of `dir` can still be read by another program.
fn readable(dir: &Path) -> Vec<&'static str> {
    let all = [
        "spaces.json",
        "spaces.copy.json",
        "audit.json",
        "activity.jsonl",
        "templates/templates.json",
    ];
    // A record is plain if all of it, or one of its lines, is JSON. The first byte alone does not tell:
    // encrypted bytes have a `{` after a line's end now and then.
    let json = |b: &[u8]| {
        serde_json::from_slice::<serde_json::Value>(b).is_ok_and(|v| v.is_object() || v.is_array())
    };
    let plain = |f: &&str| {
        let b = std::fs::read(dir.join(f)).unwrap_or_default();
        json(&b) || b.split(|c| *c == b'\n').any(json)
    };
    all.into_iter().filter(plain).collect()
}

/// What an encrypted record begins with.
const MARK: &[u8] = b"SOENC1\0";

/// Checks that every record of `dir` that is there is an encrypted one: it begins with [`MARK`], and so
/// does every line of the activity, which is in hexadecimal.
fn encrypted(dir: &Path) {
    for f in [
        "spaces.json",
        "spaces.copy.json",
        "audit.json",
        "templates/templates.json",
    ] {
        if let Ok(b) = std::fs::read(dir.join(f)) {
            assert!(b.starts_with(MARK), "{f} is no encrypted record");
        }
    }
    for must in ["spaces.json", "templates/templates.json", "activity.jsonl"] {
        assert!(dir.join(must).exists(), "{must} is gone");
    }
    let mark: String = MARK.iter().map(|b| format!("{b:02x}")).collect();
    let lines = std::fs::read_to_string(dir.join("activity.jsonl")).expect("text");
    for l in lines.lines() {
        assert!(
            l.bytes().all(|c| c.is_ascii_hexdigit()),
            "a line is not hexadecimal"
        );
        assert!(
            l.to_ascii_lowercase().starts_with(&mark),
            "a line has no mark"
        );
    }
}

#[test]
fn a_folder_of_0_6_3_opens_here_and_on_another_mac_and_is_encrypted() {
    let Ok(old) = std::env::var("OLD_FOLDER") else {
        return;
    };
    for elsewhere in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("state");
        copy(Path::new(&old), &dir);
        assert!(readable(&dir).contains(&"spaces.json"), "it is an old one");
        if elsewhere {
            DevKeyStore::move_to_another_mac(&dir).unwrap();
        }
        let mut m = manager(&dir);
        if elsewhere {
            assert_eq!(m.recovery().standing, Standing::Away);
            let (proof, _) = m
                .keyring_to_open()
                .unwrap()
                .open_with_typed("correct horse battery")
                .unwrap();
            m.get_back_in(&proof).unwrap();
        }
        assert!(m.take_distrusted().is_empty() && m.take_unreadable().is_empty());
        for start in 0..2 {
            for id in ["work", "money"] {
                m.start(id).unwrap();
                m.lock(id).unwrap();
            }
            m.start_with_own("diary", "a sentence only I know").unwrap();
            m.lock("diary").unwrap();
            assert_eq!(
                readable(&dir),
                Vec::<&str>::new(),
                "elsewhere {elsewhere}, start {start}"
            );
            encrypted(&dir);
            if !elsewhere {
                assert_eq!(m.audit().check.state, LogState::Sealed);
            }
            drop(m);
            m = manager(&dir);
        }
    }
}
