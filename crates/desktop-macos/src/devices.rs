// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Hands a USB device that is plugged into the Mac to a Space, and gives it back.
//!
//! A device belongs to one side at a time. The engine decides whether a Space may have it and
//! records who has it. This file does everything that may have to wait: for the Mac to let go of a
//! drive, for the user to choose the device in the Mac's own menu, for the Space's agent. Each
//! hand-over runs on a thread of its own, and no thread waits while it holds the engine's lock.
//!
//! How it works ([`Desktop::hand_over`]):
//! 1. The engine is asked whether the Space may have the device, and reserves it.
//! 2. A drive that is open on the Mac is closed there, never by force.
//! 3. The Mac is asked for the device until it gives it, or until the user chooses *Not now*.
//! 4. The Space's virtual machine takes the device, and the agent says what it found.
//!
//! A device goes back in the opposite order: the agent finishes with it, and then the engine takes
//! it from the virtual machine.
//!
//! Where it fits:
//! - The menu bar panel calls [`Desktop::use_device`] and [`Desktop::give_back`], and shows the
//!   [`Step`] or the [`Trouble`].
//! - `ending.rs` gives a Space's device back before the Space stops, and every device when the Mac
//!   locks.
//! - The rules are in `crates/engine/src/devices.rs`; the Mac's side is in
//!   `crates/platform-macos/src/devices.rs`.

use crate::Desktop;
use sealedoff_engine::devices::{Cannot, Left};
use sealedoff_hypervisor::Claim;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long to try for the use of the Space's session when a device goes back. Another request may
/// be waiting there for an answer.
const FINISH_TURN: std::time::Duration = std::time::Duration::from_secs(3);

/// How far handing over a device has got, for the panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    /// The Mac is closing the drive, as its own Eject would.
    ClosingOnMac,
    /// SealedOff waits for the user to choose the device in the Mac's menu (DV-8).
    MacsMenu,
    /// The Space is taking the device.
    Entering,
    /// The Space is finishing with the device before it goes back.
    Leaving,
}

/// What went wrong with a device. The panel has its own words for each. `Cannot` is the engine's
/// reason for not allowing it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    Cannot(Cannot),
    /// The Mac did not let go of the drive, because something on the Mac is using it.
    MacStillUsing,
    /// The Space did not find the device in time. The device is back with the Mac.
    NotFound {
        space: String,
    },
    /// The Space did not finish with the drive before the drive went back.
    DidNotFinish {
        space: String,
    },
    /// The Mac refused. The text is its own.
    Mac(String),
}

/// How long the Mac has to let go of a drive.
const MAC_LETS_GO: Duration = Duration::from_secs(30);
/// How long to wait before the Mac is asked again whether it gives the device.
const ASK_AGAIN: Duration = Duration::from_millis(250);
/// How long the panel shows what went wrong.
const TROUBLE_STAYS: Duration = Duration::from_secs(12);

/// The hand-overs in progress, and what went wrong lately.
#[derive(Default)]
pub(crate) struct Handing {
    /// For each Space, the device on its way in or out (as its place on the Mac's USB) and how far
    /// it has got.
    doing: Mutex<HashMap<String, (u64, Step)>>,
    /// For each device, what went wrong last, and until when the panel shows it.
    said: Mutex<HashMap<u64, (Trouble, Instant)>>,
    /// The Spaces for which the user chose *Not now* while SealedOff waited for the Mac.
    not_now: Mutex<Vec<String>>,
}

impl Handing {
    /// Records that the device at `at` has got to `step` on its way into or out of Space `id`.
    fn step(&self, id: &str, at: u64, step: Step) {
        let was = self.doing.lock().unwrap().insert(id.into(), (at, step));
        // Each step is logged once. The log never says what is on a device.
        if was != Some((at, step)) {
            sealedoff_devlog::event!(Info, "device", id, "{at:#010x}: {step:?}");
        }
    }
    /// Ends the hand-over of Space `id`.
    fn done(&self, id: &str) {
        self.doing.lock().unwrap().remove(id);
        self.answered(id);
    }
    /// Forgets a *Not now* that was chosen for Space `id`.
    fn answered(&self, id: &str) {
        self.not_now.lock().unwrap().retain(|s| s != id);
    }
    /// Records what went wrong with the device at `at`, for the panel and the log.
    fn say(&self, at: u64, trouble: Trouble) {
        sealedoff_devlog::event!(Warn, "device", "-", "{at:#010x}: {trouble:?}");
        self.said
            .lock()
            .unwrap()
            .insert(at, (trouble, Instant::now() + TROUBLE_STAYS));
    }
}

impl Desktop {
    /// Returns, for each Space, the device on its way in or out and how far it has got.
    pub fn device_steps(&self) -> HashMap<String, (u64, Step)> {
        self.devices.doing.lock().unwrap().clone()
    }

