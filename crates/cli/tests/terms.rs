// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests that `sealedoff-dev` does nothing in a state folder before the terms are agreed to there.
//!
//! Each test runs the tool itself on the fake backend, with a state folder of its own.
//!
//! Where it fits:
//! - The code is in `src/terms.rs`. What the engine refuses is tested in
//!   `crates/engine/tests/terms.rs`.

use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

/// A state folder that is deleted when the test ends.
struct State(PathBuf);

impl State {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("so-terms-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        State(dir)
    }

    /// Runs the tool without a terminal, as a script does.
    fn run(&self, words: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_sealedoff-dev"))
            .arg("--state")
            .arg(&self.0)
            .args(words)
            .stdin(Stdio::null())
            .output()
            .unwrap()
    }
}

impl Drop for State {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Returns what the tool printed, and what it said beside it.
fn said(o: &Output) -> (String, String) {
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    (text(&o.stdout), text(&o.stderr))
}

#[test]
fn nothing_runs_before_the_terms_are_agreed() {
    let s = State::new("before");
    for words in [&["create", "other", "Work"][..], &["list"], &["demo"]] {
        let o = s.run(words);
        assert_eq!(o.status.code(), Some(1), "{words:?}");
        let (printed, beside) = said(&o);
        assert!(printed.is_empty(), "{printed}");
        assert!(beside.contains("terms agree"), "{beside}");
    }
    assert!(!s.0.join("terms.json").exists());

    // Reading the terms, in short or in full, agrees to nothing.
    for (words, has) in [
        (&["terms"][..], "Not agreed yet"),
        (&["terms", "read"], "SealedOff: Terms of Use"),
        (&["terms", "read", "privacy"], "SealedOff: Privacy notice"),
    ] {
        let o = s.run(words);
        assert!(o.status.success());
        assert!(said(&o).0.contains(has), "{words:?}");
    }
    assert!(!s.run(&["list"]).status.success());
}

#[test]
fn an_agreement_is_recorded_once_for_a_state_folder() {
    let s = State::new("once");
    let o = s.run(&["terms", "agree"]);
    assert!(o.status.success(), "{:?}", said(&o));
    // What was agreed to is said in the same step, with the licence that comes first.
    assert!(said(&o).0.contains("Only you hold the keys"));
    assert!(said(&o).0.contains("you may use them for commercial work"));
    assert!(s.run(&["create", "other", "Work"]).status.success());
    assert!(said(&s.run(&["list"])).0.contains("work"));

    // Another folder is asked for its own.
    assert!(!State::new("other").run(&["list"]).status.success());
}

#[test]
fn a_record_that_was_changed_asks_again() {
    let s = State::new("changed");
    assert!(s.run(&["terms", "agree"]).status.success());
    let record = s.0.join("terms.json");
    let mut bytes = std::fs::read(&record).unwrap();
    let middle = bytes.len() / 2;
    bytes[middle] ^= 1;
    std::fs::write(&record, bytes).unwrap();
    assert!(!s.run(&["list"]).status.success());
    assert!(said(&s.run(&["terms"])).0.contains("didn’t check out"));
}
