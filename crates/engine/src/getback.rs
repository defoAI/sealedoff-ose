// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Gives a user back their Spaces: with the master password or the recovery key, also on another
//! Mac.
//!
//! The records of a state folder are sealed under a key that only this computer's chip can compute.
//! After a move to a new Mac, or a repair, none of them can be trusted, not even the keyring, which
//! is the way back in. The keyring is therefore held apart ([`SpaceManager::held`]) and used for
//! one thing only: to be opened with the user's master password or recovery key. A keyring that a
//! stranger put there would not open with either.
//!
//! How it works, on a new computer:
//! 1. `recovery` tells the screen that the folder comes from elsewhere. The user gives the master
//!    password or the recovery key, which opens the keyring held apart.
//! 2. `get_back_in` first saves what each Space was set to in `moved.json`. It then makes a key on
//!    this chip, seals the records again with every Space at its safest settings, and wraps every
//!    Space key that the keyring opens for this chip.
//! 3. `claims` lists the old settings on the page *Check your Spaces*. The user puts them back one
//!    Space at a time (`restore_claim`): the secret gives access back, not trust.
//!
//! The same file changes the master password and the recovery key, or replaces both when they are
//! lost.
//!
//! Where it fits:
//! - Called by `crates/host/src/waysin.rs`.
//! - The keyring's format is in `crates/keyring`; it is first set up in `keyring.rs`. How a Space
//!   key is wrapped is in `keybind.rs`, and the seals are in `sealed.rs`.

use crate::{
    appliances::{ApplianceKind, Internet},
    bind_key, reachable_names, sealed, unbind_key, write_private, Bound, EngineError, SpaceManager,
    SpaceRecord,
};
use sealedoff_keyring::{Fallback, Kept, Keyring, RecoveryKey};
use sealedoff_policy::{Settings, Unlock};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;

/// The name of the record that holds what the Spaces were set to on the other computer, and which
/// of them can't be opened here.
const MOVED: &str = "moved.json";

/// The content of `moved.json`.
#[derive(Default, Serialize, Deserialize)]
struct Moved {
    /// The old record of each Space, by id.
    spaces: BTreeMap<String, SpaceRecord>,
    /// The Spaces whose key the keyring did not open.
    #[serde(default)]
    closed: Vec<String>,
    /// The names of the other computer's records.
    #[serde(default)]
    files: Vec<String>,
}

/// Whether the user can use the state folder, for the screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Standing {
    /// The folder is this computer's, and nothing has to be done.
    Open,
    /// The folder comes from another computer, or the move to this one was cut short. Nothing opens
    /// until the master password or the recovery key is given.
    Away,
    /// As `Away`, but the folder has no keyring, so there is nothing that a password could open.
    AwayNoKeyring,
    /// The folder is this computer's, but the seal of its keyring did not hold. Touch ID opens the
    /// Spaces. The master password and the recovery key work again only after one of them has been
    /// given once.
    Held,
    /// The user refused Touch ID at start, so nothing is read or changed until it is given.
    NotAsked,
}

/// Whether there is a way back in, and whether the user kept the recovery key. For Settings and the
/// reminder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Recovery {
    /// Whether a master password is set up.
    pub set: bool,
    /// Whether the user put off keeping the recovery key, and has not confirmed it since.
    pub later: bool,
    /// When the user confirmed that they kept the recovery key, if known (seconds since 1970).
    pub kept_at: Option<u64>,
    /// Whether the folder can be used.
    pub standing: Standing,
}

/// A Space on the page *Check your Spaces*, with what its old record says it was set to.
#[derive(Debug, Clone, Serialize)]
pub struct Claim {
    pub id: String,
    /// What can be done with it.
    pub state: ClaimState,
    /// The old settings, only for [`ClaimState::Check`].
    pub settings: Option<Settings>,
    /// The appliances it went through, nearest first; empty if there were none.
    pub through: Vec<ApplianceKind>,
    /// Whether it went through a VPN, whose file has to be chosen again.
    pub vpn: bool,
    /// Whether it was online.
    pub online: bool,
    /// The only websites it could reach, if it had such a list.
    pub sites: Vec<String>,
}

