// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Ends, locks, stops and restarts Spaces from the Mac's side.
//!
//! The order is always the same, so that nothing is lost and nothing keeps drawing from memory that
//! is gone: a Space gives back its USB device, its windows close, it writes what is left to its
//! disks, and only then does the engine stop its virtual machine and remove its key.
//!
//! Three words are close to one another. *Locking* a Space stops it and keeps its files, unless it
//! forgets: such a Space is only paused. *Ending* a Space that forgets erases it, while any other
//! is locked. *Stopping* is what the user's *Stop* does: it ends the Space.
//!
//! How it works:
//! 1. [`Desktop::let_go`] gives back the device and closes the windows, or hides them for a Space
//!    that is to be paused.
//! 2. [`Desktop::settle`] asks Spaces to shut down by themselves, and waits up to a limit until
//!    they have.
//! 3. The engine does the rest, in `crates/engine/src/stop.rs`.
//!
//! Where it fits:
//! - The app calls this when the user stops, locks or restarts a Space, and when the Mac locks or
//!   sleeps (`crates/host/src/engine/lock_guard.rs`).
//! - `events.rs` calls it when the last window of a Space that forgets closes.
//! - Opening a Space is in `opening.rs`; giving devices back is in `devices.rs`.

use crate::view::SpaceView;
use crate::{Desktop, Error};
use sealedoff_engine::throwaways::Ended;
use sealedoff_engine::{EngineError, SpaceManager};
use sealedoff_platform_macos::apps as windowhost;
use sealedoff_protocol::HostMsg;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a Space may take to end its apps and switch itself off. The agent itself waits up to 5
/// seconds for the apps.
const SHUT_DOWN: Duration = Duration::from_secs(8);

/// The same limit for a Space with containers or a database, which get up to 8 seconds beside the apps
/// (`END_WITHIN` in `crates/guest-agent/src/services.rs`).
const SHUT_DOWN_SERVICES: Duration = Duration::from_secs(10);

/// The same limit when the Mac locks or is about to sleep, which can't wait as long.
pub(crate) const SHUT_DOWN_WITH_MAC: Duration = Duration::from_secs(5);

impl Desktop {
    /// Notes that window `w` of Space `v` is gone from the Mac's screen. If it was the last window
    /// of a Space that forgets, the Space ends.
    pub(crate) fn window_gone(&self, v: &SpaceView, w: u32, how: Ended) {
        v.launches.closed(w);
        let last = {
            let mut shown = v.shown.lock().unwrap();
            shown.remove(&w) && shown.is_empty()
        };
        if last && v.frame().forgets {
            let _ = self.end(&v.id, how);
        }
    }

    /// Ends Space `id`. Its windows close and its virtual machine stops. A Space that forgets is
    /// erased, with its keys; any other is locked and keeps its files. `how` is the reason, for the
    /// record.
    pub fn end(&self, id: &str, how: Ended) -> Result<(), EngineError> {
        // An app that is opening in the Space stops waiting for its turn.
        self.told_to_stop(id);
        self.device_leaves_with(id);
        if let Some(v) = self.space(id) {
            // Another thread is ending this Space already.
            if v.ending.swap(true, Ordering::SeqCst) {
                return Ok(());
            }
            self.close_windows(&v);
            self.settle(&[v], SHUT_DOWN);
        }
        let done = self.engine.lock().unwrap().forget(id, how);
        self.turned(id);
        done
    }

    /// Stops Space `id`, for *Stop* and *Forget now*. A Space that forgets loses everything; any
    /// other is locked, with a snapshot of its files.
    pub fn stop(&self, id: &str) -> Result<(), EngineError> {
        self.end(id, Ended::Forgotten)
    }

    /// Stops every running Space, for *Stop all*, so Spaces that forget and all throwaways end. The
    /// next Space that opens "with SealedOff" asks for Touch ID again.
    ///
    /// Each Space is tried even if the one before failed, and the first failure is returned. What
    /// happens when the Mac locks is [`Self::close_asking`].
    pub fn stop_all(&self) -> Result<(), EngineError> {
        // Paused Spaces are stopped too, and any that is being paused or resumed.
        let ids = self.engine.lock().unwrap().not_stopped();
        self.stop_these(&ids)
    }

    /// Stops the Spaces `ids` as [`Self::stop_all`] does. They may be running, paused, or about to
    /// start.
    pub fn stop_these(&self, ids: &[String]) -> Result<(), EngineError> {
        for id in ids {
            self.told_to_stop(id);
        }
        // The Spaces that keep their files write them out all at the same time, not one after the
        // other.
        let keep: Vec<_> = self
            .all()
            .into_iter()
            .filter(|v| !self.forgets(&v.id))
            .collect();
        for v in &keep {
            self.let_go(&v.id);
        }
        self.settle(&keep, SHUT_DOWN);
        let mut first = None;
        for id in ids {
            if let Err(e) = self.stop(id) {
                eprintln!("SealedOff: {id} did not stop: {}", e.for_log());
                first.get_or_insert(e);
            }
        }
        self.engine.lock().unwrap().end_session();
        first.map_or(Ok(()), Err)
    }

