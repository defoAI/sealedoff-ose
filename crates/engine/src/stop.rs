// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Stops, locks and deletes Spaces.
//!
//! Locking a Space stops its virtual machine and removes its key from memory, so that its files are
//! unreadable until the user opens it again. A Space that forgets everything when it closes is the
//! exception: stopping it would erase its files, so it is paused and its key stays in memory.
//!
//! How it works:
//! 1. What the Space was using is taken back: the microphone, a USB device, its place on the
//!    clipboard.
//! 2. The VM is stopped, then its appliances, and its encrypted disks are closed.
//! 3. A snapshot of its files is taken from the closed disk, if one was asked for.
//!
//! Where it fits:
//! - Called by the app when the user stops or deletes a Space, and through the Mac host session
//!   (`crates/desktop-macos/src/ending.rs`) when the Mac locks, sleeps or switches user.
//! - Starting a Space is the reverse, and is in `start.rs`. Erasing a throwaway is in
//!   `throwaways.rs`; what a snapshot is, is in `snapshots.rs`.

use crate::error::{said, say};
use crate::keeprunning::FEED_ENDED;
use crate::{
    devices, macs, remove, remove_said, snapshots, throwaways, EngineError, Running, SpaceManager,
};
use sealedoff_hypervisor::VmState;
use sealedoff_policy::Endpoint;

/// The feed's line for a Space that the user stopped.
pub(crate) const FEED_STOPPED: &str = "feed.open.stopped";

/// The feed's line for a Space that closed because the Mac locked.
pub const FEED_CLOSED_WITH_MAC: &str = "feed.open.closedWithMac";

/// The feed's line for a Space that forgets and was paused because the Mac locked.
pub const FEED_PAUSED_WITH_MAC: &str = "feed.open.pausedWithMac";

/// The feed's line for a Mac Space stopped before it finished shutting down, because it took too
/// long or the Mac went to sleep.
pub const FEED_STOPPED_EARLY: &str = "feed.open.stoppedEarly";

/// Why a running Space is closed. It decides what the feed says and what the user reads about a
/// device that comes back.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Closing {
    /// The user stopped the Space, or SealedOff quits.
    Asked,
    /// The Mac locked, went to sleep or switched to another user.
    WithMac,
    /// The Space's VM ended by itself.
    Ended,
}

impl Closing {
    /// Returns the feed's line for a Space that was closed for this reason.
    fn line(self) -> &'static str {
        match self {
            Closing::WithMac => FEED_CLOSED_WITH_MAC,
            Closing::Asked => FEED_STOPPED,
            Closing::Ended => FEED_ENDED,
        }
    }
}

impl SpaceManager {
    /// Locks one Space (SE-4): stops its VM and drops its key. A Space that forgets is paused
    /// instead, and its key stays in memory.
    pub fn lock(&mut self, id: &str) -> Result<(), EngineError> {
        self.lock_with(id, Some(snapshots::Reason::Lock))
    }

    /// Locks Space `id`, and takes a snapshot of its home once its disk is closed (never of a Space
    /// that forgets). `snapshot` is the reason the snapshot is given; with `None`, no snapshot is
    /// taken. A restore passes `None`, because it takes its own "before" snapshot.
    pub fn lock_with(
        &mut self,
        id: &str,
        snapshot: Option<snapshots::Reason>,
    ) -> Result<(), EngineError> {
        self.close_one(id, snapshot, Closing::Asked)
    }

