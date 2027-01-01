// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps chosen Spaces running: starts them with SealedOff, and again when their virtual machine
//! ends by itself.
//!
//! The user turns on *Keep running* for a Space. Only a Space that opens with SealedOff and keeps
//! its files can have it: a Space that asks before it opens closes when the Mac locks, and a Space
//! that forgets must not outlast its session. The engine only decides which Spaces these are and
//! restarts them; the app keeps the Mac awake and opens at login.
//!
//! How it works:
//! 1. When SealedOff has started and Touch ID has been given, the app starts the Spaces in
//!    `kept_waiting`.
//! 2. A watch looks for Spaces whose VM ended without being asked to, through a crash or a shutdown
//!    from inside (`kept_ended`).
//! 3. `tend_one` stops such a Space properly and starts it again with the key it ran with, so that
//!    no Touch ID is needed. After [`RESTARTS`] restarts within [`WINDOW`] the Space stays stopped,
//!    and the user is told.
//!
//! Where it fits:
//! - `crates/host/src/alwayson.rs` starts the waiting Spaces, and
//!   `crates/desktop-macos/src/ending.rs` watches for those that ended.
//! - `sound.rs` uses [`Restarts`] for its own helper process.

use crate::{EngineError, SpaceManager, Unlock};
use sealedoff_hypervisor::VmState;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::{Duration, Instant};

/// How many times a Space that keeps running is started again within [`WINDOW`].
pub const RESTARTS: usize = 3;
/// The time within which [`RESTARTS`] are counted.
pub const WINDOW: Duration = Duration::from_secs(10 * 60);

/// The Audit log's line for a VM that ended by itself.
pub const FEED_ENDED: &str = "feed.open.endedByItself";
/// The line for a Space that was started again.
pub const FEED_RESTARTED: &str = "feed.open.restartedByItself";
/// The line for a Space that ended too often and stays stopped.
pub const FEED_LEFT_STOPPED: &str = "feed.open.leftStopped";
/// The line for *Keep running* turned on.
pub const FEED_ON: &str = "feed.keep.on";
/// The line for *Keep running* turned off, by the user or because the Space may no longer have it.
pub const FEED_OFF: &str = "feed.keep.off";

/// Why a Space can't keep running. The app has the words for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NotAllowed {
    /// It asks before it opens (Touch ID every time, or its own password), so it closes when the
    /// Mac locks.
    Asks,
    /// It forgets everything when it closes, so nothing of it may outlast a session.
    Forgets,
    /// It is a throwaway.
    Throwaway,
}

/// When something that ended by itself was started again, oldest first.
#[derive(Debug, Default)]
pub(crate) struct Restarts(VecDeque<Instant>);

impl Restarts {
    /// Returns whether it may be started once more at `now`: at most `most` times `within` that
    /// time. If so, this start is counted.
    pub(crate) fn once_more(&mut self, now: Instant, most: usize, within: Duration) -> bool {
        self.0.retain(|t| now.duration_since(*t) <= within);
        let may = self.0.len() < most;
        if may {
            self.0.push_back(now);
        }
        may
    }
}

/// What the engine remembers of restarts. This is in memory only, so the count begins again when
/// SealedOff starts.
#[derive(Debug, Default)]
pub struct Tending {
    /// When each Space was restarted.
    restarts: BTreeMap<String, Restarts>,
    /// The Spaces that ended too often and stay stopped until the user starts them.
    left_stopped: BTreeSet<String>,
}

/// What one round of [`SpaceManager::tend_kept`] did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Tended {
    /// The Spaces that ended by themselves and were started again.
    pub restarted: Vec<String>,
    /// The Spaces that ended too often and stay stopped.
    pub left_stopped: Vec<String>,
}

impl Tended {
    /// Returns whether nothing had to be done.
    pub fn is_empty(&self) -> bool {
        self.restarted.is_empty() && self.left_stopped.is_empty()
    }
}

