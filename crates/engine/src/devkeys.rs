// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! A key store for development and tests, which protects nothing.
//!
//! It "wraps" a key by XOR with a random pad that lies in a file beside the state (readable by this
//! user only). Whoever can read the state folder can read the pad. In return it needs no Secure
//! Enclave and no Touch ID, and tests can imitate what happens with real hardware: a cancelled
//! prompt, a changed fingerprint, another Mac.
//!
//! Where it fits:
//! - It implements the trait `KeyStore`, as the Secure Enclave's store in `crates/keys-apple` does
//!   for the real app.
//! - It is compiled only with the feature `dev-keys`, which the developer's command line, the tests
//!   and the app's development builds turn on. The app refuses to compile with it in a release
//!   build.

use sealedoff_hypervisor::{KeyStore, PlatformError};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

/// The key store for development and tests. Its public fields and the functions that take a folder
/// are for tests and for the journeys of the Mac app.
pub struct DevKeyStore {
    /// The random pad. `None` if the folder was made by another "Mac": it has records, but the pad
    /// is gone.
    pad: std::sync::RwLock<Option<Vec<u8>>>,
    /// The state folder, in which the pad lies.
    dir: PathBuf,
    /// The reason given for each prompt, as Touch ID would have shown it. It is shared so that a
    /// test can keep a handle after the store has moved into the engine.
    pub prompts: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    /// Whether a session for Spaces that open *With SealedOff* is open. While it is, unwrapping
    /// such a key asks nothing.
    session: std::sync::atomic::AtomicBool,
    /// Whether this "Mac" has Touch ID (tests turn it off).
    pub has_touch_id: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Whether every prompt is answered with Cancel. For the records' key, use [`Self::refuse`]:
    /// that key is asked for before a test has a handle to set this field.
    pub refuse: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Whether the chip does not answer: a prompt then ends in an error that says nothing about the
    /// key.
    pub silent: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl DevKeyStore {
    /// Opens the store of state folder `dir`. A new pad is made if the folder has none and has no
    /// records either.
    pub fn open(dir: &Path) -> Result<Self, PlatformError> {
        let path: PathBuf = dir.join("dev-keystore.pad");
        let pad = match std::fs::read(&path) {
            Ok(p) if p.len() == 64 => Some(p),
            Err(_) if dir.join("state.root").exists() => None,
            _ => Some(new_pad(&path)?),
        };
        Ok(Self {
            pad: std::sync::RwLock::new(pad),
            dir: dir.to_path_buf(),
            prompts: Default::default(),
            session: Default::default(),
            has_touch_id: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
            refuse: Default::default(),
            silent: Default::default(),
        })
    }

    /// Makes state folder `dir` look as if it were now on another Mac.
    pub fn move_to_another_mac(dir: &Path) -> std::io::Result<()> {
        std::fs::remove_file(dir.join("dev-keystore.pad"))
    }

    /// Returns the pad. Fails if the folder was made by another "Mac".
    fn pad(&self) -> Result<Vec<u8>, PlatformError> {
        self.pad
            .read()
            .unwrap()
            .clone()
            .ok_or_else(|| PlatformError::Backend("this key was made by another computer".into()))
    }

    /// Sets whether the records' key is refused from now on, as if Touch ID were cancelled.
    pub fn refuse(dir: &Path, on: bool) -> std::io::Result<()> {
        let path = dir.join("dev-refuses");
        match on {
            true => std::fs::write(path, b""),
            false if path.exists() => std::fs::remove_file(path),
            false => Ok(()),
        }
    }

    /// Makes it look as if a fingerprint were added to or removed from the Mac, after which no key
    /// of a Touch ID period opens any more.
    pub fn change_fingerprints(dir: &Path) -> std::io::Result<()> {
        let path = dir.join("dev-fingerprints");
        let n: u64 = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0);
        std::fs::write(path, (n + 1).to_string())
    }

    /// Returns how often the fingerprints have changed.
    fn fingerprints(&self) -> u64 {
        std::fs::read_to_string(self.dir.join("dev-fingerprints"))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(0)
    }

    /// Derives the pad for the key of one Touch ID period from the store's pad and the period's
    /// random id. Returns `None` if the fingerprints have changed since the period began.
    fn period_pad(&self, period: &[u8]) -> Option<Vec<u8>> {
        use sha2::{Digest, Sha512};
        let (id, gen) = period.split_at_checked(16)?;
        let gen = u64::from_le_bytes(gen.try_into().ok()?);
        let pad = self.pad().ok()?;
        (gen == self.fingerprints()).then(|| {
            Sha512::new()
                .chain_update(b"sealedoff dev period v1\0")
                .chain_update(&pad)
                .chain_update(id)
                .finalize()
                .to_vec()
        })
    }

    /// Imitates a Touch ID prompt for `reason`, with the result that the test has set.
    fn prompt(&self, reason: &str) -> Result<(), PlatformError> {
        use std::sync::atomic::Ordering;
        if self.refuse.load(Ordering::SeqCst) {
            return Err(PlatformError::Cancelled);
        }
        self.prompts.lock().unwrap().push(reason.to_string());
        if self.silent.load(Ordering::SeqCst) {
            return Err(PlatformError::Backend("the chip did not answer".into()));
        }
        Ok(())
    }