    /// Locks Space `id` like [`Self::lock_with`], for the reason `why`.
    pub(crate) fn close_one(
        &mut self,
        id: &str,
        snapshot: Option<snapshots::Reason>,
        why: Closing,
    ) -> Result<(), EngineError> {
        let forgets = self.record(id)?.disposable;
        // A Space that is paused, or is being paused or resumed, is ended by a stop as well.
        if self.end_pause(id, why.line())? {
            return Ok(());
        }
        // A Space that stops or is paused no longer hears the microphone.
        self.listening_ends_for(id);
        // A device handed to the Space goes back before anything else, whether the Space is stopped
        // or paused (DV-7).
        self.device_back(
            id,
            match why {
                Closing::WithMac => devices::Left::MacLocked,
                Closing::Asked | Closing::Ended => devices::Left::SpaceStopped,
            },
        );
        // A Space that forgets is paused behind a lock, never stopped, because stopping would erase
        // its files. The window host hides its windows.
        if forgets {
            return self.pause_in_memory(id, why);
        }
        // What was copied in the Space can't be pasted elsewhere once the Space is closed.
        self.clipboard.forget(&Endpoint::Space(id.into()));
        let mut timed = sealedoff_devlog::span("space", id, || "stop".into());
        let was_running = self.running.contains_key(id);
        self.stop_vm(id, why, &mut timed)?;
        // The disk is closed now, so its file can be copied. A lock of a Space that did not run
        // adds no snapshot, because nothing can have changed.
        if let Some(reason) = snapshot {
            if was_running || reason != snapshots::Reason::Lock {
                said(
                    format_args!("{id}: no snapshot"),
                    self.take_snapshot(id, reason).map(|_| ()),
                );
                timed.step("snapshot taken");
            }
        }
        timed.end(None::<&EngineError>);
        Ok(())
    }

    /// Pauses Space `id` in memory, if it runs, and its appliances with it.
    fn pause_in_memory(&mut self, id: &str, why: Closing) -> Result<(), EngineError> {
        let Some(r) = self.running.get_mut(id) else {
            return Ok(());
        };
        // Only a paused VM counts as locked already: one whose process does not answer may still be
        // running.
        if r.vm.state() == VmState::Paused {
            return Ok(());
        }
        r.vm.pause()?;
        if let Some(c) = r.chain.as_mut() {
            c.pause();
        }
        if why == Closing::WithMac {
            self.note_space(id, FEED_PAUSED_WITH_MAC);
        }
        Ok(())
    }

    /// Notes whether Space `id`, which was asked to end its programs, had done so in time.
    pub fn ended_by_itself(&mut self, id: &str, clean: bool) {
        if let Some(r) = self.running.get_mut(id) {
            r.clean = Some(clean);
        }
    }

    /// Ends Space `id`'s VM, if it runs, closes its disks and drops its key.
    fn stop_vm(
        &mut self,
        id: &str,
        why: Closing,
        timed: &mut sealedoff_devlog::Span,
    ) -> Result<(), EngineError> {
        // From here on the Space no longer counts as running, whatever fails below.
        let Some(mut r) = self.running.remove(id) else {
            return Ok(());
        };
        self.end_capture(id, crate::capture::Ended::SpaceStopped);
        // A Mac Space is first asked to shut down by itself, so that its disk is left clean. If it
        // doesn't in time, it is stopped anyway.
        let cut_short = r.mac
            && !macs::shut_down(
                &mut r.vm,
                r.stop_asked,
                self.macs.shutdown_wait,
                &self.sleep,
            );
        if cut_short {
            say(format_args!("{id}: did not shut down in time: stopped"));
        }
        match r.clean {
            Some(clean) => self.ended_clean.insert(id.into(), clean),
            None => self.ended_clean.remove(id),
        };
        // A container or a database that was cut off is worth a line, since it may have lost something.
        let cut_short = cut_short || r.clean == Some(false) && !r.services.is_empty();
        let stopped = self.end_run(id, &mut r, false, |step| timed.step(step));
        // The root layer was for this run alone, and its key is gone with the run.
        remove_said(&self.root_path(id));
        let mac = r.mac;
        drop(r.vm);
        // Record the Mac's NVRAM as it was left, now that its VM process is gone.
        if mac {
            self.record_nvram(id);
        }
        timed.step("disks closed");
        stopped?;
        self.note_space(
            id,
            match cut_short {
                true => FEED_STOPPED_EARLY,
                false => why.line(),
            },
        );
        Ok(())
    }