/// What can be done with a Space that came from another computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ClaimState {
    /// It opens, and its settings can be put back.
    Check,
    /// It opens, and there is nothing to put back.
    Same,
    /// Only its own password opens it.
    OwnPassword,
    /// Its key was never wrapped for the master password: only the other computer opens it.
    Closed,
}

impl SpaceManager {
    /// Returns a copy of the keyring to open: the trusted one, or the one held apart. The caller
    /// opens the copy without the engine's lock, because the password's work factor makes that
    /// slow.
    pub fn keyring_to_open(&self) -> Result<Keyring, EngineError> {
        self.keyring
            .as_ref()
            .or(self.held.as_ref())
            .cloned()
            .ok_or(EngineError::NoKeyring)
    }

    /// Returns whether the move to this computer was begun but not finished, because the app quit
    /// part way.
    fn half_moved(&self) -> bool {
        self.held.is_some() && self.dir.join(MOVED).exists()
    }

    /// Returns whether the folder can be used, and whether the recovery key was kept.
    pub fn recovery(&self) -> Recovery {
        let kept = self.keyring.as_ref().map(|r| r.kept());
        if matches!(self.shut, Some(crate::Shut::Refused(_))) {
            return Recovery {
                set: false,
                later: false,
                kept_at: None,
                standing: Standing::NotAsked,
            };
        }
        let standing = match (self.away || self.half_moved(), &self.held) {
            (true, Some(_)) => Standing::Away,
            (true, None) => Standing::AwayNoKeyring,
            (false, Some(_)) => Standing::Held,
            _ => Standing::Open,
        };
        Recovery {
            set: self.keyring.is_some(),
            later: kept == Some(Kept::Later),
            kept_at: match kept {
                Some(Kept::At(t)) => Some(t),
                _ => None,
            },
            standing,
        }
    }

    /// Makes the folder this computer's. `fallback` is what the user's master password or recovery
    /// key opened. If this is cut short at any point, the user is asked again and it goes on: the
    /// keyring is sealed last, and nothing of the old computer's is deleted.
    pub fn get_back_in(&mut self, fallback: &Fallback) -> Result<(), EngineError> {
        if self.terms_standing().needed() {
            return Err(EngineError::TermsRequired);
        }
        let mut timed = sealedoff_devlog::span("keys", "-", || "get back in".into());
        let out = self.get_back(fallback, &mut timed);
        timed.end(out.as_ref().err());
        out
    }

