// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks the key store against this Mac's real Secure Enclave.
//!
//! Most tests use a key that asks nobody, since a test can't give a finger. A few make the
//! product's own key, which shows no prompt as long as nothing is unwrapped. What needs a finger is
//! tried by hand. On a Mac without a Secure Enclave each test prints that it did not run.
//!
//! Where it fits:
//! - The key store is `src/se.rs`, with `src/se.swift`. Asking for a finger is tested in
//!   `src/finger.rs`.

#![cfg(target_os = "macos")]

use sealedoff_hypervisor::{KeyStore, PlatformError};
use sealedoff_keys_apple::SecureEnclaveKeyStore;

/// A wrapped key does not contain the key, and opens again, also after the engine has been
/// restarted.
#[test]
fn a_space_key_round_trips_through_the_secure_enclave() {
    if !has_chip() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let ks = SecureEnclaveKeyStore::open(dir, false).unwrap();
    let key: Vec<u8> = (0..64).collect();
    let wrapped = ks.wrap(&key).unwrap();
    assert!(
        !wrapped.windows(16).any(|w| w == &key[..16]),
        "no plaintext in the wrapped key"
    );
    assert_eq!(ks.unwrap(&wrapped, "open Work").unwrap()[..], key);

    // As after a restart: the stored key is read from its file.
    let again = SecureEnclaveKeyStore::open(dir, false).unwrap();
    assert_eq!(again.unwrap(&wrapped, "open Work").unwrap()[..], key);
}

/// Each Touch ID period has a key of its own, and a key wrapped for one does not open with
/// another's.
#[test]
fn a_touch_id_period_key_wraps_and_another_period_opens_nothing() {
    if !has_chip() {
        return;
    }
    // In the product a period key asks for Touch ID; here it asks nobody.
    let ks = SecureEnclaveKeyStore::open(tempfile::tempdir().unwrap().path(), false).unwrap();
    let (p1, p2) = (ks.new_period_key().unwrap(), ks.new_period_key().unwrap());
    assert_ne!(p1, p2);
    let wrapped = ks.period_wrap(&p1, &[5u8; 64]).unwrap();
    assert_eq!(
        ks.period_unwrap(&p1, &wrapped, "open Money").unwrap()[..],
        vec![5u8; 64]
    );
    assert!(matches!(
        ks.period_unwrap(&p2, &wrapped, "open Money"),
        Err(PlatformError::KeyGone)
    ));
    // In a session, the store's main key opens the same wraps as without one.
    let w = ks.wrap(&[6u8; 64]).unwrap();
    assert_eq!(
        ks.unwrap_in_session(&w, "open Work").unwrap()[..],
        vec![6u8; 64]
    );
    ks.end_session();
}

#[test]
fn a_different_secure_enclave_key_cannot_unwrap() {
    if !has_chip() {
        return;
    }
    let a = SecureEnclaveKeyStore::open(tempfile::tempdir().unwrap().path(), false).unwrap();
    let b = SecureEnclaveKeyStore::open(tempfile::tempdir().unwrap().path(), false).unwrap();
    let wrapped = a.wrap(&[7u8; 64]).unwrap();
    assert!(b.unwrap(&wrapped, "open Work").is_err());
}

#[test]
fn a_tampered_wrapped_key_is_refused() {
    if !has_chip() {
        return;
    }
    let ks = SecureEnclaveKeyStore::open(tempfile::tempdir().unwrap().path(), false).unwrap();
    let mut wrapped = ks.wrap(&[7u8; 64]).unwrap();
    let last = wrapped.len() - 1;
    wrapped[last] ^= 1;
    assert!(ks.unwrap(&wrapped, "open Work").is_err());
}

/// Prints why the running test did not run, directly to the error output: the test harness shows
/// nothing that a passing test prints.
fn not_run(why: &str) {
    use std::io::Write;
    let test = std::thread::current();
    let name = test.name().unwrap_or("a test");
    let _ = writeln!(std::io::stderr(), "NOT RUN: {name}: {why}");
}

/// Returns whether this Mac has a Secure Enclave, and prints that the test did not run if it has
/// none.
fn has_chip() -> bool {
    let tried = SecureEnclaveKeyStore::open(tempfile::tempdir().unwrap().path(), false);
    // Any other failure is left for the test itself to find.
    let has =
        !matches!(tried, Err(PlatformError::Backend(why)) if why.contains("no Secure Enclave"));
    if !has {
        not_run("no Secure Enclave");
    }
    has
}

/// The key for the records is computed by the chip. Files beside it neither change it nor reveal
/// it, not even a wrap that somebody made with the public key.
#[test]
fn a_planted_wrap_never_becomes_the_integrity_key() {
    if !has_chip() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let ks = SecureEnclaveKeyStore::open(dir, false).unwrap();
    let k = ks.integrity_key().unwrap();
    let mine = ks.wrap(&[9u8; 32]).unwrap();
    for f in ["integrity.wrapped", "integrity-touchid.wrapped"] {
        std::fs::write(dir.join(f), &mine).unwrap();
    }
    let again = SecureEnclaveKeyStore::open(dir, false).unwrap();
    assert_eq!(
        again.integrity_key().unwrap(),
        k,
        "the same key every start"
    );
    for f in std::fs::read_dir(dir).unwrap() {
        let bytes = std::fs::read(f.unwrap().path()).unwrap();
        assert!(!bytes.windows(16).any(|w| w == &k[..16]), "kept on disk");
    }
}