    /// Returns what went wrong with the device at `at`, if that was within the last few seconds.
    pub fn device_trouble(&self, at: u64) -> Option<Trouble> {
        let mut said = self.devices.said.lock().unwrap();
        said.retain(|_, (_, until)| *until > Instant::now());
        said.get(&at).map(|(t, _)| t.clone())
    }

    /// Returns the maker, model and serial number that the device at `at` reports. The caller
    /// compares them, so that the device handed over is the one the user was asked about.
    pub fn device_who(&self, at: u64) -> Option<(u16, u16, String)> {
        let host = self.engine.lock().unwrap().device_host();
        host.plugged()
            .into_iter()
            .find(|p| p.at == at)
            .map(|p| (p.identity.vendor, p.identity.product, p.serial))
    }

    /// Hands the device at `at` to Space `id`, because the user chose it or an *Always use* rule
    /// names it.
    ///
    /// Returns at once; the panel shows how far it has got. Does nothing if another device is on
    /// its way into or out of the Space. `always` makes a rule of it, and `advanced` allows the
    /// kinds of device that need Advanced.
    pub fn use_device(self: &Arc<Self>, at: u64, id: &str, always: bool, advanced: bool) {
        if self.devices.doing.lock().unwrap().contains_key(id) {
            return;
        }
        self.devices.said.lock().unwrap().remove(&at);
        // A *Not now* that came too late for the hand-over before is no answer to this one.
        self.devices.answered(id);
        let (me, id) = (self.clone(), id.to_string());
        std::thread::spawn(move || {
            if let Err(trouble) = me.hand_over(at, &id, always, advanced) {
                // No rule tries this device again until it is plugged in anew.
                me.engine.lock().unwrap().device_rest(at);
                me.devices.say(at, trouble);
            }
            me.devices.done(&id);
        });
    }

    /// Does the whole hand-over, on its own thread. Returns `Ok` as well when the user chose *Not
    /// now* or the device or the Space went away meanwhile, since nothing went wrong then.
    fn hand_over(&self, at: u64, id: &str, always: bool, advanced: bool) -> Result<(), Trouble> {
        // 1. Ask the engine whether the Space may have the device. If it may, the engine reserves
        //    it.
        let (plugged, kind) = self
            .engine
            .lock()
            .unwrap()
            .device_begin(at, id, advanced)
            .map_err(Trouble::Cannot)?;
        let host = self.engine.lock().unwrap().device_host();
        // Undoes the reservation when the hand-over ends early, for whatever reason, and stops
        // rules from trying again. The Mac is told in every case: if the Space stopped meanwhile,
        // the engine has taken the reservation back already, but the Mac may have been asked for
        // the device after that.
        let not_now = |me: &Self| {
            let mut m = me.engine.lock().unwrap();
            m.device_back(id, Left::NotNow);
            m.device_rest(at);
            drop(m);
            host.release(&plugged);
        };
        // 2. Close a drive that is open on the Mac, never by force (DV-5). The Mac is asked even if
        //    the drive was not open when the user clicked, since it may have been opened since.
        if kind.is_drive() {
            self.devices.step(id, at, Step::ClosingOnMac);
            match host.close_here(&plugged, MAC_LETS_GO) {
                Ok(true) => {}
                Ok(false) => {
                    not_now(self);
                    return Err(Trouble::MacStillUsing);
                }
                Err(e) => {
                    not_now(self);
                    return Err(Trouble::Mac(e.to_string()));
                }
            }
        }
        // 3. Ask the Mac for the device until it gives it. A device it was asked for before comes
        //    at once; for another the user has to choose it in the Mac's menu. There is no time
        //    limit: the panel says what SealedOff is waiting for, and *Not now* ends it.
        let token = loop {
            match host.claim(&plugged) {
                Ok(Claim::Token(t)) => break t,
                Ok(Claim::Waiting) => self.devices.step(id, at, Step::MacsMenu),
                Err(e) => {
                    not_now(self);
                    return Err(Trouble::Mac(e.to_string()));
                }
            }
            std::thread::sleep(ASK_AGAIN);
            let stopped = self.devices.not_now.lock().unwrap().iter().any(|s| s == id);
            // Stop waiting when the user chose *Not now*, the Space stopped, or the device was
            // unplugged.
            let still = self
                .engine
                .lock()
                .unwrap()
                .device_of(id)
                .is_some_and(|(p, _, _)| p.at == at);
            let there = host.plugged().iter().any(|p| p.at == at);
            if stopped || !still || !there {
                not_now(self);
                return Ok(());
            }
        };
        // 4. The Space's virtual machine takes the device, and the agent says whether it found it.
        self.devices.step(id, at, Step::Entering);
        let took = self.engine.lock().unwrap().device_take(id, &token);
        if took.is_err() {
            not_now(self);
            return Err(Trouble::NotFound { space: id.into() });
        }
        let said = self
            .space(id)
            .and_then(|v| v.session.lock().unwrap().device(kind.is_drive()).ok());
        let (found, readable) = said.unwrap_or((false, false));
        if !self
            .engine
            .lock()
            .unwrap()
            .device_ready(id, found, readable)
        {
            return Err(Trouble::NotFound { space: id.into() });
        }
        if always {
            // The engine refuses a rule for a Space that asks for its device every time. The device
            // is in the Space all the same.
            let _ = self.engine.lock().unwrap().device_always(id, true);
        }
        sealedoff_devlog::event!(
            Info,
            "device",
            id,
            "{at:#010x} is in it ({kind:?}; readable: {readable})"
        );
        Ok(())
    }

