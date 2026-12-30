// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Stores a Space's key, opens it, and makes sure that a Space gets its own key and no other.
//!
//! A key is never on disk as it is. It is *wrapped*: encrypted for this Mac's Secure Enclave
//! (`keys/<id>.wrapped`) and, if there is a master password, a second time for the keyring
//! (`keys/<id>.fallback`). Somebody who can write to the state folder could exchange these files.
//! Two things stand against that. A wrap holds the Space's id beside the key, so another Space's
//! file is refused. And the sealed record of the Space keeps a *mark* of the key itself, so a wrap
//! that somebody made for this Space around a key of their own is refused too.
//!
//! How it works:
//! - `store_key` wraps a new key and returns its mark.
//! - `open_key` opens a Space's key in the way the caller asks for ([`Unlock`]), and `unbind`
//!   checks it. No stored key is used without that check.
//! - `key_worked` is called once the disk has opened. It brings old wraps and records to the
//!   present form.
//! - A Space that forgets runs with a new key each time, which must not reach any file.
//!   `may_be_written` refuses it. Its stored key encrypts nothing and only serves to ask for Touch
//!   ID or a password.
//!
//! Where it fits:
//! - `start.rs` opens keys, `create.rs` and `macs.rs` store them, and `getback.rs` wraps them again
//!   on another Mac.
//! - A Space's own password is in `opening.rs`, and the keyring's format in `crates/keyring`. The
//!   Secure Enclave is behind the trait `KeyStore`.

use crate::{write_private, EngineError, SpaceManager, SpaceRecord};
use sealedoff_storage::VolumeKey;
use std::fs;
use std::path::PathBuf;
use zeroize::Zeroizing;

/// The beginning of what is wrapped. The Space's id, a zero byte and the key follow it.
const KEY_TAG: &[u8] = b"sealedoff space key v2\0";
/// The length of a volume key. An opened wrap of just this length is an old one, which holds the
/// key without the Space's id.
const KEY_BYTES: usize = 64;

/// Returns `key` in the form that a wrap for Space `id` holds.
pub(crate) fn bind_key(id: &str, key: &[u8]) -> Zeroizing<Vec<u8>> {
    // The buffer has room for everything from the start, because growing would leave a part of the
    // key in memory.
    let mut v = Zeroizing::new(Vec::with_capacity(KEY_TAG.len() + id.len() + 1 + key.len()));
    v.extend_from_slice(KEY_TAG);
    v.extend_from_slice(id.as_bytes());
    v.push(0);
    v.extend_from_slice(key);
    v
}

/// What an opened wrap holds.
pub(crate) enum Bound {
    /// This Space's key.
    Ok(Zeroizing<Vec<u8>>),
    /// A key without a Space's id, as old wraps have it.
    Legacy(Zeroizing<Vec<u8>>),
    /// Another Space's key, or something else.
    Other,
}

/// Reads `raw`, an opened wrap that was found in the place of Space `id`'s.
pub(crate) fn unbind_key(id: &str, raw: &[u8]) -> Bound {
    match raw.strip_prefix(KEY_TAG) {
        Some(rest) => match rest.iter().position(|b| *b == 0) {
            Some(n) if &rest[..n] == id.as_bytes() => {
                Bound::Ok(Zeroizing::new(rest[n + 1..].to_vec()))
            }
            _ => Bound::Other,
        },
        None if raw.len() == KEY_BYTES => Bound::Legacy(Zeroizing::new(raw.to_vec())),
        None => Bound::Other,
    }
}

