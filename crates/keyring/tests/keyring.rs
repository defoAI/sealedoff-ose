// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks that the master password and the recovery key each open every Space key, and that nothing
//! else does (SE-2 and SE-5).
//!
//! Where it fits:
//! - Tests `src/lib.rs` from outside; the known answers for its cryptography are tested in that
//!   file.

use sealedoff_keyring::*;

/// Returns light Argon2 settings that keep the tests fast. The product uses
/// `KdfParams::standard()`.
fn fast() -> KdfParams {
    KdfParams {
        memory_kib: 1024,
        iterations: 1,
        parallelism: 1,
    }
}

#[test]
fn the_passphrase_and_the_recovery_key_both_open_a_space_key() {
    let (ring, recovery) = Keyring::setup("correct horse battery", fast()).unwrap();
    let space_key: Vec<u8> = (0..64).collect();
    let wrapped = ring.wrap(&space_key).unwrap();
    assert_eq!(
        *ring
            .open_with_passphrase("correct horse battery")
            .unwrap()
            .unwrap(&wrapped)
            .unwrap(),
        space_key
    );
    let typed = recovery.display().to_lowercase().replace('-', " ");
    let rk = RecoveryKey::parse(&typed).unwrap();
    assert_eq!(
        *ring
            .open_with_recovery(&rk)
            .unwrap()
            .unwrap(&wrapped)
            .unwrap(),
        space_key
    );
}

#[test]
fn a_wrong_passphrase_opens_nothing() {
    let (ring, _) = Keyring::setup("correct horse battery", fast()).unwrap();
    assert!(matches!(
        ring.open_with_passphrase("correct horse batterz"),
        Err(KeyringError::WrongSecret)
    ));
}

#[test]
fn a_typo_in_the_recovery_key_is_caught_before_any_decryption() {
    let (_, recovery) = Keyring::setup("correct horse battery", fast()).unwrap();
    let mut typed: Vec<char> = recovery.display().chars().collect();
    typed[0] = if typed[0] == 'A' { 'B' } else { 'A' };
    let typed: String = typed.into_iter().collect();
    assert!(matches!(
        RecoveryKey::parse(&typed),
        Err(KeyringError::RecoveryTypo)
    ));
}

#[test]
fn the_recovery_key_reads_as_nine_groups_of_four() {
    let (_, recovery) = Keyring::setup("correct horse battery", fast()).unwrap();
    let shown = recovery.display();
    assert_eq!(shown.split('-').count(), 9, "{}", *shown);
    assert!(shown.split('-').all(|g| g.len() <= 4
        && g.chars()
            .all(|c| c.is_ascii_uppercase() || ('2'..='7').contains(&c))));
}

#[test]
fn the_passphrase_can_be_changed_with_the_recovery_key() {
    let (mut ring, recovery) = Keyring::setup("forgotten passphrase", fast()).unwrap();
    let wrapped = ring.wrap(&[9u8; 64]).unwrap();
    let fb = ring.open_with_recovery(&recovery).unwrap();
    ring.change_passphrase(&fb, "a new passphrase").unwrap();
    // A new passphrase is never sealed under settings weaker than the standard ones.
    let d = tempfile::tempdir().unwrap();
    ring.save(d.path()).unwrap();
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(d.path().join("keyring.json")).unwrap()).unwrap();
    let standard = KdfParams::standard();
    assert_eq!(saved["kdf"]["memory_kib"], standard.memory_kib);
    assert_eq!(saved["kdf"]["iterations"], standard.iterations);
    assert!(ring.open_with_passphrase("forgotten passphrase").is_err());
    assert_eq!(
        *ring
            .open_with_passphrase("a new passphrase")
            .unwrap()
            .unwrap(&wrapped)
            .unwrap(),
        vec![9u8; 64]
    );
}

#[test]
fn short_passphrases_are_refused() {
    assert_eq!(MIN_PASSPHRASE, 12);
    assert!(matches!(
        Keyring::setup("abcdefghijk", fast()),
        Err(KeyringError::WeakPassphrase)
    ));
    assert!(Keyring::setup("abcdefghijkl", fast()).is_ok());
}

#[test]
fn the_keyring_file_holds_nothing_usable_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (ring, _) = Keyring::setup("correct horse battery", fast()).unwrap();
    ring.save(dir.path()).unwrap();
    let text = std::fs::read_to_string(dir.path().join("keyring.json")).unwrap();
    assert!(!text.contains("correct horse"));
    let loaded = Keyring::load(dir.path()).unwrap();
    let wrapped = ring.wrap(&[1u8; 64]).unwrap();
    assert_eq!(
        *loaded
            .open_with_passphrase("correct horse battery")
            .unwrap()
            .unwrap(&wrapped)
            .unwrap(),
        vec![1u8; 64]
    );
}

/// A keyring whose public key was replaced with someone else's is refused when the passphrase or
/// the recovery key opens it, so that no more Space keys are wrapped to that key.
#[test]
fn a_keyring_with_someone_else_s_public_key_is_refused() {
    let (ring, recovery) = Keyring::setup("correct horse battery", fast()).unwrap();
    let (theirs, _) = Keyring::setup("the attacker's passphrase", fast()).unwrap();
    let mut v = serde_json::to_value(&ring).unwrap();
    v["public"] = serde_json::to_value(&theirs).unwrap()["public"].clone();
    let swapped: Keyring = serde_json::from_value(v).unwrap();
    assert!(swapped
        .open_with_passphrase("correct horse battery")
        .is_err());
    assert!(swapped.open_with_recovery(&recovery).is_err());
}