    /// Stops the VM of Space `id`, then its appliances (with `forgets` their disks are deleted
    /// too), then closes its disks. All three are done even if one fails; a failure of the VM is
    /// returned afterwards.
    pub(crate) fn end_run(
        &self,
        id: &str,
        r: &mut Running,
        forgets: bool,
        mut step: impl FnMut(&str),
    ) -> Result<(), EngineError> {
        let stopped = r.vm.stop();
        step("VM stopped");
        self.stop_chain(id, r.chain.take(), forgets);
        step("network taken");
        if let Some(mut root) = r.root.take() {
            root.stop();
        }
        r.private.stop();
        Ok(stopped?)
    }

    /// Stops every running Space and ends the "with SealedOff" session, because SealedOff is
    /// quitting or for the CLI's `lock-all`. Every Space is tried, whatever happens to another, and
    /// a failure is returned only after that. A Space that forgets and can't be paused is ended
    /// instead, so that nothing stays open.
    pub fn lock_all(&mut self) -> Result<(), EngineError> {
        let mut ids = self.running_ids();
        // A pause or a resume under way is ended, so that it does not hold up quitting. A Space
        // that is paused stays paused.
        ids.extend(self.turning_ids());
        let first = self.close(&ids, Closing::Asked);
        self.clear_captures();
        self.end_session();
        first.map_or(Ok(()), Err)
    }

    /// Closes the Spaces that ask before they open, because the Mac locked, is about to sleep or
    /// switched to another user (SE-4).
    ///
    /// Such a Space ([`sealedoff_policy::Unlock::closes_with_mac`]) stops, its key is dropped and a
    /// snapshot is taken; if it forgets, it is paused. Every other Space keeps running, protected
    /// by the Mac's own lock. `end_session` also ends the "with SealedOff" session, for a user who
    /// chose Touch ID after each lock. Returns the Spaces that closed; a failure is returned only
    /// after every Space was tried.
    pub fn close_asking(&mut self, end_session: bool) -> Result<Vec<String>, EngineError> {
        let ids = self.asking_ids();
        self.close_with_mac(&ids, end_session)
    }

    /// Closes `ids`, the Spaces the caller got from [`Self::asking_ids`], as [`Self::close_asking`]
    /// does. The Mac host closes their windows in between.
    pub fn close_with_mac(
        &mut self,
        ids: &[String],
        end_session: bool,
    ) -> Result<Vec<String>, EngineError> {
        let first = self.close(ids, Closing::WithMac);
        if end_session {
            self.end_session();
        }
        first.map_or(Ok(ids.to_vec()), Err)
    }

