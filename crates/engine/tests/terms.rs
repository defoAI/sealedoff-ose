// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests that the engine makes and starts nothing until the user has agreed to the terms.
//!
//! Where it fits:
//! - The code is in `src/terms.rs`. Every function of the engine that makes a key, a Space or a
//!   build, or starts one, begins with the check that is tested here.

mod common;

use common::*;
use sealedoff_engine::kinds::Kind;
use sealedoff_engine::templates::BuildRequest;
use sealedoff_engine::terms::{self, Shown, Standing, Terms};
use sealedoff_engine::*;
use std::path::Path;

const TERMS: &str = "The terms, as shown.";
const PRIVACY: &str = "The privacy notice, as shown.";

/// Opens an engine that carries the terms of `version`, which ask everybody again who agreed to a
/// version before `gate`.
fn carrying(dir: &Path, version: &str, gate: &str) -> SpaceManager {
    let mut m = manager(dir);
    m.set_terms(Terms::new(version, gate, TERMS, PRIVACY).unwrap());
    m
}

/// Returns what a screen with the engine's own terms would have shown.
fn shown(m: &SpaceManager) -> Shown {
    let t = m.terms().unwrap();
    Shown {
        version: t.version.clone(),
        terms_sha256: t.terms_sha256.clone(),
        privacy_sha256: t.privacy_sha256.clone(),
    }
}

/// Checks that `r` was refused because the terms are not agreed to.
fn refused<T>(r: Result<T, EngineError>, what: &str) {
    match r {
        Err(EngineError::TermsRequired) => {}
        Err(e) => panic!("{what}: {e}"),
        Ok(_) => panic!("{what}: went ahead"),
    }
}

/// Checks that every command that needs the terms is refused.
fn all_refused(m: &mut SpaceManager) {
    refused(m.prove_key_store("turn on Touch ID"), "the key store");
    refused(
        m.set_up_keyring_with("correct horse battery", fast_kdf()),
        "the master password",
    );
    refused(m.create(Kind::Work, None), "a Space");
    refused(m.first_run(), "the Vault");
    refused(m.new_throwaway(), "a throwaway");
    refused(m.create_mac(None, None, None), "a Mac");
    refused(m.prepare_build("empty", BuildRequest::default()), "a build");
    refused(m.prepare_catalog_fetch(), "the list of apps");
}

#[test]
fn nothing_is_made_or_started_before_the_terms_are_agreed() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = carrying(dir.path(), "2027-01-15", "2027-01-15");
    assert_eq!(
        m.terms_standing(),
        Standing::Needed {
            before: None,
            untrusted: false
        }
    );
    // Before the agreement, everything is refused and nothing is written.
    all_refused(&mut m);
    assert_eq!(m.spaces().count(), 0, "nothing was made");
    assert!(!m.has_keyring());
    assert!(!dir.path().join(terms::RECORD).exists(), "nothing recorded");

    // The agreement holds the version and the hashes of what was shown.
    let a = m.agree_to_terms(&shown(&m), "0.1.0", "en").unwrap();
    assert_eq!(a.version, "2027-01-15");
    assert_eq!(a.terms_sha256, terms::sha256_hex(TERMS));
    assert_eq!(a.privacy_sha256, terms::sha256_hex(PRIVACY));
    assert!(matches!(
        m.terms_standing(),
        Standing::Agreed { newer: None, .. }
    ));

    // From now on everything works.
    m.prove_key_store("turn on Touch ID").unwrap();
    m.set_up_keyring_with("correct horse battery", fast_kdf())
        .unwrap();
    let id = m.create(Kind::Work, None).unwrap().id;
    m.start(&id).unwrap();
    m.prepare_build("empty", BuildRequest::default()).unwrap();
    // The Audit log has one line about it, from the Mac.
    let lines = m
        .audit()
        .entries
        .iter()
        .filter(|e| e.entry.key == terms::FEED_AGREED)
        .count();
    assert_eq!(lines, 1);
}