    /// Does the work of [`Self::get_back_in`], and notes in `timed` how long each step took.
    fn get_back(
        &mut self,
        fallback: &Fallback,
        timed: &mut sealedoff_devlog::Span,
    ) -> Result<(), EngineError> {
        let Some(ring) = self.held.clone() else {
            return match &self.keyring {
                Some(_) => Ok(()),
                None => Err(EngineError::NoKeyring),
            };
        };
        if !ring.is_opened_by(fallback) {
            return Err(sealedoff_keyring::KeyringError::Damaged.into());
        }
        let moving = self.away || self.half_moved();
        // The other computer may have been stopped while it replaced this keyring.
        self.settle_wraps(&ring)?;
        if self.away {
            let old = self.records_keys_from_elsewhere(fallback)?;
            let keys: Vec<&[u8; 32]> = old.iter().map(|k| &**k).collect();
            // Remember what each Space was set to, before its record is put at its safest.
            let read = |rel| sealed::text_from_elsewhere(&self.dir, rel, &keys);
            let list = read(sealed::SPACES).or_else(|| read(sealed::SPACES_COPY));
            let moved = Moved {
                spaces: list
                    .map(|b| crate::load::those_that_read(&b).0)
                    .unwrap_or_default(),
                closed: Vec::new(),
                files: sealed::names_in(&self.dir),
            };
            let (path, names) = (self.dir.join(MOVED), moved.files.clone());
            // A list that is there already is of a move that was cut short, and says more than the
            // Spaces do now. If that move was finished, its root has the list and the keyring, and
            // what is to be remembered is how the Spaces are now.
            let finished = [MOVED, "keyring.json"]
                .iter()
                .all(|f| names.iter().any(|n| n == f));
            let goes_on = path.exists() && !finished;
            let text = zeroize::Zeroizing::new(serde_json::to_vec(&moved)?);
            // A plain folder has no other sign that a move was begun, so there it is written first, as
            // plain as the rest still is.
            if old.is_empty() && !goes_on {
                write_private(&path, &text)?;
            }
            self.keys.start_here()?;
            // Ask for Touch ID on this computer for the first time. If the user refuses, nothing
            // has changed and they are asked again.
            let new = sealed::records_key(&*self.keys.integrity_key()?);
            // From here on some records are under the old key and some under the new one. First make
            // sure that the user's secret opens both, also on a third computer.
            let mut both = crate::keyring::RecordsKeys::default();
            for key in old.iter().filter(|k| ***k != *new).chain([&new]) {
                both.add(&ring, key)?;
            }
            sealed::write_unsealed(&self.dir, sealed::RECORDS_KEY, &serde_json::to_vec(&both)?)?;
            if !goes_on {
                write_private(&path, &sealed::encrypt(&new, MOVED, &text)?)?;
            }
            let names: Vec<String> = names.into_iter().chain([MOVED.to_string()]).collect();
            sealed::rekey(&self.dir, &names, &keys, &new)?;
            timed.step("this computer's key");
            self.load()?;
            if self.away {
                return Err(EngineError::Away);
            }
            // The screen that led here explains why the settings are gone, so no further warning is
            // needed.
            self.distrusted.clear();
            if let Some(a) = self.agreed_away.take() {
                self.record_agreement(&a)?;
            }
            timed.step("records sealed here");
        }
        // Wrap the Space keys for this chip, and note which Spaces stay closed.
        if moving {
            let mut moved = self.moved().unwrap_or_default();
            moved.closed = self.wrap_for_here(fallback, &ring)?;
            self.root.write(MOVED, &serde_json::to_vec(&moved)?)?;
            timed.step("Space keys wrapped here");
        }
        self.keep_ring(ring)?;
        self.held = None;
        self.note_of_mac("feed.keys.backIn");
        // Nothing of the old records stays readable, also if the move was cut short before.
        let old_files = self.moved().map(|m| m.files).unwrap_or_default();
        let hidden = self
            .root
            .encrypt_old()
            .and_then(|()| self.root.encrypt_old_lines(crate::audit::LOG))
            .and_then(|()| self.root.hide(&old_files));
        crate::error::said("records from the other computer were not encrypted", hidden);
        Ok(())
    }

    /// Returns the keys that the records of another computer may be encrypted with, from what the user's
    /// secret opened. A folder from before 0.7.0 has plain records and no such key.
    fn records_keys_from_elsewhere(
        &self,
        fallback: &Fallback,
    ) -> Result<Vec<zeroize::Zeroizing<[u8; 32]>>, EngineError> {
        let wraps: crate::keyring::RecordsKeys = fs::read(self.dir.join(sealed::RECORDS_KEY))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let keys = wraps.open(fallback);
        let encrypted =
            fs::read(self.dir.join(sealed::SPACES)).is_ok_and(|b| sealed::is_encrypted(&b));
        match encrypted && keys.is_empty() {
            true => Err(sealedoff_keyring::KeyringError::Damaged.into()),
            false => Ok(keys),
        }
    }

