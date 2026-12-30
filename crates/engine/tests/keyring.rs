// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests opening Spaces with the master password or the recovery key when Touch ID can't.
//!
//! Each Space's key is also sealed to the keyring, which these two secrets open.
//!
//! Where it fits:
//! - The code is in `src/keyring.rs` and `src/keybind.rs`; the cryptography is the crate
//!   `sealedoff_keyring`. Getting back in on another Mac is tested in `getback.rs`.

mod common;

use common::*;
use sealedoff_engine::kinds::Kind;
use sealedoff_engine::*;

/// Both secrets open the Space, a wrong password does not, and deleting the Space deletes this wrap
/// of its key too.
#[test]
fn a_space_opens_with_the_master_password_or_the_recovery_key_when_touch_id_cannot() {
    use sealedoff_keyring::{Keyring, RecoveryKey};
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let (ring, recovery) = Keyring::setup("correct horse battery", fast_kdf()).unwrap();
    m.set_keyring(ring);
    let id = m.create(Kind::Money, None).unwrap().id;
    assert!(m
        .start_with_master_password(&id, "wrong password!")
        .is_err());
    m.start_with_master_password(&id, "correct horse battery")
        .unwrap();
    m.lock(&id).unwrap();
    m.start_with_recovery(&id, &RecoveryKey::parse(&recovery.display()).unwrap())
        .unwrap();
    m.lock(&id).unwrap();
    m.delete(&id).unwrap();
    assert!(!dir
        .path()
        .join("keys")
        .join(format!("{id}.fallback"))
        .exists());
}

/// Setting up the master password covers running Spaces at once and locked ones the next time they
/// open. The keyring is found again after a restart, and the files are readable only by the user.
#[test]
fn the_master_password_set_up_later_covers_every_space_with_a_key() {
    use sealedoff_keyring::RecoveryKey;
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    assert!(!m.has_keyring());
    let open = m.create(Kind::Work, None).unwrap().id;
    let locked = m.create(Kind::Money, None).unwrap().id;
    m.start(&open).unwrap();

    assert!(
        m.set_up_keyring_with("short", fast_kdf()).is_err(),
        "too short"
    );
    let recovery = m
        .set_up_keyring_with("correct horse battery", fast_kdf())
        .unwrap();
    assert!(matches!(
        m.set_up_keyring_with("another password", fast_kdf()),
        Err(EngineError::KeyringExists)
    ));
    // The running Space is covered now. The locked one is listed as not covered until it opens with
    // Touch ID.
    assert_eq!(m.without_fallback(), vec![locked.clone()]);
    assert!(matches!(
        m.start_with_master_password(&locked, "correct horse battery"),
        Err(EngineError::NoFallback(_))
    ));
    m.start(&locked).unwrap();
    assert!(m.without_fallback().is_empty());
    m.lock(&open).unwrap();
    m.lock(&locked).unwrap();
    for f in [
        "keyring.json",
        &format!("keys/{locked}.wrapped"),
        &format!("keys/{locked}.fallback"),
    ] {
        let mode = std::fs::metadata(dir.path().join(f))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0, "{f} is private");
    }

    // After a restart, as on a new Mac or after the Secure Enclave was reset, the keyring is
    // loaded, and the master password or the recovery key opens both.
    drop(m);
    let mut m = manager(dir.path());
    assert!(m.has_keyring());
    assert!(matches!(
        m.start_with_master_password(&open, "wrong password!"),
        Err(EngineError::Keyring(_))
    ));
    m.start_with_master_password(&open, "correct horse battery")
        .unwrap();
    m.start_with_recovery(&locked, &RecoveryKey::parse(&recovery.display()).unwrap())
        .unwrap();
}

/// A Space that forgets and is paused goes on only with the right master password.
#[test]
fn a_paused_space_resumes_only_for_the_right_master_password() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.set_up_keyring_with("correct horse battery", fast_kdf())
        .unwrap();
    let incognito = m.create(Kind::Incognito, None).unwrap();
    assert!(incognito.disposable, "Incognito forgets when closed");
    m.start(&incognito.id).unwrap();
    m.lock(&incognito.id).unwrap();
    assert!(m.is_paused(&incognito.id));
    assert!(m
        .start_with_master_password(&incognito.id, "anything at all")
        .is_err());
    assert!(m.is_paused(&incognito.id));
    m.start_with_master_password(&incognito.id, "correct horse battery")
        .unwrap();
    assert!(!m.is_paused(&incognito.id));
}

/// The first run may start over with a new keyring, but only before a Space's key depends on the
/// old one.
#[test]
fn onboarding_can_replace_a_keyring_only_while_nothing_is_sealed_to_it() {
    // A recovery key that was shown but never confirmed, because the app quit, is replaced. Once
    // there is a Space, the keyring protects its key and stays.
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.prove_key_store("turn on Touch ID").unwrap();
    let first = m
        .set_up_keyring_with("correct horse battery", fast_kdf())
        .unwrap();
    m.drop_unused_keyring().unwrap();
    assert!(!m.has_keyring());
    let second = m
        .set_up_keyring_with("correct horse battery", fast_kdf())
        .unwrap();
    assert_ne!(first.display(), second.display(), "a new key");
    let v = m.first_run().unwrap().unwrap();
    assert!(matches!(
        m.drop_unused_keyring(),
        Err(EngineError::KeyringExists)
    ));
    assert!(m.has_keyring());
    // A Space made after the keyring opens with the master password, even if Touch ID never opened
    // it.
    assert!(
        m.without_fallback().is_empty(),
        "{:?}",
        m.without_fallback()
    );
    m.start_with_master_password(&v.id, "correct horse battery")
        .unwrap();
    m.lock(&v.id).unwrap();
}

/// A new recovery key counts beside the old one until the user confirms having kept it; then it
/// replaces the old one.
#[test]
fn a_new_recovery_key_replaces_the_old_one_and_opens_every_space() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    let old = m
        .set_up_keyring_with("lantern velvet orbit mango", fast_kdf())
        .unwrap();
    let ring = m.keyring_to_open().unwrap();
    assert!(ring.open_with_typed("not the password at all").is_err());
    let (proof, _) = ring.open_with_typed("lantern velvet orbit mango").unwrap();
    // A new key that was shown but not confirmed: also after a restart, both keys work, and nothing
    // says that the new one was kept.
    let _ = m.new_recovery_key(&proof).unwrap();
    m.drop_new_recovery_key().unwrap();
    let new = m.new_recovery_key(&proof).unwrap();
    drop(m);
    let mut m = manager(dir.path());
    let ring = m.keyring_to_open().unwrap();
    assert!(ring.open_with_recovery(&old).is_ok() && ring.open_with_recovery(&new).is_ok());
    assert!(m.recovery().later && m.recovery().kept_at.is_none());
    // Once the user confirms it, only the new key works.
    m.keep_recovery_key().unwrap();
    assert!(!m.recovery().later && m.recovery().kept_at.is_some());
    let ring = m.keyring_to_open().unwrap();
    assert!(ring.open_with_recovery(&old).is_err() && ring.open_with_recovery(&new).is_ok());
    assert_ne!(old.display(), new.display());
    drop(m);
    let m = manager(dir.path());
    assert!(
        m.has_keyring(),
        "the keyring is sealed and trusted after the change"
    );
    assert!(m
        .engine_report()
        .checks
        .iter()
        .any(|c| c.id == "records" && c.ok));
    assert!(m
        .audit()
        .entries
        .iter()
        .any(|e| e.entry.key == "feed.keys.recovery"));
}
