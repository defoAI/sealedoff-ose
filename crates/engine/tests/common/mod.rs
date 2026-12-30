// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Sets up what every test in this folder starts from: an engine on the fake hypervisor.
//!
//! The engine works on a temporary state folder with two tiny images and the development key store,
//! so no virtual machine starts and the Secure Enclave is not used.
//!
//! Where it fits:
//! - Every file in `tests/` includes this one and is a program of its own. The engine itself comes
//!   from `src/testkit.rs`.

#![allow(dead_code)] // Each suite is a program of its own, and none uses all of this.

use sealedoff_engine::devkeys::DevKeyStore;
#[allow(unused_imports)] // As above.
pub use sealedoff_engine::testkit::{base, manager};
use sealedoff_engine::{testkit, SpaceManager};
use sealedoff_hypervisor::{Hypervisor, KeyStore};
use sealedoff_keyring::KdfParams;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Opens an engine on the caller's own hypervisor, to look into it or to make it fail.
pub fn manager_on(dir: &Path, hv: impl Hypervisor + 'static) -> SpaceManager {
    manager_with(dir, hv, DevKeyStore::open(dir).unwrap())
}

/// Opens an engine on the caller's own hypervisor and key store.
pub fn manager_with(
    dir: &Path,
    hv: impl Hypervisor + 'static,
    keys: impl KeyStore + 'static,
) -> SpaceManager {
    testkit::open(dir, Box::new(hv), Box::new(keys))
}

/// Returns settings for hashing a password that take no time. The real ones are slow on purpose.
pub fn fast_kdf() -> KdfParams {
    KdfParams {
        memory_kib: 64,
        iterations: 1,
        parallelism: 1,
    }
}

/// Counts the lines with `key` in the Audit log.
pub fn lines(m: &SpaceManager, key: &str) -> usize {
    let entries = m.audit().entries;
    entries.iter().filter(|e| e.entry.key == key).count()
}

/// Waits until `f` is true, which another thread brings about. Fails after five seconds, with
/// `what` as the message.
pub fn soon(what: &str, f: impl Fn() -> bool) {
    let until = Instant::now() + Duration::from_secs(5);
    while !f() {
        assert!(Instant::now() < until, "{what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Returns every file under `dir`.
pub fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        match e.path().is_dir() {
            true => out.extend(walk(&e.path())),
            false => out.push(e.path()),
        }
    }
    out
}

/// Changes the sealed record `rel` of `dir` as an engine of another version might have written it:
/// its seal holds.
pub fn rewrite(dir: &Path, rel: &str, change: impl FnOnce(&mut serde_json::Value)) {
    use sealedoff_engine::sealed::{Record, StateRoot};
    let key = DevKeyStore::open(dir).unwrap().integrity_key().unwrap();
    let root = StateRoot::open(dir, Some(*key));
    let Record::Trusted(bytes) = root.read(rel) else {
        panic!("{rel} is not sealed")
    };
    let mut v = serde_json::from_slice(&bytes).unwrap();
    change(&mut v);
    root.write(rel, &serde_json::to_vec(&v).unwrap()).unwrap();
}

/// Returns the text of record `rel`, or of the Audit log, decrypted. Its seal is not checked.
pub fn text_of(dir: &Path, rel: &str) -> String {
    let key = DevKeyStore::open(dir).unwrap().integrity_key().unwrap();
    sealedoff_engine::sealed::StateRoot::open(dir, Some(*key)).text_of(rel)
}
