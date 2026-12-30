// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Sets up the master password and the recovery key, and tells which Spaces they do not open yet.
//!
//! Touch ID opens the Spaces on this Mac only. The master password and the recovery key are the
//! other way in, also after a repair or on a new Mac. Both open the *keyring*, whose key every
//! Space's key is wrapped for a second time, except a Space with its own password.
//!
//! Where it fits:
//! - Called by the first run (`crates/host/src/engine/onboarding.rs`) and by the page for
//!   passwords (`waysin.rs`).
//! - Changing or replacing them later is in `getback.rs`; wrapping a Space's key is in
//!   `keybind.rs`.
//! - How a password becomes a key is in `crates/keyring`.

use crate::error::said;
use crate::{EngineError, SpaceManager};

/// What the records' key begins with before it is wrapped, so that no Space's key can pass for it.
pub(crate) const RECORDS_PREFIX: &[u8] = b"\0records\0";

/// The content of `records.key`: for each keyring, by its public key, the records' keys wrapped to it.
/// During a move there are two, the old computer's and the new one's, because some records are under
/// one and some under the other.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct RecordsKeys(std::collections::BTreeMap<String, Vec<String>>);

impl RecordsKeys {
    /// Adds the records' key `key`, wrapped to `ring`.
    pub(crate) fn add(
        &mut self,
        ring: &sealedoff_keyring::Keyring,
        key: &[u8; 32],
    ) -> Result<(), EngineError> {
        let bound = zeroize::Zeroizing::new([RECORDS_PREFIX, &key[..]].concat());
        let wraps = self.0.entry(crate::hex(ring.public())).or_default();
        wraps.push(crate::hex(&ring.wrap(&bound)?));
        Ok(())
    }

    /// Returns every key that `fallback` opens.
    pub(crate) fn open(
        &self,
        fallback: &sealedoff_keyring::Fallback,
    ) -> Vec<zeroize::Zeroizing<[u8; 32]>> {
        let open = |w: &String| {
            let raw = fallback.unwrap(&crate::sealed::unhex(w)?).ok()?;
            let key = raw.strip_prefix(RECORDS_PREFIX)?;
            Some(zeroize::Zeroizing::new(<[u8; 32]>::try_from(key).ok()?))
        };
        self.0.values().flatten().filter_map(open).collect()
    }
}

impl SpaceManager {
    /// Uses this keyring for every new Space key. For tests: it is not saved.
    #[cfg(any(test, feature = "dev-keys"))]
    pub fn set_keyring(&mut self, keyring: sealedoff_keyring::Keyring) {
        self.keyring = Some(keyring);
    }

    /// Returns whether the master password and the recovery key are set up (SE-2, SE-5).
    pub fn has_keyring(&self) -> bool {
        self.keyring.is_some()
    }

    /// Sets up the master password (SE-2) and makes the recovery key (SE-5), which is returned to
    /// be shown once and is not stored. Running Spaces are covered at once, and a stopped one when
    /// Touch ID next opens it ([`Self::without_fallback`] lists those). Fails if a keyring exists
    /// already.
    pub fn set_up_keyring(
        &mut self,
        password: &str,
    ) -> Result<sealedoff_keyring::RecoveryKey, EngineError> {
        self.set_up(password, sealedoff_keyring::KdfParams::standard())
    }

    /// Deletes a keyring that protects nothing yet. The first run needs this when the app quit
    /// after it had shown a recovery key but before the user confirmed it: a new key is then made.
    /// Fails if any Space exists, because the keyring then guards real keys.
    pub fn drop_unused_keyring(&mut self) -> Result<(), EngineError> {
        if self.keyring.is_none() {
            return Ok(());
        }
        if self.spaces.values().any(|r| !r.throwaway) {
            return Err(EngineError::KeyringExists);
        }
        self.root.remove("keyring.json")?;
        self.root.remove(crate::sealed::RECORDS_KEY)?;
        self.keyring = None;
        Ok(())
    }