impl SpaceManager {
    /// Returns why Space `id` may not keep running, or `None` if it may.
    pub fn may_keep_running(&self, id: &str) -> Result<Option<NotAllowed>, EngineError> {
        let r = self.record(id)?;
        Ok(if r.throwaway {
            Some(NotAllowed::Throwaway)
        } else if r.disposable {
            Some(NotAllowed::Forgets)
        } else if !self.opens(id)?.may_keep_running() {
            Some(NotAllowed::Asks)
        } else {
            None
        })
    }

    /// Turns *Keep running* on or off for Space `id`. Fails for a Space that may not have it
    /// ([`Self::may_keep_running`]).
    pub fn set_keep_running(&mut self, id: &str, on: bool) -> Result<(), EngineError> {
        let name = self.record(id)?.name.clone();
        if on {
            if let Some(why) = self.may_keep_running(id)? {
                return Err(EngineError::CannotKeepRunning(name, why));
            }
        }
        let r = self.spaces_mut().get_mut(id).expect("checked above");
        if r.keep_running == on {
            return Ok(());
        }
        let before = r.clone();
        r.keep_running = on;
        if !on {
            self.kept.restarts.remove(id);
            self.kept.left_stopped.remove(id);
        }
        self.save_change(id, before)?;
        self.note_of_space(if on { FEED_ON } else { FEED_OFF }, id);
        Ok(())
    }

    /// Turns the switch off in Space `id`'s record if the Space may no longer have it. Called after
    /// a change to how the Space opens, to whether it forgets, or to its settings, and before that
    /// change is saved. Returns whether the switch was turned off; the caller must then call
    /// [`Self::kept_no_more`] once the record is saved.
    pub(crate) fn keep_running_off(&mut self, id: &str) -> bool {
        let off = self.record(id).is_ok_and(|r| r.keep_running) && !self.keeps_running(id);
        if off {
            if let Some(r) = self.spaces_mut().get_mut(id) {
                r.keep_running = false;
            }
        }
        off
    }

    /// Clears the count of restarts of Space `id`, whose switch went off by itself, and notes it in
    /// the log.
    pub(crate) fn kept_no_more(&mut self, id: &str) {
        self.kept.restarts.remove(id);
        self.kept.left_stopped.remove(id);
        self.note_of_space(FEED_OFF, id);
    }

    /// Returns whether Space `id` keeps running: its switch is on, and it still may.
    pub fn keeps_running(&self, id: &str) -> bool {
        self.record(id).is_ok_and(|r| r.keep_running)
            && matches!(self.may_keep_running(id), Ok(None))
    }

    /// Returns every Space that keeps running, whether or not it is running now.
    pub fn kept_ids(&self) -> Vec<String> {
        let ids: Vec<String> = self.spaces.keys().cloned().collect();
        ids.into_iter()
            .filter(|id| self.keeps_running(id))
            .collect()
    }

    /// Returns the Spaces that keep running but are not running now, because SealedOff has just
    /// started or the user stopped them. Those that stay stopped after too many restarts are left
    /// out. The app offers to start the rest.
    pub fn kept_waiting(&self) -> Vec<String> {
        // Nothing may start before the user has agreed to the terms.
        if self.terms_standing().needed() {
            return Vec::new();
        }
        self.kept_ids()
            .into_iter()
            .filter(|id| {
                // A Space that the user paused stays paused.
                !self.is_running(id)
                    && self.paused(id).is_none()
                    && self.turning(id).is_none()
                    && !self.kept.left_stopped.contains(id)
            })
            .collect()
    }

    /// Returns whether Space `id` stays stopped because it ended by itself too often.
    pub fn left_stopped(&self, id: &str) -> bool {
        self.kept.left_stopped.contains(id)
    }

    /// Returns whether any Space that keeps running is running now. The app then keeps the Mac
    /// awake.
    pub fn any_kept_running(&self) -> bool {
        self.kept_ids().iter().any(|id| self.is_running(id))
    }