/// The two secrets that open what the keyring covers when Touch ID can't be used.
#[derive(Clone, Copy)]
pub enum Secret<'a> {
    MasterPassword(&'a str),
    Recovery(&'a sealedoff_keyring::RecoveryKey),
}

/// How a Space's key is to be opened.
pub(crate) enum Unlock<'a> {
    /// The key store asks for Touch ID or the user's Mac password.
    KeyStore,
    /// The Space is being restarted with the key it was running with. The key has not left the
    /// engine, so Touch ID is not needed again.
    Held(VolumeKey),
    /// A Space's own password.
    Own(&'a str),
    /// The master password or the recovery key.
    Fallback(Secret<'a>),
}

/// A Space's key that was opened and found to be its own. It is wiped when this is dropped.
pub(crate) struct OpenedKey {
    pub(crate) key: VolumeKey,
    /// Whether its wrap is an old one without the Space's id, which [`SpaceManager::key_worked`]
    /// then writes again.
    unnamed: bool,
    /// Whether it came out of a wrap; otherwise it is the key the Space was running with.
    pub(crate) stored: bool,
}

/// Returns the reason that the Touch ID prompt shows: the app's string `key`, about `name`.
pub(crate) fn touch(key: &str, name: &str) -> String {
    sealedoff_words::Words::load().t(key, &[("name", name)])
}

impl SpaceManager {
    /// Checks that `bytes`, a key in the form of a wrap, may be written for Space `id`. Refuses the
    /// key that a Space that forgets runs with: that key is in memory only, so that a copy of the
    /// Space's files is worthless once it has stopped. Every function that writes a Space's key
    /// must call this.
    pub(crate) fn may_be_written(&self, id: &str, bytes: &[u8]) -> Result<(), EngineError> {
        let (Some(record), Some(run)) = (self.spaces.get(id), self.running.get(id)) else {
            return Ok(());
        };
        if (record.disposable || record.throwaway) && bytes.ends_with(run.key.expose()) {
            return Err(EngineError::InMemoryOnly(record.name.clone()));
        }
        Ok(())
    }

    /// Writes Space `id`'s key, given in the form of a wrap, encrypted by the key store.
    pub(crate) fn write_key(&self, id: &str, bytes: &[u8]) -> Result<(), EngineError> {
        self.may_be_written(id, bytes)?;
        Ok(write_private(&self.key_path(id), &self.keys.wrap(bytes)?)?)
    }

    /// Writes Space `id`'s key a second time, encrypted for the master password and the recovery
    /// key of `ring`.
    pub(crate) fn write_fallback(
        &self,
        ring: &sealedoff_keyring::Keyring,
        id: &str,
        bytes: &[u8],
    ) -> Result<(), EngineError> {
        self.may_be_written(id, bytes)?;
        Ok(write_private(&self.fallback_path(id), &ring.wrap(bytes)?)?)
    }

    /// Wraps `key`, the stored key of Space `id`, for the keyring as well, if that has not been
    /// done yet. Does nothing without a keyring, or for a Space with its own password.
    pub(crate) fn cover_with_fallback(&self, id: &str, key: &VolumeKey) -> Result<(), EngineError> {
        let Some(ring) = &self.keyring else {
            return Ok(());
        };
        if self.spaces.get(id).is_some_and(|r| r.own.is_some())
            || !self.key_path(id).exists()
            || self.fallback_path(id).exists()
        {
            return Ok(());
        }
        self.write_fallback(ring, id, &bind_key(id, key.expose()))
    }

    /// Does the same as [`Self::cover_with_fallback`] for a Space that is running. Leaves out a
    /// Space that forgets, which does not run with its stored key.
    pub(crate) fn cover_running(&self, id: &str) -> Result<(), EngineError> {
        match (self.spaces.get(id), self.running.get(id)) {
            (Some(r), Some(run)) if !r.disposable && !r.throwaway => {
                self.cover_with_fallback(id, &run.key)
            }
            _ => Ok(()),
        }
    }

    /// Gives Space `id`, one that forgets, a new stored key. That key encrypts nothing; unwrapping
    /// it is how Touch ID, the master password or the recovery key is asked for. The caller must
    /// save the record.
    pub(crate) fn renew_stored_key(
        &mut self,
        id: &str,
        ring: Option<&sealedoff_keyring::Keyring>,
    ) -> Result<(), EngineError> {
        let key = VolumeKey::generate()?;
        let bound = bind_key(id, key.expose());
        self.write_key(id, &bound)?;
        // An old fallback wrap would hold the older key.
        crate::remove(&self.fallback_path(id))?;
        if let Some(ring) = ring {
            self.write_fallback(ring, id, &bound)?;
        }
        let mark = self.mark_of(id, key.expose());
        if let Some(r) = self.spaces.get_mut(id) {
            r.key_mark = mark;
            r.keys_bound = true;
            r.fallback_is_stored = true;
        }
        Ok(())
    }

    /// Deletes, at start, a fallback wrap that may hold the key of a run of a Space that forgets.
    /// Older versions could write such a wrap, and with it the master password would open a copy of
    /// that run's files. A record that says `fallback_is_stored` is known to be good. The stored
    /// key is wrapped again when Touch ID next opens the Space. While the keyring is held apart
    /// nothing is done, because `get_back_in` makes new wraps.
    pub(crate) fn sweep_doubtful_fallbacks(&mut self) {
        if self.held.is_some() {
            return;
        }
        let doubtful: Vec<String> = self
            .spaces
            .values()
            .filter(|r| r.disposable && !r.fallback_is_stored)
            .map(|r| r.id.clone())
            .collect();
        let mut settled = false;
        for id in doubtful {
            match crate::remove(&self.fallback_path(&id)) {
                Ok(()) => {
                    self.spaces.get_mut(&id).expect("listed").fallback_is_stored = true;
                    settled = true;
                }
                Err(e) => crate::error::say(format_args!("{id}: an old wrap was not deleted: {e}")),
            }
        }
        if settled {
            self.write_back("Spaces", Self::save);
        }
    }

    /// Wraps a new key for Space `id`, for the key store and for the keyring if there is one.
    /// Returns the key's mark, for the Space's record.
    pub(crate) fn store_key(
        &self,
        id: &str,
        key: &VolumeKey,
    ) -> Result<Option<String>, EngineError> {
        let bound = bind_key(id, key.expose());
        self.write_key(id, &bound)?;
        if let Some(ring) = &self.keyring {
            self.write_fallback(ring, id, &bound)?;
        }
        Ok(self.mark_of(id, key.expose()))
    }

    /// Returns the mark of `key` as the key of Space `id`: a tag under the key of the sealed
    /// records. `None` without that key.
    fn mark_of(&self, id: &str, key: &[u8]) -> Option<String> {
        self.root.tag(&format!("volume key of {id}"), key)
    }

    /// Records the mark of `key`, with which Space `id` has opened its disk, if the record has none
    /// yet. From then on no other key is accepted for the Space.
    fn mark_now(&mut self, id: &str, key: &VolumeKey) -> Result<(), EngineError> {
        if self.record(id)?.key_mark.is_some() {
            return Ok(());
        }
        let mark = self.mark_of(id, key.expose());
        if mark.is_none() {
            return Ok(());
        }
        self.spaces.get_mut(id).expect("checked").key_mark = mark;
        self.save()
    }

    /// Checks that `raw`, an opened wrap, holds the key of Space `id`, and returns the key. An old
    /// wrap without the Space's id is accepted only while the record says that this Space's key was
    /// not bound yet; the second value tells whether it was such a wrap.
    pub(crate) fn unbind(
        &self,
        id: &str,
        raw: &[u8],
    ) -> Result<(Zeroizing<Vec<u8>>, bool), EngineError> {
        let r = self.record(id)?;
        let (k, legacy) = match unbind_key(id, raw) {
            Bound::Ok(k) => (k, false),
            Bound::Legacy(k) if !r.keys_bound => (k, true),
            Bound::Legacy(_) | Bound::Other => {
                return Err(EngineError::KeyNotThisSpace(r.name.clone()))
            }
        };
        // Anyone could make a wrap with this Space's id, so the key itself must also be the one
        // that the record's mark was made from.
        if let Some(mark) = &r.key_mark {
            if !self
                .root
                .tag_holds(&format!("volume key of {id}"), &k, mark)
            {
                return Err(EngineError::KeyNotThisSpace(r.name.clone()));
            }
        }
        Ok((k, legacy))
    }

    /// Brings the wrap and the record of Space `id` to the present form, now that its disk has
    /// opened with this key, which shows that the key is right.
    pub(crate) fn key_worked(&mut self, id: &str, opened: &OpenedKey) -> Result<(), EngineError> {
        if opened.unnamed {
            self.bind_now(id, &opened.key)?;
        }
        self.mark_now(id, &opened.key)
    }

    /// Wraps the key of Space `id` again together with the Space's id, and notes that in the
    /// record, so that no wrap without an id is accepted for it any more.
    fn bind_now(&mut self, id: &str, key: &VolumeKey) -> Result<(), EngineError> {
        let had_fallback = self.fallback_path(id).exists();
        let bound = bind_key(id, key.expose());
        self.write_key(id, &bound)?;
        if let (Some(ring), true) = (&self.keyring, had_fallback) {
            self.write_fallback(ring, id, &bound)?;
        }
        if let Some(r) = self.spaces.get_mut(id) {
            r.keys_bound = true;
        }
        self.save()
    }

    /// Opens the keyring with the master password or the recovery key. Returns the key that opens
    /// the fallback wraps.
    pub(crate) fn open_keyring(
        &self,
        secret: Secret<'_>,
    ) -> Result<sealedoff_keyring::Fallback, EngineError> {
        let ring = self.keyring.as_ref().ok_or(EngineError::NoKeyring)?;
        Ok(match secret {
            Secret::MasterPassword(p) => ring.open_with_passphrase(p)?,
            Secret::Recovery(r) => ring.open_with_recovery(r)?,
        })
    }

    /// Opens the fallback wrap of `id`, a Space or the data of a template, with `secret`. `name` is
    /// for the error. The caller must still check whose key it is.
    pub(crate) fn unwrap_fallback(
        &self,
        id: &str,
        name: &str,
        secret: Secret<'_>,
    ) -> Result<Zeroizing<Vec<u8>>, EngineError> {
        let ring = self.open_keyring(secret)?;
        let wrapped = fs::read(self.fallback_path(id)).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => EngineError::NoFallback(name.to_string()),
            _ => e.into(),
        })?;
        Ok(ring.unwrap(&wrapped)?)
    }

    /// Opens the key of Space `id` in the way `how` says, and checks that it is this Space's own.
    pub(crate) fn open_key(
        &mut self,
        id: &str,
        record: &SpaceRecord,
        how: Unlock<'_>,
    ) -> Result<OpenedKey, EngineError> {
        let (raw, unnamed) = match how {
            Unlock::Held(key) => {
                return Ok(OpenedKey {
                    key,
                    unnamed: false,
                    stored: false,
                })
            }
            // The Space has its own password. The password opens it, or Touch ID does within the
            // period after the password was typed. These wraps have always held the Space's id.
            Unlock::KeyStore if record.own.is_some() => {
                let opened = self.open_by_period(id, &touch("touch.open", &record.name))?;
                (self.unbind(id, &opened)?.0, false)
            }
            Unlock::Own(password) => {
                let opened = self.open_own(id, password)?;
                let (key, _) = self.unbind(id, &opened)?;
                self.typed_own(id, &opened)?;
                (key, false)
            }
            Unlock::KeyStore => {
                let reason = touch("touch.open", &record.name);
                let wrapped = fs::read(self.key_path(id))?;
                // For Spaces that open with SealedOff, one Touch ID serves them all until the next
                // lock. A Space that asks every time gets a prompt of its own.
                let opened = match record.opens.unwrap_or(record.settings().unlock) {
                    sealedoff_policy::Unlock::WithSealedOff => {
                        self.keys.unwrap_in_session(&wrapped, &reason)?
                    }
                    _ => self.keys.unwrap(&wrapped, &reason)?,
                };
                self.unbind(id, &opened)?
            }
            Unlock::Fallback(_) if record.own.is_some() => {
                return Err(EngineError::OwnPasswordOnly(record.name.clone()));
            }
            Unlock::Fallback(secret) => {
                let opened = self.unwrap_fallback(id, &record.name, secret)?;
                self.unbind(id, &opened)?
            }
        };
        let key = VolumeKey::from_slice(&raw).ok_or(EngineError::KeyDamaged)?;
        Ok(OpenedKey {
            key,
            unnamed,
            stored: true,
        })
    }

    /// Checks that whoever resumes the paused Space `id` may open it, just as if it were closed.
    /// The key that is opened for this is wiped at once.
    pub(crate) fn prove_again(
        &self,
        id: &str,
        record: &SpaceRecord,
        how: Unlock<'_>,
    ) -> Result<(), EngineError> {
        match how {
            // Only a Space that forgets is paused, and such a Space has no password of its own.
            Unlock::Own(_) => Err(EngineError::OwnNotForForgetting(record.name.clone())),
            // This is a restart, and the user has just asked for it at the running Space.
            Unlock::Held(_) => Ok(()),
            Unlock::KeyStore => {
                self.keys_unwrap(id, &touch("touch.open", &record.name))?;
                Ok(())
            }
            Unlock::Fallback(secret) if self.key_path(id).exists() => {
                let opened = self.unwrap_fallback(id, &record.name, secret)?;
                self.unbind(id, &opened)?;
                Ok(())
            }
            // The file of the stored key is missing, so it must be enough that the secret opens the
            // keyring.
            Unlock::Fallback(secret) => self.open_keyring(secret).map(|_| ()),
        }
    }

    /// Returns the key with which Space `id` is running, if it runs.
    pub(crate) fn running_key(&self, id: &str) -> Option<VolumeKey> {
        self.running
            .get(id)
            .map(|r| VolumeKey::from_bytes(r.key.expose()))
    }

    /// Opens the stored key of Space `id` with Touch ID, which shows the reason `why`.
    pub(crate) fn keys_unwrap(
        &self,
        id: &str,
        why: &str,
    ) -> Result<Zeroizing<Vec<u8>>, EngineError> {
        let raw = self.keys.unwrap(&fs::read(self.key_path(id))?, why)?;
        Ok(self.unbind(id, &raw)?.0)
    }

    /// Returns where the key of `id` is stored, wrapped by the key store.
    pub(crate) fn key_path(&self, id: &str) -> PathBuf {
        self.dir.join("keys").join(format!("{id}.wrapped"))
    }

    /// Returns where the key of `id` is stored a second time, for the master password and the
    /// recovery key.
    pub(crate) fn fallback_path(&self, id: &str) -> PathBuf {
        self.dir.join("keys").join(format!("{id}.fallback"))
    }

    /// Deletes both wraps of a key that nothing uses any more.
    pub(crate) fn forget_key_files(&self, id: &str) {
        for wrap in [self.key_path(id), self.fallback_path(id)] {
            crate::remove_said(&wrap);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_rw;
    use crate::kinds::Kind;
    use crate::testkit::manager;
    use sealedoff_storage::Layered;

    const PASSWORD: &str = "correct horse battery";

    fn fast() -> sealedoff_keyring::KdfParams {
        sealedoff_keyring::KdfParams {
            memory_kib: 64,
            iterations: 1,
            parallelism: 1,
        }
    }

    /// Returns whether any wrap in the state folder holds the key with which Space `id` is running.
    fn its_key_is_written(m: &SpaceManager, id: &str) -> bool {
        let key = m.running_key(id).unwrap();
        fs::read_dir(m.dir.join("keys"))
            .unwrap()
            .flatten()
            .any(|e| {
                let bytes = fs::read(e.path()).unwrap();
                let plain = match e.path().extension().and_then(|x| x.to_str()) {
                    Some("wrapped") => m.keys.unwrap(&bytes, "t").ok(),
                    Some("fallback") => m
                        .open_keyring(Secret::MasterPassword(PASSWORD))
                        .ok()
                        .and_then(|ring| ring.unwrap(&bytes).ok()),
                    other => panic!("{other:?} is no wrap this test knows"),
                };
                plain.is_some_and(|p| p.ends_with(key.expose()))
            })
    }

    /// The key of a run of a Space that forgets reaches no file, whatever is done with passwords
    /// and recovery keys meanwhile, and each of them still opens the Space.
    #[test]
    fn the_key_of_a_space_that_forgets_is_never_written() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        m.create(Kind::Work, None).unwrap();
        let id = m.create(Kind::Incognito, None).unwrap().id;
        m.start("work").unwrap();
        assert!(its_key_is_written(&m, "work"), "the test sees one that is");
        m.start(&id).unwrap();
        let unwritten = |m: &SpaceManager, after: &str| {
            assert!(!its_key_is_written(m, &id), "written after: {after}");
        };
        unwritten(&m, "a start");
        m.set_up_keyring_with(PASSWORD, fast()).unwrap();
        unwritten(&m, "the master password was set up");
        assert_eq!(m.without_fallback(), std::slice::from_ref(&id));
        m.restart(&id).unwrap();
        unwritten(&m, "a restart");
        m.forget(&id, crate::throwaways::Ended::Forgotten).unwrap();
        m.start(&id).unwrap();
        unwritten(&m, "a start with the master password there");
        assert!(m.without_fallback().is_empty(), "its stored key is covered");
        m.forget(&id, crate::throwaways::Ended::Forgotten).unwrap();
        m.start_with_master_password(&id, PASSWORD).unwrap();
        unwritten(&m, "a start with the master password");
        let proof = m.open_keyring(Secret::MasterPassword(PASSWORD)).unwrap();
        m.change_password(&proof, "another battery horse").unwrap();
        m.change_password(&proof, PASSWORD).unwrap();
        unwritten(&m, "the master password was changed");
        m.new_recovery_key(&proof).unwrap();
        m.keep_recovery_key().unwrap();
        unwritten(&m, "a new recovery key");
        m.replace_ring(PASSWORD, "t", fast()).unwrap();
        unwritten(&m, "a new keyring");
        m.forget(&id, crate::throwaways::Ended::Forgotten).unwrap();
        m.start_with_master_password(&id, PASSWORD).unwrap();
        // The engine refuses to store the key of a run even when it is asked directly.
        let key = m.running_key(&id).unwrap();
        assert!(matches!(
            m.store_key(&id, &key),
            Err(EngineError::InMemoryOnly(_))
        ));
        assert!(matches!(
            m.cover_with_fallback("work", &key),
            Ok(()) // The Space is covered already, so nothing is written.
        ));
        unwritten(&m, "being asked to");

        // A Space that is set to forget runs with an unwritten key from its next start.
        m.set_forgets("work", true).unwrap();
        m.restart("work").unwrap();
        assert!(!its_key_is_written(&m, "work"));
        // When a Space is set to keep its files again, its key is stored, because the files would
        // be lost otherwise.
        m.set_forgets("work", false).unwrap();
        assert!(its_key_is_written(&m, "work"));
    }

    /// A wrap that an older version made of a run's key is deleted at the next start, and on
    /// another Mac it is not taken for the Space's stored key.
    #[test]
    fn a_wrap_that_may_hold_the_key_of_a_run_goes_at_start() {
        for elsewhere in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let mut m = manager(dir.path());
            m.set_up_keyring_with(PASSWORD, fast()).unwrap();
            let id = m.create(Kind::Incognito, None).unwrap().id;
            let of_a_run = VolumeKey::generate().unwrap();
            let bytes = bind_key(&id, of_a_run.expose());
            let wrap = m.keyring.as_ref().unwrap().wrap(&bytes).unwrap();
            fs::write(m.fallback_path(&id), &wrap).unwrap();
            m.spaces.get_mut(&id).unwrap().fallback_is_stored = false;
            m.save().unwrap();
            drop(m);
            if elsewhere {
                crate::devkeys::DevKeyStore::move_to_another_mac(dir.path()).unwrap();
            }
            let mut m = manager(dir.path());
            if elsewhere {
                let ring = m.keyring_to_open().unwrap();
                m.get_back_in(&ring.open_with_passphrase(PASSWORD).unwrap())
                    .unwrap();
                let raw = m.keys.unwrap(&fs::read(m.key_path(&id)).unwrap(), "t");
                assert!(!raw.unwrap().ends_with(of_a_run.expose()));
            } else {
                assert!(!m.fallback_path(&id).exists());
                m.start(&id).unwrap();
                m.forget(&id, crate::throwaways::Ended::Forgotten).unwrap();
            }
            m.start_with_master_password(&id, PASSWORD).unwrap();
            m.forget(&id, crate::throwaways::Ended::Forgotten).unwrap();
            drop(m);
            // The new wrap is known to hold the stored key, so it stays.
            let mut m = manager(dir.path());
            m.start_with_master_password(&id, PASSWORD).unwrap();
        }
    }

    #[test]
    fn a_key_file_from_another_space_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let vault = m.first_run().unwrap().unwrap().id;
        m.create(Kind::Personal, None).unwrap();
        // The attack: somebody puts the Vault's key file and home disk in Personal's place.
        for (from, to) in [
            (m.key_path(&vault), m.key_path("personal")),
            (m.top_path(&vault), m.top_path("personal")),
        ] {
            fs::copy(from, to).unwrap();
        }
        assert!(matches!(
            m.start("personal"),
            Err(EngineError::KeyNotThisSpace(n)) if n == "Personal"
        ));
        assert!(!m.is_running("personal"));
        // The Vault itself still opens with its own key.
        m.start(&vault).unwrap();
        m.lock(&vault).unwrap();
    }

    /// A wrap that somebody made for this very Space, with an empty disk under a key they know, is
    /// refused. An old Space whose record has no mark opens once, and is tied to its key from then
    /// on.
    #[test]
    fn a_disk_key_someone_else_chose_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        m.create(Kind::Work, None).unwrap();
        // Keep the real files, and prepare the attack: another wrap and an empty disk under its
        // key.
        let good = [m.key_path("work"), m.top_path("work")].map(|p| {
            let kept = dir.path().join(p.file_name().unwrap());
            (fs::copy(&p, &kept).map(|_| kept).unwrap(), p)
        });
        let swap = |m: &SpaceManager| {
            let theirs = VolumeKey::generate().unwrap();
            let bound = bind_key("work", theirs.expose());
            fs::write(m.key_path("work"), m.keys.wrap(&bound).unwrap()).unwrap();
            let top = file_rw(&m.top_path("work"), true).unwrap();
            Layered::create(m.private_base().unwrap(), top, &theirs).unwrap();
        };
        let refused = |m: &mut SpaceManager| {
            assert!(matches!(
                m.start("work"),
                Err(EngineError::KeyNotThisSpace(_))
            ));
        };
        // A Space with a mark refuses the other key.
        swap(&m);
        refused(&mut m);

        // Put the real files back and take the mark away, as in an old record. The Space opens
        // once.
        for (kept, path) in &good {
            fs::copy(kept, path).unwrap();
        }
        m.spaces.get_mut("work").unwrap().key_mark = None;
        m.save().unwrap();
        drop(m);
        let mut m = manager(dir.path());
        m.start("work").unwrap();
        m.lock("work").unwrap();
        drop(m);
        // That gave it a mark, so the same attack is refused from now on.
        let mut m = manager(dir.path());
        swap(&m);
        refused(&mut m);
    }

    /// An old Mac Space without a mark: a wrap that somebody made for it does not open its disk,
    /// and trying it does not make it the Space's key. The real wrap still opens the Space.
    #[test]
    fn a_macs_key_is_marked_only_once_its_disk_opened_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        m.set_mac_room(0, 0);
        m.set_mac_shutdown_wait(std::time::Duration::ZERO);
        m.create_mac(Some("Studio"), None, None).unwrap();
        let steps = m.mac_setup_steps("studio").unwrap();
        let never = std::sync::atomic::AtomicBool::new(false);
        m.set_up_mac("studio", steps, &never).unwrap();
        m.spaces.get_mut("studio").unwrap().key_mark = None;
        let good = fs::read(m.key_path("studio")).unwrap();
        let theirs = bind_key("studio", VolumeKey::generate().unwrap().expose());
        fs::write(m.key_path("studio"), m.keys.wrap(&theirs).unwrap()).unwrap();
        assert!(m.start("studio").is_err());
        fs::write(m.key_path("studio"), good).unwrap();
        m.start("studio").unwrap();
        assert!(m.space("studio").unwrap().key_mark.is_some());
        m.lock("studio").unwrap();
    }

    #[test]
    fn an_old_unbound_wrap_opens_once_and_comes_back_bound() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        m.create(Kind::Work, None).unwrap();
        // Turn it into an old Space: its wrap holds only the key, and its record says that the key
        // is not bound.
        let raw = m
            .keys
            .unwrap(&fs::read(m.key_path("work")).unwrap(), "t")
            .unwrap();
        let Bound::Ok(bare) = unbind_key("work", &raw) else {
            panic!("a new Space's wrap is bound")
        };
        fs::write(m.key_path("work"), m.keys.wrap(&bare).unwrap()).unwrap();
        m.spaces.get_mut("work").unwrap().keys_bound = false;
        m.start("work").unwrap();
        m.lock("work").unwrap();
        assert!(m.space("work").unwrap().keys_bound, "bound from now on");
        let raw = m
            .keys
            .unwrap(&fs::read(m.key_path("work")).unwrap(), "t")
            .unwrap();
        assert!(matches!(unbind_key("work", &raw), Bound::Ok(k) if *k == *bare));
        // An old wrap that is put back now is refused, because the record says that the key was
        // bound.
        fs::write(m.key_path("work"), m.keys.wrap(&bare).unwrap()).unwrap();
        assert!(matches!(
            m.start("work"),
            Err(EngineError::KeyNotThisSpace(_))
        ));
    }

    #[test]
    fn a_wrap_names_its_space_exactly() {
        let k = [9u8; 64];
        let b = bind_key("work", &k);
        assert!(matches!(unbind_key("work", &b), Bound::Ok(x) if *x == k));
        assert!(matches!(unbind_key("wor", &b), Bound::Other));
        assert!(matches!(unbind_key("work-2", &b), Bound::Other));
        assert!(matches!(unbind_key("work", &k), Bound::Legacy(_)));
        assert!(matches!(unbind_key("work", &[1, 2, 3]), Bound::Other));
    }
}