    /// Asks the key store to wrap something and unwrap it again. The first run does this so that
    /// the user has seen the Touch ID prompt, and the key is known to work before any Space depends
    /// on it.
    pub fn prove_key_store(&self, reason: &str) -> Result<(), EngineError> {
        self.require_terms()?;
        let mut probe = zeroize::Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut probe[..]).map_err(EngineError::Random)?;
        let wrapped = self.keys.wrap(&probe[..])?;
        let back = self.keys.unwrap(&wrapped, reason)?;
        if back.as_slice() != &probe[..] {
            return Err(EngineError::KeyStoreWrong);
        }
        Ok(())
    }

    /// Does the same as [`Self::set_up_keyring`], with a work factor light enough for tests.
    #[cfg(any(test, feature = "dev-keys"))]
    pub fn set_up_keyring_with(
        &mut self,
        password: &str,
        kdf: sealedoff_keyring::KdfParams,
    ) -> Result<sealedoff_keyring::RecoveryKey, EngineError> {
        self.set_up(password, kdf)
    }

    /// Writes the key of the records, wrapped to each of `rings`, so that the master password and the
    /// recovery key open the records on another computer too.
    pub(crate) fn keep_records_key(
        &self,
        rings: &[&sealedoff_keyring::Keyring],
    ) -> Result<(), EngineError> {
        let Some(key) = self.root.records_key() else {
            return Ok(());
        };
        let mut wraps = RecordsKeys::default();
        for ring in rings {
            wraps.add(ring, &key)?;
        }
        Ok(self
            .root
            .write(crate::sealed::RECORDS_KEY, &serde_json::to_vec(&wraps)?)?)
    }

    /// Returns whether the records' key is kept for `ring`, and for no other.
    pub(crate) fn records_key_is_for(&self, ring: &sealedoff_keyring::Keyring) -> bool {
        let crate::sealed::Record::Trusted(b) = self.root.read(crate::sealed::RECORDS_KEY) else {
            return false;
        };
        let wraps: RecordsKeys = serde_json::from_slice(&b).unwrap_or_default();
        let of = crate::hex(ring.public());
        wraps.0.len() == 1 && wraps.0.get(&of).is_some_and(|w| w.len() == 1)
    }

    /// Writes `ring`, sealed, as the keyring of this folder. If it fails, the old one still holds.
    pub(crate) fn keep_ring(
        &mut self,
        ring: sealedoff_keyring::Keyring,
    ) -> Result<(), EngineError> {
        // First the records' key for both, so that whichever keyring is there after a crash opens it.
        let both: Vec<_> = [Some(&ring), self.keyring.as_ref()]
            .into_iter()
            .flatten()
            .collect();
        self.keep_records_key(&both)?;
        self.root
            .write("keyring.json", &serde_json::to_vec_pretty(&ring)?)?;
        // From here on the new one holds, so nothing below may fail. The next start tries again.
        let only = self.keep_records_key(&[&ring]);
        crate::error::said(
            "the records' key is still kept for the old keyring too",
            only,
        );
        self.keyring = Some(ring);
        self.root.set_plain(false);
        Ok(())
    }

    /// Makes the keyring, writes it, and covers the Spaces that are running.
    fn set_up(
        &mut self,
        password: &str,
        kdf: sealedoff_keyring::KdfParams,
    ) -> Result<sealedoff_keyring::RecoveryKey, EngineError> {
        self.require_terms()?;
        if self.keyring.is_some() {
            return Err(EngineError::KeyringExists);
        }
        if self.held.is_some() && self.spaces.values().any(|r| !r.throwaway) {
            return Err(EngineError::KeyringHeld);
        }
        let (ring, recovery) = sealedoff_keyring::Keyring::setup(password, kdf)?;
        self.keep_ring(ring)?;
        let running: Vec<String> = self.running.keys().cloned().collect();
        // The keyring is saved. From here on no failure may end the setup, because the recovery
        // key, which is returned below, would be lost. A Space that can't be covered now is covered
        // when it next opens.
        for id in running {
            said(
                format_args!("{id}: not yet covered by the master password"),
                self.cover_running(&id),
            );
        }
        Ok(recovery)
    }

    /// Returns the Spaces with a stored key that the master password and the recovery key don't
    /// open yet.
    pub fn without_fallback(&self) -> Vec<String> {
        if self.keyring.is_none() {
            return Vec::new();
        }
        self.spaces
            .keys()
            .filter(|id| self.key_path(id).exists() && !self.fallback_path(id).exists())
            .cloned()
            .collect()
    }
}