    /// Closes the Spaces that ask before they open, because the Mac locked, is about to sleep or
    /// switched user (SE-4).
    ///
    /// They are paused to the disk or stopped, or, if they forget, paused in memory with hidden
    /// windows. Every other Space keeps running with its windows. With `end_session`, the next
    /// Space that opens "with SealedOff" asks for Touch ID again. Returns the ids of the Spaces it
    /// closed.
    pub fn close_asking(self: &Arc<Self>, end_session: bool) -> Result<Vec<String>, EngineError> {
        // Every device goes back to the Mac, also from a Space that stays open.
        self.devices_home(sealedoff_engine::devices::Left::MacLocked);
        self.off_the_mac();
        let asked = self.engine.lock().unwrap().asking_ids();
        // The Spaces that can be paused are paused. The others are closed below.
        let ids = self.pause_with_mac(&asked);
        let views: Vec<_> = ids.iter().filter_map(|id| self.space(id)).collect();
        for id in &ids {
            self.let_go(id);
        }
        self.settle(&views, SHUT_DOWN_WITH_MAC);
        self.engine
            .lock()
            .unwrap()
            .close_with_mac(&ids, end_session)?;
        Ok(asked)
    }

    /// Stops Space `id` before its data is copied. Takes no snapshot.
    pub fn shut_down(&self, id: &str) -> Result<(), EngineError> {
        self.lock_with(id, None)
    }

    /// Returns whether Space `id` forgets its files when it closes.
    pub(crate) fn forgets(&self, id: &str) -> bool {
        let engine = self.engine.lock().unwrap();
        engine.space(id).is_some_and(|r| r.disposable)
    }