    /// Wraps every Space key that `fallback` opens for this computer's chip. Returns the Spaces
    /// whose key it did not open. A Space that forgets gets a new stored key, because its old one
    /// protects no files, and what its wrap holds is not known here.
    fn wrap_for_here(
        &mut self,
        fallback: &Fallback,
        ring: &Keyring,
    ) -> Result<Vec<String>, EngineError> {
        // Give the Spaces that forget new stored keys.
        let forgetting: Vec<String> = self
            .spaces
            .values()
            .filter(|r| r.disposable)
            .map(|r| r.id.clone())
            .collect();
        for id in &forgetting {
            self.renew_stored_key(id, Some(ring))?;
        }
        if !forgetting.is_empty() {
            self.save()?;
        }
        // Open every other key with the keyring, and wrap it for this chip.
        let mut closed = Vec::new();
        let kept = |r: &&SpaceRecord| r.own.is_none() && !r.disposable;
        for r in self.spaces.values().filter(kept) {
            let opened = fs::read(self.fallback_path(&r.id))
                .ok()
                .and_then(|w| fallback.unwrap(&w).ok());
            let key = opened.and_then(|raw| match unbind_key(&r.id, &raw) {
                Bound::Ok(k) => Some(k),
                Bound::Legacy(k) if !r.keys_bound => Some(k),
                _ => None,
            });
            match key {
                Some(k) => {
                    // Keep the form of the old wrap. One without the Space's id gets it when the
                    // Space is next opened.
                    let bytes = if r.keys_bound { bind_key(&r.id, &k) } else { k };
                    self.write_key(&r.id, &bytes)?
                }
                None => closed.push(r.id.clone()),
            }
        }
        Ok(closed)
    }

    /// Returns a copy of the trusted keyring. Fails if there is none.
    fn ring(&self) -> Result<Keyring, EngineError> {
        self.keyring.clone().ok_or(EngineError::NoKeyring)
    }

    /// Sets a new master password. `proof` is what the old one or the recovery key opened. The
    /// recovery key goes on working.
    pub fn change_password(&mut self, proof: &Fallback, new: &str) -> Result<(), EngineError> {
        let mut ring = self.ring()?;
        ring.change_passphrase(proof, new)?;
        self.keep_ring(ring)?;
        self.note_of_mac("feed.keys.password");
        Ok(())
    }

    /// Sets a new master password when the old one is forgotten, on a computer that still opens the
    /// Spaces. The user must prove their presence once, with `reason` in the prompt; an open
    /// session does not count. The old keyring can't be opened, so it is replaced. Returns the new
    /// recovery key to keep.
    pub fn replace_keyring(&mut self, new: &str, reason: &str) -> Result<RecoveryKey, EngineError> {
        self.replace_ring(new, reason, sealedoff_keyring::KdfParams::standard())
    }

    /// Does the same as [`Self::replace_keyring`] with a work factor of the caller's own. A weaker
    /// one makes guessing faster, so a shipped build has only the standard one.
    #[cfg(feature = "dev-hooks")]
    pub fn replace_keyring_with(
        &mut self,
        new: &str,
        reason: &str,
        kdf: sealedoff_keyring::KdfParams,
    ) -> Result<RecoveryKey, EngineError> {
        self.replace_ring(new, reason, kdf)
    }