    /// Notes that Space `id` has started. If it had been left stopped, the user started it, and its
    /// count of restarts begins again. A Space that was restarted by itself goes on being counted.
    pub(crate) fn kept_started(&mut self, id: &str) {
        if self.kept.left_stopped.remove(id) {
            self.kept.restarts.remove(id);
        }
    }

    /// Returns the Spaces that keep running whose VM ended without being asked to. The engine still
    /// counts them as running, but their VM has stopped or failed.
    pub fn kept_ended(&self) -> Vec<String> {
        self.kept_ids()
            .into_iter()
            .filter(|id| {
                !self.running.get(id).is_some_and(|r| r.stop_asked)
                    && self.is_running(id)
                    && matches!(self.state(id), VmState::Stopped | VmState::Failed)
            })
            .collect()
    }

    /// Notes that Space `id` is about to be asked to power itself off, so that its end is not taken
    /// for a crash. The Space stops hearing the microphone at once.
    pub fn stopping(&mut self, id: &str) {
        self.listening_ends_for(id);
        if let Some(r) = self.running.get_mut(id) {
            r.stop_asked = true;
            if let Some(hold) = &r.hold {
                hold.stopping();
            }
        }
    }

    /// Returns whether Space `id` waits because the Mac's disk is full.
    pub fn waits_for_room(&self, id: &str) -> bool {
        let hold = self.running.get(id).and_then(|r| r.hold.as_ref());
        hold.is_some_and(|h| h.waits())
    }

    /// Deals with Space `id`, whose VM ended by itself ([`Self::kept_ended`]). The Space is stopped
    /// properly, which closes its disk and drops its key, and then started again with the key it
    /// ran with. If it was restarted [`RESTARTS`] times within [`WINDOW`] already, it stays
    /// stopped. Each step is noted in the Audit log. Returns whether it was started again; the
    /// caller must then show its windows again.
    pub fn tend_one(&mut self, id: &str, now: Instant) -> Result<bool, EngineError> {
        self.record(id)?;
        sealedoff_devlog::event!(Warn, "space", id, "its VM ended by itself");
        let key = self.running_key(id);
        if let Err(e) = self.close_one(id, None, crate::stop::Closing::Ended) {
            // The VM process is gone and can't answer the stop. The Space's disk, key and network
            // were released all the same.
            if self.is_running(id) {
                return Err(e);
            }
            self.note_of_space(FEED_ENDED, id);
        }
        // Start the Space again, unless that has happened too often.
        let times = self.kept.restarts.entry(id.to_string()).or_default();
        let restarted = match key {
            Some(key) if times.once_more(now, RESTARTS, WINDOW) => {
                match self.start_unlocked(id, Unlock::Held(key)) {
                    Ok(()) => true,
                    Err(e) => {
                        crate::error::say(format_args!(
                            "{id}: could not be started again: {}",
                            e.for_log()
                        ));
                        false
                    }
                }
            }
            _ => false,
        };
        // Note how it ended.
        if restarted {
            self.note_of_space(FEED_RESTARTED, id);
        } else {
            self.kept.left_stopped.insert(id.to_string());
            self.note_of_space(FEED_LEFT_STOPPED, id);
        }
        Ok(restarted)
    }

    /// Deals with every Space that ended by itself, once. For the developer's command line and
    /// tests; the app calls [`Self::tend_one`] through `crates/desktop-macos`, which shows a
    /// restarted Space again.
    pub fn tend_kept(&mut self, now: Instant) -> Tended {
        let mut done = Tended::default();
        for id in self.kept_ended() {
            match self.tend_one(&id, now) {
                Ok(true) => done.restarted.push(id),
                Ok(false) => done.left_stopped.push(id),
                Err(e) => crate::error::say(format_args!(
                    "{id}: ended by itself and could not be stopped: {}",
                    e.for_log()
                )),
            }
        }
        done
    }
}