#[test]
fn a_screen_showing_other_terms_agrees_to_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = carrying(dir.path(), "2027-01-15", "2027-01-15");
    let mut old = shown(&m);
    old.version = "2026-12-22".into();
    refused(m.agree_to_terms(&old, "0.1.0", "en"), "another version");
    let mut words = shown(&m);
    words.terms_sha256 = terms::sha256_hex("other words");
    refused(m.agree_to_terms(&words, "0.1.0", "en"), "other words");
    assert!(m.terms_standing().needed());
}

#[test]
fn a_change_that_matters_asks_again_and_a_small_one_does_not() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut m = carrying(dir.path(), "2027-01-15", "2027-01-15");
        let s = shown(&m);
        m.agree_to_terms(&s, "0.1.0", "en").unwrap();
        m.create(Kind::Work, None).unwrap();
    }
    // After a small change the agreement still counts, and the newer version is named.
    {
        let m = carrying(dir.path(), "2027-02-01", "2027-01-15");
        assert!(matches!(
            m.terms_standing(),
            Standing::Agreed { newer: Some(ref v), .. } if v == "2027-02-01"
        ));
    }
    // After a change that matters, the Space still exists, but nothing starts until the user agrees
    // again.
    let mut m = carrying(dir.path(), "2027-03-01", "2027-03-01");
    assert!(matches!(
        m.terms_standing(),
        Standing::Needed { before: Some(ref a), .. } if a.version == "2027-01-15"
    ));
    assert_eq!(m.spaces().count(), 1, "nothing deleted");
    refused(m.start("work"), "a start");
    all_refused(&mut m);
    let s = shown(&m);
    m.agree_to_terms(&s, "0.2.0", "en").unwrap();
    m.start("work").unwrap();
}

#[test]
fn a_record_that_does_not_check_out_asks_again() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut m = carrying(dir.path(), "2027-01-15", "2027-01-15");
        let s = shown(&m);
        m.agree_to_terms(&s, "0.1.0", "en").unwrap();
    }
    // The record was written by somebody other than the engine, so it has no seal and is not
    // trusted.
    let path = dir.path().join(terms::RECORD);
    let mut forged: serde_json::Value =
        serde_json::from_str(&text_of(dir.path(), terms::RECORD)).unwrap();
    forged["at"] = serde_json::json!(1);
    std::fs::write(&path, serde_json::to_vec(&forged).unwrap()).unwrap();
    let mut m = carrying(dir.path(), "2027-01-15", "2027-01-15");
    assert_eq!(
        m.terms_standing(),
        Standing::Needed {
            before: None,
            untrusted: true
        }
    );
    all_refused(&mut m);
    // Agreeing again writes a new sealed record.
    let s = shown(&m);
    m.agree_to_terms(&s, "0.1.0", "en").unwrap();
    assert!(!m.terms_standing().needed());
}

#[test]
fn spaces_that_keep_running_wait_for_the_terms() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut m = carrying(dir.path(), "2027-01-15", "2027-01-15");
        let s = shown(&m);
        m.agree_to_terms(&s, "0.1.0", "en").unwrap();
        m.create(Kind::Work, None).unwrap();
        m.set_keep_running("work", true).unwrap();
        assert_eq!(m.kept_waiting(), vec!["work".to_string()]);
    }
    let m = carrying(dir.path(), "2027-03-01", "2027-03-01");
    assert!(
        m.kept_waiting().is_empty(),
        "no Touch ID asked before the terms"
    );
}

#[test]
fn without_terms_handed_over_nothing_is_asked() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    assert_eq!(m.terms_standing(), Standing::NotAsked);
    m.create(Kind::Work, None).unwrap();
    assert!(m
        .agree_to_terms(
            &Shown {
                version: "2027-01-15".into(),
                terms_sha256: String::new(),
                privacy_sha256: String::new()
            },
            "0.1.0",
            "en"
        )
        .is_err());
}