    /// Makes a new keyring with the master password `new` and a new recovery key, and seals every
    /// Space's key to it. The old password and the old recovery key open nothing any more.
    pub(crate) fn replace_ring(
        &mut self,
        new: &str,
        reason: &str,
        kdf: sealedoff_keyring::KdfParams,
    ) -> Result<RecoveryKey, EngineError> {
        self.require_terms()?;
        if self.half_moved() {
            return Err(EngineError::Away);
        }
        let (ring, recovery) = Keyring::setup(new, kdf)?;
        self.keys.end_session();
        let mut wraps = Vec::new();
        let mut asked = false;
        for r in self.spaces.values().filter(|r| r.own.is_none()) {
            let Ok(wrapped) = fs::read(self.key_path(&r.id)) else {
                continue;
            };
            let opened = match self.keys.unwrap_in_session(&wrapped, reason) {
                Ok(k) => k,
                // The user did not prove their presence, so nothing changes.
                Err(e) if !asked => return Err(e.into()),
                Err(_) => continue,
            };
            asked = true;
            if let Ok((k, legacy)) = self.unbind(&r.id, &opened) {
                let bytes = if legacy { k } else { bind_key(&r.id, &k) };
                self.may_be_written(&r.id, &bytes)?;
                wraps.push((r.id.clone(), ring.wrap(&bytes)?));
            }
        }
        if !asked {
            self.prove_key_store(reason)?;
        }
        // Put the new wraps beside the old ones. Until the new keyring is saved the old ones hold, and
        // from then on the new ones do, also if this is cut short in between ([`Self::settle_wraps`]).
        let ids = fs::read_dir(self.dir.join("keys"))?
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                name.strip_suffix(".fallback").map(String::from)
            });
        for id in ids.collect::<Vec<_>>() {
            // An empty one says that the old wrap goes and none takes its place: no keyring would open
            // it. The Space gets a new one when it is next opened.
            if !wraps.iter().any(|(covered, _)| *covered == id) {
                wraps.push((id, Vec::new()));
            }
        }
        for (id, w) in &wraps {
            write_private(&self.next_wrap(&ring, id), w)?;
        }
        self.keep_ring(ring.clone())?;
        self.held = None;
        // The new password holds now, so nothing below may fail. The next start tries again.
        crate::error::said(
            "the new wraps are not all in place",
            self.settle_wraps(&ring),
        );
        self.note_of_mac("feed.keys.replaced");
        Ok(recovery)
    }

    /// Returns where the wrap of Space `id` for `ring` waits until that keyring is saved.
    fn next_wrap(&self, ring: &Keyring, id: &str) -> std::path::PathBuf {
        let of = crate::hex(&ring.public()[..8]);
        self.dir.join("keys").join(format!("{id}.fallback.{of}"))
    }

    /// Finishes a replacement of the keyring: puts the wraps that wait for `ring` in the place of the old
    /// ones, and deletes those that wait for a keyring that was never saved.
    pub(crate) fn settle_wraps(&self, ring: &Keyring) -> std::io::Result<()> {
        let folder = match fs::read_dir(self.dir.join("keys")) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        for e in folder.flatten() {
            let Ok(name) = e.file_name().into_string() else {
                continue;
            };
            let Some((id, _)) = name.split_once(".fallback.") else {
                continue;
            };
            if e.path() != self.next_wrap(ring, id) {
                fs::remove_file(e.path())?;
            } else if e.metadata()?.len() == 0 {
                crate::remove(&self.fallback_path(id))?;
                fs::remove_file(e.path())?;
            } else {
                fs::rename(e.path(), self.fallback_path(id))?;
            }
        }
        Ok(())
    }

    /// Makes a new recovery key, for which `proof` is what the master password opened. The key is
    /// returned to be shown and is not stored. The old one works until [`Self::keep_recovery_key`].
    pub fn new_recovery_key(&mut self, proof: &Fallback) -> Result<RecoveryKey, EngineError> {
        self.require_terms()?;
        let mut ring = self.ring()?;
        let recovery = ring.new_recovery(proof)?;
        self.keep_ring(ring)?;
        Ok(recovery)
    }

    /// Records that the user has kept the recovery key they were shown last. An older one stops
    /// working.
    pub fn keep_recovery_key(&mut self) -> Result<(), EngineError> {
        let mut ring = self.ring()?;
        let replaced = ring.keep_recovery(crate::now());
        self.keep_ring(ring)?;
        self.note_of_mac(if replaced {
            "feed.keys.recovery"
        } else {
            "feed.keys.kept"
        });
        Ok(())
    }

    /// Forgets a new recovery key that the user did not keep. It opens nothing, and nothing else
    /// changes.
    pub fn drop_new_recovery_key(&mut self) -> Result<(), EngineError> {
        let mut ring = self.ring()?;
        ring.drop_next_recovery();
        self.keep_ring(ring)
    }

    // Check your Spaces.

    /// Reads what the Spaces were set to on the other computer. While the keyring is still held
    /// apart, the file is accepted without a seal, because this computer could not seal it yet;
    /// after that, only with one. The content is shown for the user to decide on and is not applied
    /// by itself.
    fn moved(&self) -> Option<Moved> {
        let bytes = match self.root.read(MOVED) {
            sealed::Record::Trusted(b) => b,
            sealed::Record::Untrusted(Some(b)) if self.held.is_some() => b,
            _ => return None,
        };
        serde_json::from_slice(&bytes).ok()
    }

    /// Returns the list on *Check your Spaces*: what each Space was set to on the other computer.
    /// It is empty until the folder is this computer's, and once the user is done with it.
    pub fn claims(&self) -> Vec<Claim> {
        if self.held.is_some() || self.is_shut() {
            return Vec::new();
        }
        let Some(moved) = self.moved() else {
            return Vec::new();
        };
        self.spaces()
            .filter(|r| !r.throwaway)
            .filter_map(|r| {
                let was = moved.spaces.get(&r.id)?;
                let vpn = was.internet.appliances().contains(&ApplianceKind::Vpn);
                // What the user can do with the Space.
                let state = if moved.closed.contains(&r.id) {
                    ClaimState::Closed
                } else if r.own.is_some() {
                    ClaimState::OwnPassword
                } else if r.airgapped() || (settled(r) == settled(&put_back(r, was)) && !vpn) {
                    ClaimState::Same
                } else {
                    ClaimState::Check
                };
                Some(Claim {
                    id: r.id.clone(),
                    state,
                    settings: (state == ClaimState::Check).then(|| was.settings()),
                    through: was.internet.appliances().to_vec(),
                    vpn,
                    online: !matches!(was.internet, Internet::Off | Internet::Airgapped)
                        && was.protection.network != sealedoff_policy::Network::None,
                    sites: reachable_names(was.allowlist.clone()),
                })
            })
            .collect()
    }

    /// Puts Space `id`'s settings back as its old record says, when the user asks for it. The Space
    /// still asks for Touch ID every time and does not keep running; both are chosen on its page. A
    /// VPN's file must be chosen again, so a Space with a VPN stays offline until then.
    pub fn restore_claim(&mut self, id: &str) -> Result<(), EngineError> {
        self.require_terms()?;
        let mut moved = self.moved().ok_or(EngineError::NoKeyring)?;
        let record = self.record(id)?.clone();
        if self.running.contains_key(id) {
            return Err(EngineError::Running(record.name));
        }
        let was = moved
            .spaces
            .remove(id)
            .ok_or_else(|| EngineError::NoSuchSpace(id.into()))?;
        if !record.airgapped() {
            let back = put_back(&record, &was);
            self.spaces.insert(id.to_string(), back);
            self.save_change(id, record)?;
        }
        self.root.write(MOVED, &serde_json::to_vec(&moved)?)?;
        self.note_of_space("feed.safety.putBack", id);
        Ok(())
    }

    /// Ends the list. The Spaces left on it stay as they are.
    pub fn forget_claims(&mut self) -> Result<(), EngineError> {
        if self.held.is_some() || self.is_shut() {
            return Err(EngineError::Away);
        }
        Ok(self.root.remove(MOVED)?)
    }
}

