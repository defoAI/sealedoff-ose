// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Decides how a Space opens: with SealedOff, with Touch ID every time, or with a password of its
//! own.
//!
//! A Space with its own password is the strictest case. Its key is sealed under that password
//! alone, in `keys/<id>.own`. Neither the Mac's password nor the master password nor the recovery
//! key opens it. So that the user need not type the password each time, Touch ID opens the Space
//! for a *period* afterwards. For this, a Secure Enclave key is made that lasts only for the period
//! and only for the fingerprints that are enrolled now. The period ends when its time is up, when
//! the Mac restarts, when a fingerprint changes, or when the user asks for that.
//!
//! How it works:
//! 1. `set_own_password` seals the key of a running Space under the password, deletes the other
//!    ways in, and begins a period (`begin_period`).
//! 2. `open_own` opens the key with the password. Wrong passwords are counted on the sealed record,
//!    and after a few the user must wait.
//! 3. `open_by_period` opens it with Touch ID while the period lasts, and otherwise returns why the
//!    password is needed ([`Why`]).
//! 4. At start, `sweep_periods` ends the periods from before a restart, and `sweep_replaced_wraps`
//!    deletes ways in that a password has replaced.
//!
//! Files of a period: `keys/<id>.period` is the handle of its Secure Enclave key, and
//! `keys/<id>.period-wrapped` the Space's key, encrypted for it.
//!
//! Where it fits:
//! - `keybind.rs` opens keys and calls this for a Space with its own password.
//!   `crates/host/src/engine/opening.rs` calls the rest.
//! - How a password becomes a key is in `crates/keyring`. [`guessable`] uses the word list in
//!   `easy.rs`.

use crate::error::{said, say};
use crate::DAY;
use crate::{bind_key, easy, now, remove, remove_said, write_private, EngineError, SpaceManager};
use sealedoff_hypervisor::PlatformError;
use sealedoff_policy::Unlock;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::OnceLock;

/// How long Touch ID opens a Space after its password was typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum Period {
    Day,
    Week,
    #[default]
    TwoWeeks,
    /// There is no period: the password is asked every time.
    Always,
}

impl Period {
    /// Returns how long the period is, in seconds, or `None` if there is none.
    pub fn secs(self) -> Option<u64> {
        match self {
            Period::Day => Some(DAY),
            Period::Week => Some(7 * DAY),
            Period::TwoWeeks => Some(14 * DAY),
            Period::Always => None,
        }
    }
}

/// Why the password is asked, for the line under the field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Why {
    /// There has been no Touch ID period yet, or the user chose to be asked every time.
    Never,
    /// The period ran out.
    Expired,
    /// The Mac was restarted since the password was typed.
    Restarted,
    /// A fingerprint was added to or removed from this Mac.
    Fingerprints,
    /// The user chose *Ask for the password again now*.
    Asked,
    /// Touch ID failed too often, and the Mac has locked it.
    Lockout,
    /// This Mac has no Touch ID.
    NoTouchId,
}

/// What the sealed record keeps about a Space's own password. It has neither the password nor a
/// key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Own {
    /// The hint. Anyone can read it on the lock screen, and the app tells the user so.
    #[serde(default)]
    pub hint: Option<String>,
    /// How long Touch ID opens the Space after the password was typed.
    #[serde(default)]
    pub period: Period,
    /// When the present Touch ID period ends, in seconds since 1970, if there is one.
    #[serde(default)]
    pub until: Option<u64>,
    /// The start of the Mac ([`boot_session`]) that the period belongs to.
    #[serde(default)]
    pub boot: Option<String>,
    /// Why the last period ended.
    #[serde(default)]
    pub ended: Option<Why>,
    /// How many wrong passwords were typed in a row.
    #[serde(default)]
    pub tries: u32,
    /// No password may be tried before this time.
    #[serde(default)]
    pub wait_until: u64,
    /// When the right password was typed last.
    #[serde(default)]
    pub typed: u64,
}

/// What the screen shows of how a Space opens.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Opening {
    /// `withSealedOff`, `touchIdEveryOpen` or `ownPassword`.
    pub how: Unlock,
    /// Whether the user chose this. Applying a preset does not change it then.
    pub chosen: bool,
    /// What the Space's settings would give.
    pub default: Unlock,
    /// Whether this Mac has Touch ID. Periods are offered only then.
    pub touch_id: bool,
    /// The period. This and the fields after it are only for a Space with its own password.
    pub period: Option<Period>,
    /// Until when Touch ID opens it, in seconds since 1970.
    pub until: Option<u64>,
    /// Why the password is needed now, if it is.
    pub why: Option<Why>,
    pub has_hint: bool,
    /// How many seconds the user must wait before the next try.
    pub wait: u64,
    pub tries: u32,
    /// Whether the password was not typed for 60 days, so that the user is asked to check that they
    /// still know it.
    pub nudge: bool,
}

/// How many wrong passwords may be typed before the user must wait.
const FREE_TRIES: u32 = 5;

/// Returns how many seconds the user must wait after this many wrong passwords in a row.
fn wait_after(tries: u32) -> u64 {
    match tries.saturating_sub(FREE_TRIES) {
        0 => 0,
        1 => 30,
        2 => 60,
        _ => 300,
    }
}

/// After how many seconds without typing the password the user is asked to check that they still
/// know it.
const NUDGE_AFTER: u64 = 60 * DAY;