/// A whole attack: another program of the user chooses a key, leaves a wrap of it in the state
/// folder, changes a record, and seals everything again with its own key. None of it is trusted.
#[test]
fn records_sealed_again_by_another_process_are_untrusted() {
    if !has_chip() {
        return;
    }
    use sealedoff_engine::sealed::{Record, StateRoot};
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let ks = SecureEnclaveKeyStore::open(dir, false).unwrap();
    let root = StateRoot::open(dir, Some(*ks.integrity_key().unwrap()));
    root.write("spaces.json", b"airgapped").unwrap();

    // The attack.
    let theirs = [9u8; 32];
    for f in ["integrity.wrapped", "integrity-touchid.wrapped"] {
        std::fs::write(dir.join(f), ks.wrap(&theirs).unwrap()).unwrap();
    }
    std::fs::remove_file(dir.join("state.root")).unwrap();
    let forged = StateRoot::open(dir, Some(theirs));
    forged.write("spaces.json", b"normal internet").unwrap();
    assert!(matches!(forged.read("spaces.json"), Record::Trusted(_)));

    let ks = SecureEnclaveKeyStore::open(dir, false).unwrap();
    let root = StateRoot::open(dir, Some(*ks.integrity_key().unwrap()));
    assert!(!root.usable());
    assert!(matches!(root.read("spaces.json"), Record::Untrusted(_)));
}

/// A key that opens without the user is refused when it lies in the place of the product's key. The
/// product's own key is accepted. Neither shows a prompt.
#[test]
fn a_product_store_refuses_a_key_that_needs_nobody() {
    if !has_chip() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    SecureEnclaveKeyStore::open(dir, true).expect("a new product key");
    SecureEnclaveKeyStore::open(dir, true).expect("the same one again");
    SecureEnclaveKeyStore::open(dir, false).unwrap();
    std::fs::copy(
        dir.join("secure-enclave-no-presence.key"),
        dir.join("secure-enclave.key"),
    )
    .unwrap();
    assert!(SecureEnclaveKeyStore::open(dir, true).is_err());
}

/// The product's period key is made without a prompt, and passes the check that it asks for a
/// finger.
#[test]
fn a_product_period_key_is_made_where_there_is_a_finger() {
    if !has_chip() {
        return;
    }
    let ks = SecureEnclaveKeyStore::open(tempfile::tempdir().unwrap().path(), true).unwrap();
    if !ks.biometry() {
        return not_run("no Touch ID with a finger enrolled");
    }
    ks.new_period_key().unwrap();
}

/// A key that asks nobody has a file of its own, never the one from which the product loads its
/// key.
#[test]
fn a_key_without_touch_id_never_takes_the_product_s_file() {
    if !has_chip() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    SecureEnclaveKeyStore::open(dir, false).unwrap();
    assert!(dir.join("secure-enclave-no-presence.key").exists());
    assert!(!dir.join("secure-enclave.key").exists());
}

/// The key for the records is the same at every start for one state folder, and different for
/// another. The key used here asks nobody; the product's asks the user.
#[test]
fn the_integrity_key_is_stable_and_per_state_folder() {
    if !has_chip() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    let a = SecureEnclaveKeyStore::open(dir, false)
        .unwrap()
        .integrity_key()
        .unwrap();
    let again = SecureEnclaveKeyStore::open(dir, false)
        .unwrap()
        .integrity_key()
        .unwrap();
    assert_eq!(a, again);
    assert_ne!(*a, [0u8; 32]);
    let other = SecureEnclaveKeyStore::open(tempfile::tempdir().unwrap().path(), false)
        .unwrap()
        .integrity_key()
        .unwrap();
    assert_ne!(a, other);
}

/// A key of another chip is recognised, kept, and replaced only when the user starts here. A key
/// with one changed byte stands for it, because no second Mac is at hand; the chip refuses both.
#[test]
fn a_key_this_chip_cannot_use_is_another_mac_s_until_it_starts_here() {
    if !has_chip() {
        return;
    }
    for presence in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        drop(SecureEnclaveKeyStore::open(dir, presence).unwrap());
        let name = if presence {
            "secure-enclave.key"
        } else {
            "secure-enclave-no-presence.key"
        };
        let mine = std::fs::read(dir.join(name)).unwrap();
        let mut other = mine.clone();
        // This byte is in the encrypted private part, so the blob can still be read as one.
        let at = other.len() / 2;
        other[at] ^= 0x55;
        std::fs::write(dir.join(name), &other).unwrap();
        let ks = SecureEnclaveKeyStore::open(dir, presence).unwrap();
        assert!(ks.made_elsewhere());
        assert!(ks.wrap(&[7u8; 64]).is_err() && ks.integrity_key().is_err());
        assert_eq!(std::fs::read(dir.join(name)).unwrap(), other, "untouched");
        ks.start_here().unwrap();
        assert!(!ks.made_elsewhere());
        ks.wrap(&[7u8; 64]).unwrap();
        // The other Mac's key is kept, and this Mac's is found at the next start.
        assert_eq!(
            std::fs::read(dir.join(format!("{name}.other-1"))).unwrap(),
            other
        );
        let again = SecureEnclaveKeyStore::open(dir, presence).unwrap();
        assert!(!again.made_elsewhere());
    }
    // A folder with records but without a key came from another Mac too.
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path();
    std::fs::write(dir.join("state.root"), b"{}").unwrap();
    assert!(SecureEnclaveKeyStore::open(dir, true)
        .unwrap()
        .made_elsewhere());
    assert!(!dir.join("secure-enclave.key").exists());
}