/// Returns the record `now` with the settings that `was` had, as far as they can be put back
/// without asking for more.
fn put_back(now: &SpaceRecord, was: &SpaceRecord) -> SpaceRecord {
    let mut r = now.clone();
    r.protection = was.protection;
    r.allowlist = reachable_names(was.allowlist.clone());
    r.allowlist.truncate(sealedoff_protocol::MAX_RULE_NAMES);
    r.pihole_allowed = reachable_names(was.pihole_allowed.clone());
    r.links_to_throwaway = was.links_to_throwaway;
    let vpn = was.internet.appliances().contains(&ApplianceKind::Vpn);
    let mac_through = r.is_mac() && !was.internet.appliances().is_empty();
    r.internet = if vpn || mac_through || was.internet.check().is_err() {
        Internet::Off
    } else {
        match &was.internet {
            // A Space becomes airgapped only when it is made, so this one is set to no internet
            // instead.
            Internet::Airgapped => Internet::Off,
            i => i.clone(),
        }
    };
    if r.opens.is_none() {
        r.opens = Some(Unlock::TouchIdEveryOpen);
    }
    r
}

/// Returns the settings that [`put_back`] changes, to compare two records by them.
fn settled(r: &SpaceRecord) -> (Settings, &Internet, &[String], &[String], bool) {
    (
        r.settings(),
        &r.internet,
        &r.allowlist,
        &r.pihole_allowed,
        r.links_to_throwaway,
    )
}