    /// Lets `spaces` write everything to their disks before they are stopped.
    ///
    /// Each Space is asked to end its apps, write out what is left and switch itself off, all at
    /// the same time. Without this, stopping a Space would be like pulling its plug, and Linux
    /// would lose the last half minute of what was written. A Space that is still running after
    /// `limit` is stopped as it is. A Space that forgets has nothing to keep and is left out. One with
    /// services gets [`SHUT_DOWN_SERVICES`], unless the Mac itself is waiting.
    pub(crate) fn settle(&self, spaces: &[Arc<SpaceView>], limit: Duration) {
        let serves = |v: &Arc<SpaceView>| {
            let engine = self.engine.lock().unwrap();
            !engine.services(&v.id).is_empty()
        };
        let limit = match limit == SHUT_DOWN && spaces.iter().any(serves) {
            true => SHUT_DOWN_SERVICES,
            false => limit,
        };
        let running = |id: &str| {
            self.engine.lock().unwrap().state(id) == sealedoff_hypervisor::VmState::Running
        };
        let until = Instant::now() + limit;
        let mut asked: Vec<&Arc<SpaceView>> = spaces
            .iter()
            .filter(|v| !v.writer.stalled() && !self.forgets(&v.id) && running(&v.id))
            .collect();
        for v in &asked {
            self.engine.lock().unwrap().stopping(&v.id);
        }
        // The session of a Space may be in use by a request that still waits for its answer. So its
        // lock is tried again and again, until the request to shut down has been sent.
        let mut unsaid = asked.clone();
        while Instant::now() < until {
            unsaid.retain(|v| match v.session.try_lock() {
                Ok(mut s) => {
                    let _ = s.send(&HostMsg::Shutdown);
                    false
                }
                Err(_) => true,
            });
            asked.retain(|v| {
                let runs = running(&v.id);
                if !runs {
                    self.engine.lock().unwrap().ended_by_itself(&v.id, true);
                }
                runs
            });
            if asked.is_empty() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        for v in asked {
            self.engine.lock().unwrap().ended_by_itself(&v.id, false);
            sealedoff_devlog::event!(Warn, "space", &v.id, "did not power off in time: stopped");
        }
    }

    /// Restarts Space `id`. Its windows close, and the engine starts it again from a fresh root
    /// disk with the key it already had, so there is no second Touch ID. Its apps open again when
    /// the user opens them.
    pub fn restart(self: &Arc<Self>, id: &str) -> Result<Arc<SpaceView>, Error> {
        self.restart_by(id, |eng| eng.restart(id))
    }

    /// Restarts Space `id` as [`Self::restart`] does, with `restart` in place of the engine's own.
    pub fn restart_by(
        self: &Arc<Self>,
        id: &str,
        restart: impl FnOnce(&mut SpaceManager) -> Result<(), EngineError>,
    ) -> Result<Arc<SpaceView>, Error> {
        let v = self.space(id);
        self.close_view(id);
        if let Some(v) = v {
            self.settle(&[v], SHUT_DOWN);
        }
        self.open_by(id, restart)
    }

    /// Closes Space `id`'s windows and frees its display slot, before it starts again.
    pub(crate) fn close_view(&self, id: &str) {
        if let Some(v) = self.space(id) {
            self.close_windows(&v);
        }
    }

    /// Closes `v`'s windows and frees its display slot. Once this returns, nothing on the Mac draws
    /// from its display memory. The caller must not hold a lock that the main thread may wait for.
    fn close_windows(&self, v: &SpaceView) {
        v.launches.stop();
        for w in v.windows() {
            windowhost::close(w);
        }
        self.slots.lock().unwrap()[v.slot as usize] = None;
        windowhost::remove_memory(v.slot);
    }

    /// Looks after the Spaces that are set to keep running and whose virtual machine ended by
    /// itself.
    ///
    /// The engine starts such a Space again with its key, or leaves it stopped once it has ended
    /// too often. The windows of a Space that started again are connected anew. Returns which
    /// Spaces were restarted and which were left stopped. The app calls this regularly.
    pub fn tend_kept(
        self: &Arc<Self>,
        now: std::time::Instant,
    ) -> sealedoff_engine::keeprunning::Tended {
        let mut done = sealedoff_engine::keeprunning::Tended::default();
        let ended = self.engine.lock().unwrap().kept_ended();
        for id in ended {
            self.close_view(&id);
            let (tended, mac) = {
                let mut eng = self.engine.lock().unwrap();
                let mac = eng.space(&id).is_some_and(|r| r.is_mac());
                (eng.tend_one(&id, now), mac)
            };
            match tended {
                Ok(true) => {
                    let shown = if mac {
                        self.open_mac(&id, |_| Ok(()))
                    } else {
                        self.open_by(&id, |_| Ok(())).map(|_| ())
                    };
                    if let Err(e) = shown {
                        sealedoff_devlog::event!(
                            Error,
                            "space",
                            &id,
                            "started again but not shown: {e}"
                        );
                    }
                    done.restarted.push(id);
                }
                Ok(false) => done.left_stopped.push(id),
                Err(e) => {
                    eprintln!(
                        "SealedOff: {id}: ended by itself and could not be stopped: {}",
                        e.for_log()
                    )
                }
            }
        }
        done
    }

    /// Locks Space `id`: closes its windows, stops it and takes a snapshot of its files. The engine
    /// also forgets what was copied in it.
    pub fn lock(&self, id: &str) -> Result<(), EngineError> {
        self.lock_with(id, Some(sealedoff_engine::snapshots::Reason::Lock))
    }

    /// Locks Space `id` as [`Self::lock`] does. `snapshot` is the reason that is recorded with the
    /// snapshot; `None` takes none.
    pub fn lock_with(
        &self,
        id: &str,
        snapshot: Option<sealedoff_engine::snapshots::Reason>,
    ) -> Result<(), EngineError> {
        let v = self.space(id);
        self.let_go(id);
        if let Some(v) = v {
            self.settle(&[v], SHUT_DOWN);
        }
        self.engine.lock().unwrap().lock_with(id, snapshot)
    }

    /// Takes from Space `id` what it uses on the Mac, before it locks. Its device goes back, and
    /// its windows close. A Space that forgets keeps its windows, hidden, until it resumes.
    pub(crate) fn let_go(&self, id: &str) {
        self.device_leaves_with(id);
        let forgets = self.forgets(id);
        let Some(v) = self.space(id) else {
            return;
        };
        if forgets {
            v.launches.stop();
            windowhost::set_hidden(v.slot, true);
            return;
        }
        self.close_windows(&v);
    }

    /// Locks every Space, when SealedOff quits. Each is tried even if the one before failed. The
    /// engine then locks whatever is still running, and the first failure is returned.
    pub fn lock_all(&self) -> Result<(), EngineError> {
        self.off_the_mac();
        let mut first = None;
        let all = self.all();
        for v in &all {
            self.let_go(&v.id);
        }
        self.settle(&all, SHUT_DOWN);
        for v in all {
            if let Err(e) = self.lock(&v.id) {
                eprintln!("SealedOff: {} did not lock: {}", v.id, e.for_log());
                first.get_or_insert(e);
            }
        }
        let rest = self.engine.lock().unwrap().lock_all();
        match first {
            Some(e) => Err(e),
            None => rest,
        }
    }
}