    /// Combines `data` with the pad by XOR. The same step wraps and unwraps.
    fn xor(&self, data: &[u8]) -> Result<Vec<u8>, PlatformError> {
        let pad = self.pad()?;
        Ok(data
            .iter()
            .zip(pad.iter().cycle())
            .map(|(a, b)| a ^ b)
            .collect())
    }
}

/// Makes a new pad. It must be random: with a pad that anyone can recompute, every copy of the
/// state folder (a backup, a sync) would be a copy of the keys.
fn new_pad(path: &Path) -> Result<Vec<u8>, PlatformError> {
    let mut p = vec![0u8; 64];
    getrandom::fill(&mut p).map_err(|e| PlatformError::Backend(e.to_string()))?;
    write_private(path, &p).map_err(|e| PlatformError::Backend(e.to_string()))?;
    Ok(p)
}

/// Writes `bytes` to a new file that only this user can read. It replaces a damaged file of that
/// name.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let _ = std::fs::remove_file(path);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(bytes)
}

impl KeyStore for DevKeyStore {
    fn label(&self) -> &'static str {
        "development"
    }

    fn made_elsewhere(&self) -> bool {
        self.pad.read().unwrap().is_none()
    }

    fn start_here(&self) -> Result<(), PlatformError> {
        let mut pad = self.pad.write().unwrap();
        if pad.is_none() {
            *pad = Some(new_pad(&self.dir.join("dev-keystore.pad"))?);
        }
        Ok(())
    }

    /// Derives the records' key from the pad. It is therefore no better protected than the pad.
    fn integrity_key(&self) -> Result<Zeroizing<[u8; 32]>, PlatformError> {
        use sha2::{Digest, Sha256};
        if self.dir.join("dev-refuses").exists() {
            return Err(PlatformError::Cancelled);
        }
        let key = Sha256::new()
            .chain_update(b"sealedoff dev integrity v1\0")
            .chain_update(self.pad()?)
            .finalize();
        Ok(Zeroizing::new(key.into()))
    }

    fn wrap(&self, key: &[u8]) -> Result<Vec<u8>, PlatformError> {
        self.xor(key)
    }

    fn unwrap(&self, wrapped: &[u8], reason: &str) -> Result<Zeroizing<Vec<u8>>, PlatformError> {
        self.prompt(reason)?;
        self.xor(wrapped).map(Zeroizing::new)
    }

    fn unwrap_in_session(
        &self,
        wrapped: &[u8],
        reason: &str,
    ) -> Result<Zeroizing<Vec<u8>>, PlatformError> {
        use std::sync::atomic::Ordering;
        if !self.session.load(Ordering::SeqCst) {
            self.prompt(reason)?;
            self.session.store(true, Ordering::SeqCst);
        }
        self.xor(wrapped).map(Zeroizing::new)
    }

    fn end_session(&self) {
        self.session
            .store(false, std::sync::atomic::Ordering::SeqCst);
    }

    fn biometry(&self) -> bool {
        self.has_touch_id.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn new_period_key(&self) -> Result<Vec<u8>, PlatformError> {
        if !self.biometry() {
            return Err(PlatformError::Backend("no Touch ID".into()));
        }
        let mut id = vec![0u8; 16];
        getrandom::fill(&mut id).map_err(|e| PlatformError::Backend(e.to_string()))?;
        id.extend_from_slice(&self.fingerprints().to_le_bytes());
        Ok(id)
    }

    fn period_wrap(&self, period: &[u8], key: &[u8]) -> Result<Vec<u8>, PlatformError> {
        let pad = self.period_pad(period).ok_or(PlatformError::KeyGone)?;
        Ok(key
            .iter()
            .zip(pad.iter().cycle())
            .map(|(a, b)| a ^ b)
            .collect())
    }

    fn period_unwrap(
        &self,
        period: &[u8],
        wrapped: &[u8],
        reason: &str,
    ) -> Result<Zeroizing<Vec<u8>>, PlatformError> {
        let pad = self.period_pad(period).ok_or(PlatformError::KeyGone)?;
        self.prompt(reason)?;
        let key = wrapped.iter().zip(pad.iter().cycle()).map(|(a, b)| a ^ b);
        Ok(Zeroizing::new(key.collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn the_pad_is_random_and_private() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let (sa, sb) = (
            DevKeyStore::open(a.path()).unwrap(),
            DevKeyStore::open(b.path()).unwrap(),
        );
        assert_ne!(
            sa.pad().unwrap(),
            sb.pad().unwrap(),
            "two state folders never share a pad"
        );
        let mode = std::fs::metadata(a.path().join("dev-keystore.pad"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        // Reopening the store uses the same pad, so keys wrapped before can still be unwrapped.
        let key = [7u8; 64];
        let wrapped = sa.wrap(&key).unwrap();
        assert_eq!(
            DevKeyStore::open(a.path())
                .unwrap()
                .unwrap(&wrapped, "t")
                .unwrap()[..],
            key
        );
    }
}