    /// Ends the wait for the Mac to give a device to Space `id`, because the user chose *Not now*.
    pub fn device_not_now(&self, id: &str) {
        self.devices.not_now.lock().unwrap().push(id.into());
    }

    /// Asks Space `id` to finish with its device, which for a drive means that everything is
    /// written and the drive is closed.
    ///
    /// Returns whether the Space did. Also returns true when it has no device, or when its virtual
    /// machine never took the one reserved for it.
    fn finish_with(&self, id: &str) -> bool {
        let Some((plugged, kind, taken)) = self.engine.lock().unwrap().device_of(id) else {
            return true;
        };
        if !taken {
            return true;
        }
        self.devices.step(id, plugged.at, Step::Leaving);
        let clean = self
            .space(id)
            .and_then(|v| {
                // Another request may be waiting in this session for an answer that never comes.
                // The device must not wait for it too, so the lock is only tried for a while.
                let until = std::time::Instant::now() + FINISH_TURN;
                loop {
                    if let Ok(mut s) = v.session.try_lock() {
                        return s.device_leaving().ok();
                    }
                    if std::time::Instant::now() >= until {
                        return None;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            })
            .unwrap_or(false);
        if !clean && kind.is_drive() {
            self.devices
                .say(plugged.at, Trouble::DidNotFinish { space: id.into() });
        }
        clean
    }

    /// Gives Space `id`'s device back to the Mac, because the user asked for it. Returns at once.
    pub fn give_back(self: &Arc<Self>, id: &str) {
        let (me, id) = (self.clone(), id.to_string());
        std::thread::spawn(move || {
            me.finish_with(&id);
            me.engine.lock().unwrap().device_back(&id, Left::GivenBack);
            me.devices.done(&id);
        });
    }

    /// Lets Space `id` finish with its device before the Space stops or is paused (DV-5). The
    /// engine takes the device back when the Space goes.
    pub(crate) fn device_leaves_with(&self, id: &str) {
        self.finish_with(id);
        self.devices.done(id);
    }

    /// Gives every device back to the Mac, because the Mac locked, is about to sleep or switched
    /// user, or because SealedOff quits (DV-7). Each Space is asked to finish with its device
    /// first. `why` is the reason that is recorded.
    pub fn devices_home(&self, why: Left) {
        // The Spaces are listed first, so that the engine's lock is free while they finish.
        let ids: Vec<String> = {
            let m = self.engine.lock().unwrap();
            m.running_ids()
                .into_iter()
                .filter(|id| m.device_of(id).is_some())
                .collect()
        };
        // All Spaces finish at the same time, so one that never answers does not hold up the
        // others.
        std::thread::scope(|s| {
            for id in &ids {
                s.spawn(move || {
                    self.finish_with(id);
                    self.devices.done(id);
                });
            }
        });
        self.engine.lock().unwrap().devices_back(why);
    }

    /// Starts the thread that looks at the devices once a second. A device that was unplugged
    /// leaves its Space. A device that an *Always use* rule names goes to its Space when both are
    /// present (DV-9).
    pub(crate) fn watch_devices(self: &Arc<Self>) {
        let me = self.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(1));
            let watches = {
                let m = me.engine.lock().unwrap();
                // Without a rule and without a device in a Space there is nothing to look at, so
                // the Mac is not asked.
                if m.device_rules().is_empty() && !m.any_device() {
                    continue;
                }
                m.device_watches()
            };
            // The process of each virtual machine is asked without the engine's lock.
            let lost: Vec<String> = watches
                .into_iter()
                .filter(|(_, watch)| watch.as_ref().is_some_and(|w| !w()))
                .map(|(id, _)| id)
                .collect();
            let (gone, wanted) = {
                let mut m = me.engine.lock().unwrap();
                (m.devices_check(&lost), m.devices_wanted())
            };
            for id in gone {
                me.devices.done(&id);
            }
            // A rule stands for the user's yes, also for a kind of device that needs Advanced.
            for (at, id) in wanted {
                me.use_device(at, &id, false, true);
            }
        });
    }
}