/// Returns an id that is new after every restart of this computer.
pub fn boot_session() -> String {
    // `kern.boottime` would not do, because it changes when the clock is set.
    #[cfg(target_vendor = "apple")]
    {
        let mut id = [0u8; 64];
        let mut len = id.len();
        // SAFETY: the name ends in a zero byte, `id` has room for `len` bytes, and no new value is
        // set.
        let rc = unsafe {
            libc::sysctlbyname(
                c"kern.bootsessionuuid".as_ptr(),
                id.as_mut_ptr().cast(),
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        let text = id.split(|b| *b == 0).next().unwrap_or_default();
        if rc == 0 && !text.is_empty() {
            return String::from_utf8_lossy(text).into_owned();
        }
    }
    #[cfg(target_os = "linux")]
    if let Ok(id) = fs::read_to_string("/proc/sys/kernel/random/boot_id") {
        return id.trim().to_string();
    }
    // If the id is not known, return one that equals no stored one, so that no period outlasts this
    // run.
    format!("unknown-{}", now())
}

/// Returns whether a word list finds `password` in one guess: it is too short, the Space's own
/// name, one ordinary word (also with digits around it), or a well-known password, in any language
/// that SealedOff speaks.
pub fn guessable(password: &str, space_name: &str) -> bool {
    let typed = password.trim();
    if sealedoff_keyring::length(typed) < sealedoff_keyring::MIN_OWN_PASSWORD {
        return true;
    }
    // Compare with the Space's name, also if little was added to it.
    let p = easy::folded(typed);
    let bare = p.trim_matches(|c: char| c.is_numeric() || c.is_ascii_punctuation());
    let name = easy::folded(space_name.trim());
    let longer = p.chars().count() - name.chars().count().min(p.chars().count());
    if bare == name.as_str() || p.contains(name.as_str()) && longer <= 4 {
        return true;
    }
    /// Well-known passwords that are not in the word lists.
    const KNOWN: &[&str] = &[
        "password",
        "passw0rd",
        "qwerty",
        "qwertyuiop",
        "letmein",
        "iloveyou",
        "welcome",
        "admin",
        "abc123",
        "123456789",
        "12345678",
        "11111111",
        "sunshine",
        "princess",
        "football",
        "baseball",
        "monkey",
        "dragon",
        "trustno1",
        "sealedoff",
    ];
    if KNOWN.contains(&bare) || bare.is_empty() || easy::known(bare) {
        return true;
    }
    // A single word is too easy; several words with spaces are not.
    !bare.contains(char::is_whitespace) && words().is_some_and(|w| w.contains(bare))
}

/// Returns the Mac's own list of English words in small letters, read once. `None` on a computer
/// without one, where an ordinary English word is found only if it is in one of the other lists.
fn words() -> Option<&'static HashSet<String>> {
    static WORDS: OnceLock<Option<HashSet<String>>> = OnceLock::new();
    WORDS
        .get_or_init(|| {
            let all = fs::read_to_string("/usr/share/dict/words").ok()?;
            Some(all.lines().map(str::to_ascii_lowercase).collect())
        })
        .as_ref()
}

impl SpaceManager {
    /// Returns what the record keeps about Space `id`'s own password. Fails if it has none.
    fn own_of(&self, id: &str) -> Result<Own, EngineError> {
        let r = self.record(id)?;
        r.own
            .clone()
            .ok_or_else(|| EngineError::NoOwnPassword(r.name.clone()))
    }

    /// Returns the path of the Space's key as its own password seals it.
    fn own_path(&self, id: &str) -> PathBuf {
        self.dir.join("keys").join(format!("{id}.own"))
    }

    /// Returns the path of the handle of the period's Secure Enclave key.
    fn period_path(&self, id: &str) -> PathBuf {
        self.dir.join("keys").join(format!("{id}.period"))
    }

    /// Returns the path of the Space's key, encrypted for the period's key.
    fn period_wrapped_path(&self, id: &str) -> PathBuf {
        self.dir.join("keys").join(format!("{id}.period-wrapped"))
    }

    /// Returns the time by which periods end and waits are over.
    pub(crate) fn own_now(&self) -> u64 {
        now() + self.own_skew
    }

    /// Returns how Space `id` opens now: with its own password if it has one, otherwise as the user
    /// chose or as its settings say.
    pub fn opens(&self, id: &str) -> Result<Unlock, EngineError> {
        let r = self.record(id)?;
        Ok(if r.own.is_some() {
            Unlock::OwnPassword
        } else {
            r.opens.unwrap_or(r.settings().unlock)
        })
    }

    /// Returns what the screen shows of how Space `id` opens.
    pub fn opening(&self, id: &str) -> Result<Opening, EngineError> {
        let r = self.record(id)?;
        let default = r.settings().unlock;
        let how = self.opens(id)?;
        let touch_id = self.keys.biometry();
        let t = self.own_now();
        let (period, until, why, has_hint, wait, tries, nudge) = match &r.own {
            None => (None, None, None, false, 0, 0, false),
            Some(o) => {
                // A period counts only until its end and only until the Mac restarts.
                let valid = o
                    .until
                    .filter(|u| *u > t && o.boot.as_deref() == Some(&self.boot));
                let why = if valid.is_some() {
                    None
                } else if !touch_id {
                    Some(Why::NoTouchId)
                } else if o.period == Period::Always {
                    Some(Why::Never)
                } else if o.until.is_some() && o.boot.as_deref() != Some(&self.boot) {
                    Some(Why::Restarted)
                } else if o.until.is_some() {
                    Some(Why::Expired)
                } else {
                    Some(o.ended.unwrap_or(Why::Never))
                };
                (
                    Some(o.period),
                    valid,
                    why,
                    o.hint.as_ref().is_some_and(|h| !h.is_empty()),
                    o.wait_until.saturating_sub(t),
                    o.tries,
                    o.typed > 0 && t.saturating_sub(o.typed) >= NUDGE_AFTER,
                )
            }
        };
        Ok(Opening {
            how,
            chosen: r.opens.is_some() || r.own.is_some(),
            default,
            touch_id,
            period,
            until,
            why,
            has_hint,
            wait,
            tries,
            nudge,
        })
    }

    /// Returns the hint for Space `id`'s password.
    pub fn own_hint(&self, id: &str) -> Result<Option<String>, EngineError> {
        Ok(self.record(id)?.own.as_ref().and_then(|o| o.hint.clone()))
    }

    /// Sets that Space `id` opens with SealedOff, or with Touch ID every time. Applying a preset
    /// keeps this choice. Fails for a Space with its own password, which must be removed first.
    pub fn set_opens(&mut self, id: &str, how: Unlock) -> Result<(), EngineError> {
        self.may_set_opens(id, how)?;
        let r = self.spaces_mut().get_mut(id).expect("checked");
        let before = r.clone();
        r.opens = Some(how);
        let keeps_no_more = self.keep_running_off(id);
        let saved = self.save_change(id, before);
        if keeps_no_more {
            self.kept_no_more(id);
        }
        saved
    }

    /// Checks that Space `id` may open in the way `how` from now on. Changes nothing. A step from
    /// *Touch ID every time* to *With SealedOff* asks for a Touch ID of its own, even if a session
    /// is open, because anyone at the unlocked Mac could otherwise turn the asking off.
    pub(crate) fn may_set_opens(&self, id: &str, how: Unlock) -> Result<(), EngineError> {
        let r = self.record(id)?;
        if r.throwaway || how == Unlock::OwnPassword {
            return Err(EngineError::NotThisWay(self.record(id)?.name.clone()));
        }
        if r.own.is_some() {
            return Err(EngineError::OwnPasswordFirst(r.name.clone()));
        }
        // A Space that forgets keeps nothing that would need this protection.
        if !r.disposable
            && how == Unlock::WithSealedOff
            && self.opens(id)? == Unlock::TouchIdEveryOpen
        {
            let reason = crate::touch("touch.withoutAsking", &r.name);
            let wrapped = fs::read(self.key_path(id))?;
            let opened = self.keys.unwrap(&wrapped, &reason)?;
            self.unbind(id, &opened)?;
        }
        Ok(())
    }

    /// Gives running Space `id` a password of its own. Its key is sealed under that password alone,
    /// the wraps for the Secure Enclave and the keyring are deleted, and a Touch ID period begins.
    /// Fails for a password that is easy to guess.
    pub fn set_own_password(
        &mut self,
        id: &str,
        password: &str,
        hint: Option<String>,
        period: Period,
    ) -> Result<(), EngineError> {
        self.only_agreed()?;
        let r = self.record(id)?.clone();
        if r.throwaway || r.disposable {
            return Err(EngineError::OwnNotForForgetting(r.name));
        }
        if r.own.is_some() {
            return Err(EngineError::HasOwnPassword(r.name));
        }
        if guessable(password, &r.name) {
            return Err(EngineError::Guessable);
        }
        let hint = clean_hint(hint)?;
        // Seal the key under the password, and write the new wrap.
        let bound = {
            let run = self
                .running
                .get(id)
                .ok_or(EngineError::NotRunning(r.name.clone()))?;
            bind_key(id, run.key.expose())
        };
        let sealed =
            sealedoff_keyring::OwnPassword::seal(id, &bound, password, self.own_kdf.clone())?;
        write_private(&self.own_path(id), &serde_json::to_vec(&sealed)?)?;
        // Begin a period, and record that the Space opens with its password.
        let mut own = Own {
            hint,
            period,
            typed: self.own_now(),
            ..Default::default()
        };
        self.begin_period(id, &bound, &mut own);
        {
            let rec = self.spaces_mut().get_mut(id).expect("checked");
            rec.own = Some(own);
            rec.opens = Some(Unlock::OwnPassword);
        }
        let keeps_no_more = self.keep_running_off(id);
        if let Err(e) = self.save() {
            // The other wraps still exist, so the Space goes on opening as before.
            self.spaces_mut().insert(id.into(), r);
            self.end_period_files(id);
            remove_said(&self.own_path(id));
            return Err(e);
        }
        if keeps_no_more {
            self.kept_no_more(id);
        }
        // The password is sealed and recorded, so the ways in that it replaces can be deleted now.
        // If SealedOff ends before that, the next start does it.
        self.forget_key_files(id);
        self.record_own(id, "feed.own.set", None)
    }

    /// Changes the password of Space `id`. The present one must be given; Touch ID is not enough.
    pub fn change_own_password(
        &mut self,
        id: &str,
        current: &str,
        password: &str,
        hint: Option<String>,
        period: Period,
    ) -> Result<(), EngineError> {
        self.only_agreed()?;
        let name = self.record(id)?.name.clone();
        if guessable(password, &name) {
            return Err(EngineError::Guessable);
        }
        let hint = clean_hint(hint)?;
        // Open the key with the present password, and seal it under the new one.
        let bound = self.open_own(id, current)?;
        let sealed =
            sealedoff_keyring::OwnPassword::seal(id, &bound, password, self.own_kdf.clone())?;
        let before = self.record(id)?.clone();
        let old = fs::read(self.own_path(id))?;
        write_private(&self.own_path(id), &serde_json::to_vec(&sealed)?)?;
        // Begin a new period, and save the record.
        let mut own = before.own.clone().unwrap_or_default();
        own.hint = hint;
        own.period = period;
        own.typed = self.own_now();
        self.end_period_files(id);
        self.begin_period(id, &bound, &mut own);
        self.spaces_mut().get_mut(id).expect("checked").own = Some(own);
        if let Err(e) = self.save() {
            // The user is told that this failed, so the old password must go on working.
            write_private(&self.own_path(id), &old)?;
            self.end_period_files(id);
            self.spaces_mut().insert(id.into(), before);
            return Err(e);
        }
        self.record_own(id, "feed.own.changed", None)
    }

    /// Removes the password of Space `id`, which must be typed once more. The key is wrapped for
    /// the Secure Enclave and the keyring again, and the Space opens in the way `how`.
    pub fn remove_own_password(
        &mut self,
        id: &str,
        password: &str,
        how: Unlock,
    ) -> Result<(), EngineError> {
        if how == Unlock::OwnPassword {
            return Err(EngineError::NotThisWay(self.record(id)?.name.clone()));
        }
        let bound = self.open_own(id, password)?;
        self.write_key(id, &bound)?;
        if let Some(ring) = &self.keyring {
            self.write_fallback(ring, id, &bound)?;
        }
        let rec = self.spaces_mut().get_mut(id).expect("checked");
        let before = rec.clone();
        rec.own = None;
        rec.opens = Some(how);
        if let Err(e) = self.save() {
            // The password stays the only way in, so the new wraps are deleted again.
            self.spaces_mut().insert(id.into(), before);
            self.forget_key_files(id);
            return Err(e);
        }
        self.end_period_files(id);
        remove_said(&self.own_path(id));
        self.record_own(id, "feed.own.removed", None)
    }

    /// Sets how long Touch ID opens the Space after its password was typed. A shorter time applies
    /// at once, even if it can't be saved, and no period ends the present one. A longer time
    /// applies when the password is next typed.
    pub fn set_own_period(&mut self, id: &str, period: Period) -> Result<(), EngineError> {
        let t = self.own_now();
        let mut own = self.own_of(id)?;
        let (old, longer) = (own.clone(), period.secs() > own.period.secs());
        own.period = period;
        match period.secs() {
            None => {
                own.until = None;
                own.ended = Some(Why::Never);
                self.end_period_files(id);
            }
            Some(s) => own.until = own.until.map(|u| u.min(t + s)),
        }
        self.spaces_mut().get_mut(id).expect("checked").own = Some(own);
        let saved = self.save();
        if saved.is_err() && longer {
            self.spaces_mut().get_mut(id).expect("checked").own = Some(old);
        }
        saved
    }

    /// Ends the period at once, so that the password is needed the next time (*Ask for the password
    /// again now*).
    pub fn ask_own_again(&mut self, id: &str) -> Result<(), EngineError> {
        let mut own = self.own_of(id)?;
        own.until = None;
        own.boot = None;
        own.ended = Some(Why::Asked);
        self.end_period_files(id);
        self.spaces_mut().get_mut(id).expect("checked").own = Some(own);
        self.save()
    }

    /// Returns whether `password` is right, for *Check I still know it*. A wrong one counts like
    /// any other try.
    pub fn check_own_password(&mut self, id: &str, password: &str) -> Result<bool, EngineError> {
        match self.open_own(id, password) {
            Ok(_) => Ok(true),
            Err(EngineError::WrongOwnPassword { .. }) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// Opens the key of Space `id` with its password. The key is returned in the form of a wrap. A
    /// wrong password is counted, and after [`FREE_TRIES`] of them the user must wait longer and
    /// longer.
    pub(crate) fn open_own(
        &mut self,
        id: &str,
        password: &str,
    ) -> Result<zeroize::Zeroizing<Vec<u8>>, EngineError> {
        let r = self.record(id)?.clone();
        let mut own = self.own_of(id)?;
        let t = self.own_now();
        if own.wait_until > t {
            return Err(EngineError::OwnPasswordWait {
                name: r.name,
                secs: own.wait_until - t,
            });
        }
        let sealed = self
            .own_wrap(id)
            .ok_or_else(|| EngineError::OwnPasswordGone(r.name.clone()))?;
        // Try the password, and write the new count of tries to the record.
        match sealed.open(id, password, &self.own_kdf) {
            Ok(k) => {
                own.tries = 0;
                own.wait_until = 0;
                own.typed = t;
                self.spaces_mut().get_mut(id).expect("checked").own = Some(own);
                self.save()?;
                Ok(k)
            }
            Err(sealedoff_keyring::KeyringError::WrongSecret) => {
                own.tries += 1;
                own.wait_until = t + wait_after(own.tries);
                let tries = own.tries;
                let wait = wait_after(tries);
                self.spaces_mut().get_mut(id).expect("checked").own = Some(own);
                self.save()?;
                // Only every fifth wrong try is noted, because a line for each would fill the log.
                if tries.is_multiple_of(FREE_TRIES) {
                    self.record_own(id, "feed.own.tries", Some(tries))?;
                }
                Err(EngineError::WrongOwnPassword {
                    name: r.name,
                    tries,
                    wait,
                })
            }
            Err(e) => Err(e.into()),
        }
    }

    /// Opens the key of Space `id` with Touch ID if a period lasts. The key is returned in the form
    /// of a wrap. Otherwise fails with the reason why the password is needed.
    pub(crate) fn open_by_period(
        &mut self,
        id: &str,
        reason: &str,
    ) -> Result<zeroize::Zeroizing<Vec<u8>>, EngineError> {
        let r = self.record(id)?.clone();
        let own = r.own.clone().unwrap_or_default();
        let why = self.opening(id)?.why;
        if let Some(why) = why {
            if own.until.is_some() {
                // The period is over, so its key is deleted.
                self.finish_period(id, why)?;
            }
            return Err(EngineError::NeedsOwnPassword {
                id: r.id,
                name: r.name,
                why,
            });
        }
        // Read the period's files. Without them there is no period.
        let (Ok(handle), Ok(wrapped)) = (
            fs::read(self.period_path(id)),
            fs::read(self.period_wrapped_path(id)),
        ) else {
            self.finish_period(id, Why::Never)?;
            return Err(EngineError::NeedsOwnPassword {
                id: r.id,
                name: r.name,
                why: Why::Never,
            });
        };
        match self.keys.period_unwrap(&handle, &wrapped, reason) {
            Ok(k) => Ok(k),
            Err(PlatformError::Cancelled) => Err(PlatformError::Cancelled.into()),
            Err(PlatformError::BiometryLockout) => Err(EngineError::NeedsOwnPassword {
                id: r.id,
                name: r.name,
                why: Why::Lockout,
            }),
            Err(PlatformError::KeyGone) => {
                // The fingerprints have changed, which ends the period.
                self.finish_period(id, Why::Fingerprints)?;
                self.record_own(id, "feed.own.fingerprints", None)?;
                Err(EngineError::NeedsOwnPassword {
                    id: r.id,
                    name: r.name,
                    why: Why::Fingerprints,
                })
            }
            // Another error, such as a chip that does not answer, says nothing about the
            // fingerprints, so the period goes on.
            Err(e) => Err(e.into()),
        }
    }

    /// Begins a new Touch ID period of the length in `own`, if this Mac has Touch ID. `bound` is
    /// the key in the form of a wrap. Without a period, the password is asked every time.
    pub(crate) fn begin_period(&self, id: &str, bound: &[u8], own: &mut Own) {
        own.until = None;
        own.boot = None;
        own.ended = Some(Why::Never);
        let (Some(secs), true) = (own.period.secs(), self.keys.biometry()) else {
            return;
        };
        let made = self.keys.new_period_key().and_then(|handle| {
            let wrapped = self.keys.period_wrap(&handle, bound)?;
            Ok((handle, wrapped))
        });
        match made {
            Ok((handle, wrapped)) => {
                let written = write_private(&self.period_path(id), &handle)
                    .and_then(|()| write_private(&self.period_wrapped_path(id), &wrapped));
                if written.is_ok() {
                    own.until = Some(self.own_now() + secs);
                    own.boot = Some(self.boot.clone());
                    own.ended = None;
                } else {
                    self.end_period_files(id);
                }
            }
            Err(e) => say(format_args!("no Touch ID period for {id}: {e}")),
        }
    }

    /// Begins the period again, because the right password was typed to open the Space.
    pub(crate) fn typed_own(&mut self, id: &str, bound: &[u8]) -> Result<(), EngineError> {
        let mut own = self.record(id)?.own.clone().unwrap_or_default();
        self.end_period_files(id);
        self.begin_period(id, bound, &mut own);
        self.spaces_mut().get_mut(id).expect("checked").own = Some(own);
        self.save()
    }

    /// Ends the period because of `why`, and saves that.
    fn finish_period(&mut self, id: &str, why: Why) -> Result<(), EngineError> {
        self.end_period_files(id);
        if let Some(own) = self.spaces_mut().get_mut(id).and_then(|r| r.own.as_mut()) {
            own.until = None;
            own.boot = None;
            own.ended = Some(why);
        }
        self.save()?;
        if why == Why::Restarted {
            self.record_own(id, "feed.own.restarted", None)?;
        }
        Ok(())
    }

    /// Deletes the two files of a period.
    pub(crate) fn end_period_files(&self, id: &str) {
        remove_said(&self.period_path(id));
        remove_said(&self.period_wrapped_path(id));
    }

    /// Ends, at start, every period from before the Mac was restarted.
    pub(crate) fn sweep_periods(&mut self) {
        let old: Vec<String> = self
            .spaces
            .values()
            .filter(|r| {
                r.own
                    .as_ref()
                    .is_some_and(|o| o.until.is_some() && o.boot.as_deref() != Some(&self.boot))
            })
            .map(|r| r.id.clone())
            .collect();
        for id in old {
            said(
                format_args!("{id}: an old Touch ID period was not ended"),
                self.finish_period(&id, Why::Restarted),
            );
        }
    }

    /// Deletes, at start, the other ways in of a Space with its own password. A crash while the
    /// password was set may have left them, and anyone could put such a file there. They could also
    /// be the last way in, if the password's own wrap is missing. So they are deleted only if that
    /// wrap exists and the record can be believed: its seal held, and the Space has opened since
    /// any time the seal did not (`make_safest` clears the mark of the key, and opening the Space
    /// sets it).
    pub(crate) fn sweep_replaced_wraps(&self) {
        if self.distrusted.contains(&"spaces") {
            return;
        }
        for r in self.spaces.values() {
            if r.own.is_none() || r.key_mark.is_none() || self.own_wrap(&r.id).is_none() {
                continue;
            }
            self.forget_key_files(&r.id);
        }
    }

    /// Reads the key of Space `id` as its own password seals it. Returns `None` if the file is
    /// missing or damaged.
    fn own_wrap(&self, id: &str) -> Option<sealedoff_keyring::OwnPassword> {
        serde_json::from_slice(&fs::read(self.own_path(id)).ok()?).ok()
    }

    /// Deletes every wrap of the key of a Space with its own password, because the Space is
    /// deleted. Fails if one could not be deleted.
    pub(crate) fn forget_own_files(&self, id: &str) -> std::io::Result<()> {
        for wrap in [
            self.period_path(id),
            self.period_wrapped_path(id),
            self.own_path(id),
        ] {
            remove(&wrap)?;
        }
        Ok(())
    }

    /// Notes a line about Space `id`'s password in the Audit log.
    fn record_own(&self, id: &str, key: &str, count: Option<u32>) -> Result<(), EngineError> {
        let me = sealedoff_policy::Endpoint::Space(id.into());
        self.note(key, me.clone(), me, count, None)
    }
}

/// The longest hint, in characters.
const MOST_HINT: usize = 100;

/// Returns a hint as it may be shown on the lock screen: plain text of at most [`MOST_HINT`]
/// characters, without invisible ones. Fails if it is longer or has control characters.
fn clean_hint(hint: Option<String>) -> Result<Option<String>, EngineError> {
    let Some(h) = hint
        .map(|h| sealedoff_protocol::without_hidden(h.trim()))
        .filter(|h| !h.is_empty())
    else {
        return Ok(None);
    };
    if sealedoff_protocol::seen(&h) > MOST_HINT || h.chars().any(char::is_control) {
        return Err(EngineError::Hint);
    }
    Ok(Some(h))
}

#[cfg(test)]
mod tests {
    //! A name in backquotes above a test is the journey in the Mac app's journeys that tests the same rule
    //! on real VMs.
    use super::*;
    use crate::devkeys::DevKeyStore;
    use crate::kinds::Kind;
    use sealedoff_hypervisor::fake::FakeHypervisor;
    use sealedoff_keyring::KdfParams;
    use sealedoff_policy::Level;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    const PW: &str = "lantern velvet orbit mango";

    fn fast() -> KdfParams {
        KdfParams {
            memory_kib: 64,
            iterations: 1,
            parallelism: 1,
        }
    }

    /// An engine for a test, with handles on its key store.
    struct T {
        m: SpaceManager,
        /// The reasons that the Touch ID prompts gave.
        prompts: Arc<Mutex<Vec<String>>>,
        /// Whether the Mac has Touch ID.
        touch: Arc<AtomicBool>,
        /// Whether every prompt is cancelled.
        refuse: Arc<AtomicBool>,
        /// Whether the chip does not answer.
        silent: Arc<AtomicBool>,
    }

    fn manager(dir: &Path) -> T {
        let keys = DevKeyStore::open(dir).unwrap();
        let (prompts, touch) = (keys.prompts.clone(), keys.has_touch_id.clone());
        let (refuse, silent) = (keys.refuse.clone(), keys.silent.clone());
        let mut m = crate::testkit::open(dir, Box::<FakeHypervisor>::default(), Box::new(keys));
        m.own_kdf = fast();
        T {
            m,
            prompts,
            touch,
            refuse,
            silent,
        }
    }

    /// Makes the Space Money, open and with its own password. The master password is set up first.
    fn money(dir: &Path) -> T {
        let mut t = manager(dir);
        t.m.set_up_keyring_with("a long master password", fast())
            .unwrap();
        t.m.create(Kind::Money, None).unwrap();
        t.m.start("money").unwrap();
        t.m.set_own_password("money", PW, Some("the fruit".into()), Period::TwoWeeks)
            .unwrap();
        t
    }

    fn why(r: Result<(), EngineError>) -> Why {
        match r {
            Err(EngineError::NeedsOwnPassword { why, .. }) => why,
            other => panic!("expected a password, got {other:?}"),
        }
    }

    /// *Restart* boots a running Space again with a new root and its old home. It asks for no
    /// second Touch ID, even if the Space opens with Touch ID every time. A Space that forgets
    /// starts empty, without a note that it forgot. A stopped Space is started, and asks. A
    /// throwaway cannot be restarted.
    #[test]
    fn restart_keeps_the_home_renews_the_root_and_asks_nothing() {
        use std::os::unix::fs::MetadataExt;
        let d = tempfile::tempdir().unwrap();
        let mut t = manager(d.path());
        let m = &mut t.m;
        m.create(Kind::Money, None).unwrap();
        assert_eq!(m.opens("money").unwrap(), Unlock::TouchIdEveryOpen);
        m.start("money").unwrap();
        let ino = |p: &Path| fs::metadata(p).unwrap().ino();
        let (home, root) = (ino(&m.top_path("money")), ino(&m.root_path("money")));
        t.prompts.lock().unwrap().clear();
        m.restart("money").unwrap();
        assert!(m.is_running("money"));
        assert!(
            t.prompts.lock().unwrap().is_empty(),
            "no Touch ID on restart"
        );
        assert_eq!(ino(&m.top_path("money")), home, "its home is the same disk");
        assert_ne!(ino(&m.root_path("money")), root, "its system starts fresh");
        assert!(
            m.snapshots("money").is_empty(),
            "a restart takes no snapshot"
        );

        // A Space that forgets gets a new, empty home, and there is no note that it forgot.
        let id = m.create(Kind::Incognito, None).unwrap().id;
        m.start(&id).unwrap();
        let home = ino(&m.top_path(&id));
        m.take_ended();
        t.prompts.lock().unwrap().clear();
        m.restart(&id).unwrap();
        assert!(m.is_running(&id) && t.prompts.lock().unwrap().is_empty());
        assert_ne!(ino(&m.top_path(&id)), home, "it starts clean");
        assert!(m.take_ended().is_empty(), "a restart is not a forget");

        // For a stopped Space, *Restart* is a start, which asks.
        m.lock("money").unwrap();
        m.restart("money").unwrap();
        assert!(m.is_running("money"));
        assert_eq!(*t.prompts.lock().unwrap(), vec!["open Money".to_string()]);

        // A throwaway cannot be restarted.
        let tw = m.new_throwaway_for(None).unwrap().id;
        assert!(matches!(m.restart(&tw), Err(EngineError::Throwaway(_))));
    }

    /// If the disk has no room for the record, every way in stays as it was, whichever step failed.
    #[test]
    fn a_password_that_cannot_be_recorded_changes_no_way_in() {
        use crate::testkit::can_write;
        let d = tempfile::tempdir().unwrap();
        let mut t = manager(d.path());
        let m = &mut t.m;
        m.create(Kind::Money, None).unwrap();
        m.start("money").unwrap();
        let other = "marble kettle river stone";
        can_write(d.path(), "spaces.json", false);
        assert!(m.set_own_password("money", PW, None, Period::Week).is_err());
        assert_eq!(m.opens("money").unwrap(), Unlock::TouchIdEveryOpen);
        assert!(!m.own_path("money").exists() && !m.period_path("money").exists());
        can_write(d.path(), "spaces.json", true);
        m.lock("money").unwrap();
        m.start("money").unwrap();
        m.set_own_password("money", PW, None, Period::Week).unwrap();
        m.lock("money").unwrap();

        // Both write the record as soon as the right password is typed. Here that write fails.
        let before = m.space("money").unwrap().clone();
        let sealed = fs::read(m.own_path("money")).unwrap();
        can_write(d.path(), "spaces.json", false);
        assert!(m
            .change_own_password("money", PW, other, None, Period::Day)
            .is_err());
        assert!(m
            .remove_own_password("money", PW, Unlock::WithSealedOff)
            .is_err());
        assert!(m.set_own_period("money", Period::TwoWeeks).is_err());
        assert_eq!(m.own_of("money").unwrap().period, Period::Week);
        assert!(m.set_own_period("money", Period::Always).is_err());
        assert!(
            m.own_of("money").unwrap().until.is_none(),
            "the stricter one"
        );
        can_write(d.path(), "spaces.json", true);
        assert_eq!(fs::read(m.own_path("money")).unwrap(), sealed);
        assert!(!m.key_path("money").exists() && !m.fallback_path("money").exists());
        assert_eq!(m.space("money").unwrap().opens, before.opens);
        m.start_with_own("money", PW).unwrap();
    }

    /// A chip that does not answer says nothing about the fingerprints. The period goes on, and the
    /// log does not report a change of fingerprints.
    #[test]
    fn a_chip_that_does_not_answer_ends_no_period() {
        let d = tempfile::tempdir().unwrap();
        let mut t = money(d.path());
        t.m.lock("money").unwrap();
        t.silent.store(true, Ordering::SeqCst);
        assert!(matches!(
            t.m.start("money"),
            Err(EngineError::Platform(PlatformError::Backend(_)))
        ));
        let log = t.m.activity(0);
        assert!(log.iter().all(|e| e.key != "feed.own.fingerprints"));
        t.silent.store(false, Ordering::SeqCst);
        t.m.start("money").unwrap();
    }

    #[test]
    fn its_own_password_replaces_every_other_way_in() {
        let d = tempfile::tempdir().unwrap();
        let mut t = money(d.path());
        let m = &mut t.m;
        assert!(
            !m.key_path("money").exists(),
            "no Secure Enclave wrap the Mac's password opens"
        );
        assert!(!m.fallback_path("money").exists(), "no fallback wrap");
        assert!(m.own_path("money").exists());
        assert_eq!(m.opens("money").unwrap(), Unlock::OwnPassword);
        let o = m.opening("money").unwrap();
        assert!(o.until.is_some() && o.why.is_none() && o.has_hint);
        m.lock("money").unwrap();
        // The master password does not open it (SE-2).
        assert!(matches!(
            m.start_with_master_password("money", "a long master password"),
            Err(EngineError::OwnPasswordOnly(_))
        ));
        // Within the period Touch ID opens it, with the Space's name in the prompt.
        t.prompts.lock().unwrap().clear();
        m.start("money").unwrap();
        assert_eq!(*t.prompts.lock().unwrap(), vec!["open Money".to_string()]);
        let feed: Vec<String> = m.activity(0).into_iter().map(|e| e.key).collect();
        assert!(feed.contains(&"feed.own.set".to_string()));
        assert!(
            m.without_fallback().is_empty(),
            "not listed as waiting for the master password"
        );
    }

    /// A wrap that somebody puts where the old one was, or that a crash left while the password was
    /// set, is no way in. Opening the Space does not wrap its key for the master password, and a
    /// start deletes such a file.
    #[test]
    fn a_wrap_beside_its_own_password_is_never_covered_and_goes_at_start() {
        let d = tempfile::tempdir().unwrap();
        let mut t = money(d.path());
        let (wrapped, fallback) = (t.m.key_path("money"), t.m.fallback_path("money"));
        t.m.lock("money").unwrap();
        fs::write(&wrapped, b"x").unwrap();
        t.m.start("money").unwrap();
        assert!(!fallback.exists(), "opening wrote no fallback wrap");
        t.m.lock("money").unwrap();
        // The files as a crash leaves them, right after the record was saved.
        fs::write(&fallback, b"y").unwrap();
        drop(t);
        let mut t = manager(d.path());
        assert!(!wrapped.exists() && !fallback.exists(), "gone at start");
        t.m.start_with_own("money", PW).unwrap();
        // A Space without its own password keeps both of its wraps.
        t.m.create(Kind::Work, None).unwrap();
        drop(t);
        let t = manager(d.path());
        assert!(t.m.key_path("work").exists() && t.m.fallback_path("work").exists());
    }

    /// The clean-up must not delete a Space's last way in: it does nothing without the password's
    /// own wrap, nor because of a record that wasn't trusted, even after that record was sealed
    /// again.
    #[test]
    fn the_clean_up_at_start_never_takes_the_last_way_in() {
        let d = tempfile::tempdir().unwrap();
        let t = money(d.path());
        let (wrapped, own) = (t.m.key_path("money"), t.m.own_path("money"));
        drop(t);
        let sealed = fs::read(&own).unwrap();
        fs::write(&wrapped, b"x").unwrap();
        // The password's wrap is damaged, or missing.
        fs::write(&own, &sealed[..sealed.len() / 2]).unwrap();
        drop(manager(d.path()));
        assert!(wrapped.exists(), "its own wrap is damaged");
        fs::remove_file(&own).unwrap();
        drop(manager(d.path()));
        assert!(wrapped.exists(), "its own wrap is gone");
        fs::write(&own, &sealed).unwrap();
        // The record was edited without the key. It is not trusted at the next start, but is sealed
        // again then.
        let spaces = d.path().join("spaces.json");
        let edited = crate::testkit::text_of(d.path(), "spaces.json") + "\n";
        fs::write(&spaces, edited).unwrap();
        let mut t = manager(d.path());
        assert!(t.m.take_distrusted().contains(&"spaces"));
        assert!(wrapped.exists(), "the record wasn't trusted");
        drop(t);
        let mut t = manager(d.path());
        assert!(t.m.take_distrusted().is_empty());
        assert!(wrapped.exists(), "nothing has shown the password is real");
        // The password has opened the Space, so it is known to be the way in.
        t.m.start_with_own("money", PW).unwrap();
        drop(t);
        drop(manager(d.path()));
        assert!(!wrapped.exists());
    }

    /// A record that was edited without the key cannot choose how its Space opens. The Space asks
    /// for Touch ID every time and closes when the Mac locks, until the user turns that off, or it
    /// keeps its own password.
    #[test]
    fn a_distrusted_space_opens_with_touch_id_every_time_or_its_own_password() {
        let d = tempfile::tempdir().unwrap();
        let mut t = money(d.path());
        t.m.create(Kind::Work, None).unwrap();
        t.m.set_opens("work", Unlock::TouchIdEveryOpen).unwrap();
        drop(t);
        let path = d.path().join("spaces.json");
        let mut spaces: serde_json::Value =
            serde_json::from_str(&crate::testkit::text_of(d.path(), "spaces.json")).unwrap();
        for id in ["work", "money"] {
            spaces[id]["opens"] = serde_json::to_value(Unlock::WithSealedOff).unwrap();
        }
        fs::write(&path, serde_json::to_vec(&spaces).unwrap()).unwrap();
        let mut t = manager(d.path());
        assert!(t.m.take_distrusted().contains(&"spaces"));
        assert_eq!(t.m.opens("work").unwrap(), Unlock::TouchIdEveryOpen);
        assert_eq!(t.m.opens("money").unwrap(), Unlock::OwnPassword);
        // A preset that opens with SealedOff does not change this.
        t.m.set_level("work", Level::Everyday).unwrap();
        for _ in 0..2 {
            t.m.start("work").unwrap();
            t.m.lock("work").unwrap();
        }
        assert_eq!(t.prompts.lock().unwrap().len(), 2, "asked each time");
        // The period ended when the record was not trusted, so the password is needed and not Touch
        // ID.
        assert!(matches!(
            t.m.start("money"),
            Err(EngineError::NeedsOwnPassword { .. })
        ));
        t.m.start_with_own("money", PW).unwrap();
    }

    #[test]
    fn the_password_is_asked_again_after_a_restart_a_fingerprint_change_or_the_end() {
        let d = tempfile::tempdir().unwrap();
        let mut t = money(d.path());
        t.m.lock("money").unwrap();
        // After a restart, the clean-up at start ends the period and deletes its key.
        t.m.boot = "after a restart".into();
        t.m.sweep_periods();
        assert!(!t.m.period_path("money").exists());
        assert_eq!(why(t.m.start("money")), Why::Restarted);
        t.m.start_with_own("money", PW).unwrap();
        t.m.lock("money").unwrap();
        t.m.start("money").unwrap();
        t.m.lock("money").unwrap();
        // After a fingerprint was added or removed, the period's key no longer opens.
        DevKeyStore::change_fingerprints(d.path()).unwrap();
        assert_eq!(why(t.m.start("money")), Why::Fingerprints);
        assert!(!t.m.period_path("money").exists());
        t.m.start_with_own("money", PW).unwrap();
        t.m.lock("money").unwrap();
        // The period runs out.
        t.m.own_skew = 15 * DAY;
        assert_eq!(why(t.m.start("money")), Why::Expired);
        // The user asks for the password again now.
        t.m.start_with_own("money", PW).unwrap();
        t.m.lock("money").unwrap();
        t.m.ask_own_again("money").unwrap();
        assert_eq!(why(t.m.start("money")), Why::Asked);
        // With *Always ask* there is no period.
        t.m.set_own_period("money", Period::Always).unwrap();
        t.m.start_with_own("money", PW).unwrap();
        assert!(!t.m.period_path("money").exists());
        t.m.lock("money").unwrap();
        assert_eq!(why(t.m.start("money")), Why::Never);
    }

    #[test]
    fn wrong_passwords_slow_down_and_never_lock_out() {
        let d = tempfile::tempdir().unwrap();
        let mut t = money(d.path());
        t.m.lock("money").unwrap();
        t.m.ask_own_again("money").unwrap();
        for n in 1..=6u32 {
            match t.m.start_with_own("money", "not the password at all") {
                Err(EngineError::WrongOwnPassword { tries, wait, .. }) => {
                    assert_eq!((tries, wait), (n, if n <= 5 { 0 } else { 30 }));
                }
                other => panic!("{other:?}"),
            }
        }
        // The seventh try must wait, even with the right password. The count is kept on the sealed
        // record.
        assert!(matches!(
            t.m.start_with_own("money", PW),
            Err(EngineError::OwnPasswordWait { .. })
        ));
        let again = manager(d.path());
        assert_eq!(again.m.opening("money").unwrap().tries, 6);
        drop(again);
        t.m.own_skew = 31;
        t.m.start_with_own("money", PW).unwrap();
        assert_eq!(t.m.opening("money").unwrap().tries, 0);
        let feed: Vec<String> = t.m.activity(0).into_iter().map(|e| e.key).collect();
        assert!(feed.contains(&"feed.own.tries".to_string()));
    }

    #[test]
    fn taking_it_off_brings_back_the_master_password_and_recovery_key() {
        let d = tempfile::tempdir().unwrap();
        let mut t = money(d.path());
        assert!(matches!(
            t.m.remove_own_password("money", "wrong password here", Unlock::TouchIdEveryOpen),
            Err(EngineError::WrongOwnPassword { .. })
        ));
        t.m.remove_own_password("money", PW, Unlock::TouchIdEveryOpen)
            .unwrap();
        assert!(t.m.key_path("money").exists() && t.m.fallback_path("money").exists());
        assert!(!t.m.own_path("money").exists() && !t.m.period_path("money").exists());
        assert_eq!(t.m.opens("money").unwrap(), Unlock::TouchIdEveryOpen);
        t.m.lock("money").unwrap();
        t.m.start_with_master_password("money", "a long master password")
            .unwrap();
    }

    #[test]
    fn a_mac_without_touch_id_asks_for_the_password_every_time() {
        let d = tempfile::tempdir().unwrap();
        let mut t = manager(d.path());
        t.touch.store(false, Ordering::SeqCst);
        t.m.create(Kind::Money, None).unwrap();
        t.m.start("money").unwrap();
        t.m.set_own_password("money", PW, None, Period::TwoWeeks)
            .unwrap();
        assert!(!t.m.period_path("money").exists());
        t.m.lock("money").unwrap();
        assert_eq!(why(t.m.start("money")), Why::NoTouchId);
        t.m.start_with_own("money", PW).unwrap();
    }

    #[test]
    fn with_sealedoff_asks_once_per_lock_and_every_time_asks_every_time() {
        let d = tempfile::tempdir().unwrap();
        let mut t = manager(d.path());
        t.m.create(Kind::Work, None).unwrap();
        t.m.create(Kind::Personal, None).unwrap();
        t.m.create(Kind::Money, None).unwrap();
        assert_eq!(t.m.opens("work").unwrap(), Unlock::WithSealedOff);
        assert_eq!(t.m.opens("money").unwrap(), Unlock::TouchIdEveryOpen);
        for id in ["work", "personal", "money"] {
            t.m.start(id).unwrap();
        }
        // Work and Personal share one Touch ID; Money asked for its own.
        assert_eq!(t.prompts.lock().unwrap().len(), 2);
        t.m.lock_all().unwrap();
        t.prompts.lock().unwrap().clear();
        t.m.start("work").unwrap();
        t.m.start("money").unwrap();
        t.m.lock("money").unwrap();
        t.m.start("money").unwrap();
        assert_eq!(
            t.prompts.lock().unwrap().len(),
            3,
            "a lock asks again; Money every time"
        );
    }

    /// Turning *Touch ID every time* off needs a Touch ID of its own, even while a session is open,
    /// and nothing changes if it is refused. Turning it on asks for nothing.
    #[test]
    fn asking_every_time_is_turned_off_only_with_touch_id() {
        let d = tempfile::tempdir().unwrap();
        let mut t = manager(d.path());
        t.m.create(Kind::Work, None).unwrap();
        t.m.create(Kind::Money, None).unwrap();
        t.m.start("work").unwrap();
        t.prompts.lock().unwrap().clear();

        t.refuse.store(true, Ordering::SeqCst);
        assert!(matches!(
            t.m.set_opens("money", Unlock::WithSealedOff),
            Err(EngineError::Platform(
                sealedoff_hypervisor::PlatformError::Cancelled
            ))
        ));
        assert_eq!(t.m.opens("money").unwrap(), Unlock::TouchIdEveryOpen);
        t.refuse.store(false, Ordering::SeqCst);

        t.m.set_opens("money", Unlock::WithSealedOff).unwrap();
        assert_eq!(t.prompts.lock().unwrap().len(), 1, "its own Touch ID");
        assert_eq!(t.m.opens("money").unwrap(), Unlock::WithSealedOff);
        t.m.set_opens("money", Unlock::TouchIdEveryOpen).unwrap();
        assert_eq!(
            t.prompts.lock().unwrap().len(),
            1,
            "tightening asks nothing"
        );
    }

    /// `mac-lock/an-ordinary-space-stays-open`, `mac-lock/a-space-that-asks-closes`,
    /// `mac-lock/a-lock-takes-no-snapshot-of-an-open-space`.
    #[test]
    fn the_mac_s_lock_closes_only_the_spaces_that_ask() {
        let d = tempfile::tempdir().unwrap();
        let mut t = manager(d.path());
        t.m.create(Kind::Work, None).unwrap();
        t.m.create(Kind::Money, None).unwrap();
        t.m.create(Kind::Personal, None).unwrap();
        t.m.set_opens("personal", Unlock::TouchIdEveryOpen).unwrap();
        // Open one Space that opens with SealedOff and two that ask.
        for id in ["work", "money", "personal"] {
            t.m.start(id).unwrap();
        }
        assert!(t.m.any_asking());
        // The Mac locks: the two that ask close, and their keys are dropped.
        let mut closed = t.m.close_asking(false).unwrap();
        closed.sort();
        assert_eq!(closed, ["money", "personal"]);
        assert!(
            t.m.is_running("work"),
            "Work opens with SealedOff: it stays open"
        );
        assert!(!t.m.is_running("money") && !t.m.is_running("personal"));
        assert!(t.m.running_key("money").is_none(), "its key is dropped");
        assert!(
            t.m.snapshots("work").is_empty(),
            "no snapshot of a Space that stayed open"
        );
        assert_eq!(
            t.m.snapshots("money").len(),
            1,
            "one of a Space that closed"
        );
        // The log gives the reason for each, and a second lock finds nothing to close.
        let lines: Vec<_> =
            t.m.audit()
                .entries
                .into_iter()
                .filter(|e| e.entry.key == crate::FEED_CLOSED_WITH_MAC)
                .collect();
        assert_eq!(lines.len(), 2, "the Audit log says why each closed");
        assert!(!t.m.any_asking());
        assert!(
            t.m.close_asking(false).unwrap().is_empty(),
            "a second lock closes nothing"
        );
        assert!(t.m.is_running("work"));
    }

    /// `mac-lock/the-session-survives-the-lock`, `settings/touch-id-after-lock`.
    #[test]
    fn the_with_sealedoff_session_outlives_the_mac_s_lock_unless_asked() {
        let d = tempfile::tempdir().unwrap();
        let mut t = manager(d.path());
        t.m.create(Kind::Work, None).unwrap();
        t.m.create(Kind::Personal, None).unwrap();
        t.m.start("work").unwrap();
        assert_eq!(t.prompts.lock().unwrap().len(), 1);
        // The Mac locks and unlocks: Personal starts without a second Touch ID.
        t.m.close_asking(false).unwrap();
        t.m.start("personal").unwrap();
        assert_eq!(
            t.prompts.lock().unwrap().len(),
            1,
            "the session outlived the lock"
        );
        // With *Ask for Touch ID again after my Mac locks* on, the next start asks.
        t.m.close_asking(true).unwrap();
        assert!(
            t.m.is_running("work") && t.m.is_running("personal"),
            "running Spaces stay open"
        );
        t.m.lock("personal").unwrap();
        t.m.start("personal").unwrap();
        assert_eq!(t.prompts.lock().unwrap().len(), 2, "it asked again");
        // *Stop all* ends the session too.
        t.m.end_session();
        t.m.lock("personal").unwrap();
        t.m.start("personal").unwrap();
        assert_eq!(t.prompts.lock().unwrap().len(), 3);
    }

    /// `mac-lock/a-space-that-asks-and-forgets-pauses`.
    #[test]
    fn a_space_that_asks_and_forgets_is_paused_by_the_mac_s_lock() {
        let d = tempfile::tempdir().unwrap();
        let mut t = manager(d.path());
        t.m.create(Kind::Incognito, None).unwrap();
        t.m.create(Kind::Personal, None).unwrap();
        t.m.set_forgets("personal", true).unwrap();
        t.m.set_opens("incognito", Unlock::TouchIdEveryOpen)
            .unwrap();
        t.m.start("incognito").unwrap();
        t.m.start("personal").unwrap();
        assert_eq!(t.m.close_asking(false).unwrap(), ["incognito"]);
        assert!(t.m.is_paused("incognito"), "paused, not forgotten");
        assert!(
            t.m.is_running("personal") && !t.m.is_paused("personal"),
            "it opens with SealedOff"
        );
        assert!(t
            .m
            .audit()
            .entries
            .iter()
            .any(|e| e.entry.key == crate::FEED_PAUSED_WITH_MAC));
        assert!(
            t.m.close_asking(false).unwrap().is_empty(),
            "already paused: a second lock closes nothing"
        );
        // Resuming asks before the Space is shown again.
        t.prompts.lock().unwrap().clear();
        t.m.start("incognito").unwrap();
        assert!(!t.m.is_paused("incognito"));
        assert_eq!(
            t.prompts.lock().unwrap().len(),
            1,
            "Touch ID before it shows"
        );
    }

    #[test]
    fn a_choice_made_by_hand_survives_a_level_change() {
        let d = tempfile::tempdir().unwrap();
        let mut t = manager(d.path());
        t.m.create(Kind::Work, None).unwrap();
        t.m.set_opens("work", Unlock::TouchIdEveryOpen).unwrap();
        t.m.set_level("work", Level::Everyday).unwrap();
        assert_eq!(t.m.opens("work").unwrap(), Unlock::TouchIdEveryOpen);
        let o = t.m.opening("work").unwrap();
        assert!(o.chosen && o.default == Unlock::WithSealedOff);
        // A preset can suggest a password, but it does not set one.
        t.m.set_level("work", Level::LockedDown).unwrap();
        assert_eq!(t.m.opens("work").unwrap(), Unlock::TouchIdEveryOpen);
    }

    #[test]
    fn a_space_that_forgets_has_no_password_of_its_own() {
        let d = tempfile::tempdir().unwrap();
        let mut t = money(d.path());
        assert!(matches!(
            t.m.set_forgets("money", true),
            Err(EngineError::OwnPasswordFirst(_))
        ));
        t.m.create(Kind::Incognito, None).unwrap();
        t.m.start("incognito").unwrap();
        assert!(matches!(
            t.m.set_own_password("incognito", PW, None, Period::Day),
            Err(EngineError::OwnNotForForgetting(_))
        ));
    }

    #[test]
    fn a_guessable_password_is_refused_and_change_needs_the_old_one() {
        let d = tempfile::tempdir().unwrap();
        let mut t = money(d.path());
        assert!(matches!(
            t.m.change_own_password("money", PW, "money2024", None, Period::Day),
            Err(EngineError::Guessable)
        ));
        assert!(t
            .m
            .change_own_password(
                "money",
                "not it at all",
                "a brand new sentence",
                None,
                Period::Day
            )
            .is_err());
        t.m.change_own_password("money", PW, "a brand new sentence", None, Period::Day)
            .unwrap();
        assert!(t
            .m
            .check_own_password("money", "a brand new sentence")
            .unwrap());
        assert!(!t.m.check_own_password("money", PW).unwrap());
        assert!(t.m.own_hint("money").unwrap().is_none());
    }

    #[test]
    fn a_guessable_password_is_caught_and_a_sentence_is_fine() {
        for p in [
            "short",
            "money123",
            "Money!",
            "password1",
            "12345678901",
            "SealedOff",
        ] {
            assert!(guessable(p, "Money"), "{p}");
        }
        for p in [
            "lantern velvet orbit mango",
            "my bank is not your bank",
            "Tr0ub4dor&3x!",
        ] {
            assert!(!guessable(p, "Money"), "{p}");
        }
    }

    /// A password typed on another keyboard opens the Space. A password that is tried in two
    /// spellings and is wrong in both counts as one try.
    #[test]
    fn its_own_password_in_either_spelling_and_a_wrong_one_counts_once() {
        let d = tempfile::tempdir().unwrap();
        let mut t = money(d.path());
        let set = "gru\u{308}ne A\u{308}pfel im Korb";
        t.m.change_own_password("money", PW, set, None, Period::TwoWeeks)
            .unwrap();
        for typed in [set, "grüne Äpfel im Korb", "grüne　Äpfel　im　Korb"] {
            t.m.lock("money").unwrap();
            t.m.start_with_own("money", typed).unwrap();
        }
        t.m.lock("money").unwrap();
        for n in 1..=2 {
            match t.m.start_with_own("money", "gru\u{308}ne Birnen im Korb") {
                Err(EngineError::WrongOwnPassword { tries, .. }) => assert_eq!(tries, n),
                other => panic!("{other:?}"),
            }
        }
        t.m.start_with_own("money", set).unwrap();
    }

    #[test]
    fn waits_grow_after_five_and_never_lock_out() {
        let w: Vec<u64> = (1..=9).map(wait_after).collect();
        assert_eq!(w, vec![0, 0, 0, 0, 0, 30, 60, 300, 300]);
    }
}