    /// Returns the running Spaces that close when the Mac locks: those that ask before they open
    /// and are not already paused by an earlier lock.
    pub fn asking_ids(&self) -> Vec<String> {
        self.running
            .iter()
            .filter(|(id, r)| {
                // The VM's state is asked for last, because a VM process that hangs is slow to
                // answer.
                self.opens(id).is_ok_and(|o| o.closes_with_mac()) && r.vm.state() != VmState::Paused
            })
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Checks whether any running Space would close when the Mac locks. Only then is the Mac's
    /// sleep held up.
    pub fn any_asking(&self) -> bool {
        !self.asking_ids().is_empty()
    }

    /// Ends the "with SealedOff" session, so that the next such opening asks for Touch ID again:
    /// after Stop all, when quitting, or after the Mac locked if the user chose that.
    pub fn end_session(&self) {
        self.keys.end_session();
    }

    /// Returns the signal that is set when the Mac is about to sleep.
    pub fn sleep_signal(&self) -> macs::SleepSignal {
        self.sleep.clone()
    }

    /// Closes the Spaces `ids`. Every Mac Space among them is asked to shut down first, all at the
    /// same time; then each Space is locked. Returns the first failure, after all were tried.
    fn close(&mut self, ids: &[String], why: Closing) -> Option<EngineError> {
        self.ask_macs_to_shut_down(ids);
        let mut first = None;
        for id in ids {
            if !self.running.contains_key(id) && !self.turning.contains_key(id) {
                continue;
            }
            if let Err(e) = self.close_one(id, Some(snapshots::Reason::Lock), why) {
                say(format_args!("{id} did not lock: {}", e.for_log()));
                // A Space that forgets and could not be paused would stay open, so it is ended and
                // its files are erased.
                let still_open = self
                    .running
                    .get(id)
                    .is_some_and(|r| r.vm.state() != VmState::Paused);
                if still_open {
                    said(
                        format_args!("{id} did not end either"),
                        self.forget(id, throwaways::Ended::Forgotten),
                    );
                }
                first.get_or_insert(e);
            }
        }
        first
    }

    /// Deletes the Space, its key and its disk (SP-2). The key goes before the disk: without it the
    /// disk can't be read, even if a copy of the file survives elsewhere. If the key can't be
    /// deleted, the Space stays and an error is returned.
    pub fn delete(&mut self, id: &str) -> Result<(), EngineError> {
        if self.is_throwaway(id) {
            return self.forget(id, throwaways::Ended::Forgotten);
        }
        if self.running.contains_key(id) {
            return Err(EngineError::Running(id.into()));
        }
        // An assistant that was let into this Space loses it.
        self.record(id)?;
        self.settled(id)?;
        self.end_pause(id, FEED_STOPPED)?;
        let mut door = self.door();
        if door.forget(id) {
            self.keep_door(&door)?;
        }
        // The rules go before the Space's record, so that being cut off here leaves none for a new
        // Space with the same id.
        if self.rules.forget(&Endpoint::Space(id.into())) {
            self.save_rules()?;
        }
        // The key, in both its wraps. A failure here ends the deletion with the Space still in the
        // list.
        for wrap in [self.key_path(id), self.fallback_path(id)] {
            remove(&wrap)?;
        }
        self.forget_own_files(id)?;
        self.device_rules_forget(id);
        self.clear_capture(id);
        // The disks can't be read any more, so a file that can't be deleted is only logged.
        for file in [
            self.top_path(id),
            self.root_path(id),
            self.nvram_path(id),
            self.vpn_path(id),
        ] {
            remove_said(&file);
        }
        self.macs.keys.remove(id);
        self.macs.failed.remove(id);
        self.remove_appliance_layers(id, true, &[]);
        self.delete_snapshots(id);
        self.forget_startup(id);
        // The record goes last.
        self.spaces.remove(id);
        self.save()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kinds::Kind;
    use crate::testkit::manager;
    use std::fs::{set_permissions, Permissions};
    use std::os::unix::fs::PermissionsExt;

    /// A VM that does not answer is not taken for a paused one: a Space that forgets is ended, its
    /// key and its files are gone, and an error says that it did not lock.
    #[test]
    fn a_space_that_forgets_and_does_not_answer_is_ended() {
        let dir = tempfile::tempdir().unwrap();
        let vms = sealedoff_hypervisor::fake::FakeHypervisor::default();
        let failed = vms.ended.clone();
        let keys = crate::devkeys::DevKeyStore::open(dir.path()).unwrap();
        let mut m = crate::testkit::open(dir.path(), Box::new(vms), Box::new(keys));
        let id = m.create(Kind::Incognito, None).unwrap().id;
        for with_mac in [false, true] {
            m.start(&id).unwrap();
            failed.lock().unwrap().push(id.clone());
            assert_eq!(m.state(&id), VmState::Failed);
            let answer = match with_mac {
                true => m
                    .close_with_mac(std::slice::from_ref(&id), false)
                    .map(|_| ()),
                false => m.lock_all(),
            };
            assert!(answer.is_err());
            assert!(!m.is_running(&id) && !m.top_path(&id).exists());
            failed.lock().unwrap().clear();
        }
    }

    #[test]
    fn a_space_whose_key_cannot_be_deleted_is_not_said_to_be_gone() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        m.create(Kind::Work, None).unwrap();
        let keys = dir.path().join("keys");
        set_permissions(&keys, Permissions::from_mode(0o500)).unwrap();
        let kept = m.delete("work");
        set_permissions(&keys, Permissions::from_mode(0o700)).unwrap();
        assert!(matches!(kept, Err(EngineError::Io(_))));
        assert!(m.space("work").is_some() && m.key_path("work").exists());
        m.delete("work").unwrap();
        assert!(m.space("work").is_none() && !m.key_path("work").exists());
    }
}
