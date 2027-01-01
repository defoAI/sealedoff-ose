// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Pauses a Space with its windows, and brings both back.
//!
//! The engine saves the Space's memory and restores it. This file closes the windows before,
//! remembers which app each one belongs to, and shows them again after. It also holds what the
//! Mac's lock and *Stop now* need.
//!
//! How it works:
//! 1. `put_aside` has the Space write its files out, notes its windows ([`Kept`]) and closes them.
//!    Then it runs the engine's pause.
//! 2. `bring_back` runs the engine's resume. `as_kept` tells the new session about the old windows
//!    before they are shown.
//! 3. The slow steps of both run without the engine's lock, so every click goes on working, and so
//!    does every stop.
//!
//! Where it fits:
//! - Called by `crates/host/src/pause.rs`, and by `opening.rs` when a paused Space is started.
//! - `crates/engine/src/pause.rs` is the part that saves, seals and restores.
//! - `ending.rs` stops Spaces, and calls [`Desktop::pause_with_mac`] when the Mac locks.

use crate::ending::SHUT_DOWN_WITH_MAC;
use crate::view::SpaceView;
use crate::{Desktop, Error};
use sealedoff_engine::pause::{Resumed, Turn};
use sealedoff_engine::EngineError;
use serde::{Deserialize, Serialize};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long pausing may take when the Mac locks or is about to sleep. macOS waits 30 seconds at
/// most, and a Space that is not paused by then still has to be stopped.
const PAUSE_WITH_MAC: Duration = Duration::from_secs(15);
/// How long a pause that was told to stop may take to clean up.
const PAUSE_ENDS: Duration = Duration::from_secs(3);
/// How long to wait for a Space's windows once the Space is back.
const WINDOWS_BACK: Duration = Duration::from_secs(5);

/// What is remembered of a Space's windows. It is sealed together with the pause.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Kept {
    /// The app that each window belongs to.
    owners: Vec<(u32, String)>,
    /// The apps that were opened, oldest first.
    launched: Vec<String>,
    /// How many windows were open.
    windows: usize,
}

impl Kept {
    /// Returns this for the Space `v` as it is now.
    fn of(v: &SpaceView) -> Kept {
        let open: Vec<u32> = v.windows.lock().unwrap().iter().map(|w| w.id).collect();
        Kept {
            owners: open
                .iter()
                .filter_map(|w| Some((*w, v.launches.owner(*w)?)))
                .collect(),
            launched: v.launched.lock().unwrap().clone(),
            windows: open.len(),
        }
    }

    /// Reads it back from a pause. Anything it can't read counts as nothing.
    fn read(kept: serde_json::Value) -> Kept {
        serde_json::from_value(kept).unwrap_or_default()
    }

    /// Returns the apps that had a window, in the order in which they were opened.
    pub(crate) fn apps(&self) -> Vec<String> {
        let has = |a: &str| self.owners.iter().any(|(_, o)| o == a);
        let mut apps: Vec<String> = self.launched.iter().filter(|a| has(a)).cloned().collect();
        for (_, a) in &self.owners {
            if !apps.contains(a) {
                apps.push(a.clone());
            }
        }
        apps
    }
}

impl Desktop {
    /// Pauses Space `id` to the disk. If that fails, the Space runs on with its windows as they
    /// were, and the reason is returned.
    pub fn pause(self: &Arc<Self>, id: &str) -> Result<(), EngineError> {
        let done = self.put_aside(id);
        if done.is_err() && self.engine.lock().unwrap().is_running(id) && self.space(id).is_none() {
            if let Err(e) = self.shown_again(id) {
                eprintln!(
                    "SealedOff: {id}: its windows did not come back: {}",
                    crate::for_log(&e)
                );
            }
        }
        done
    }

    /// Does the work of [`Self::pause`], but does not bring the windows back when it fails.
    fn put_aside(self: &Arc<Self>, id: &str) -> Result<(), EngineError> {
        // Whether it can be paused is checked before anything changes on the screen.
        self.engine.lock().unwrap().pause_check(id)?;
        let mut timed = sealedoff_devlog::span("space", id, || "put aside".into());
        self.device_leaves_with(id);
        timed.step("its device back");
        let kept = match self.space(id) {
            Some(v) => {
                v.launches.stop();
                self.write_out(&v);
                timed.step("its files written out");
                let kept = Kept::of(&v);
                self.close_view(id);
                // If the pause fails, the windows are shown again with this.
                self.kept.lock().unwrap().insert(id.into(), kept.clone());
                kept
            }
            None => Kept::default(),
        };
        let kept = serde_json::to_value(kept).unwrap_or_default();
        let job = self.engine.lock().unwrap().pause_begin(id, kept);
        let done = job.map(|j| j.run());
        let done = done.and_then(|d| self.engine.lock().unwrap().pause_end(d));
        if done.is_ok() {
            self.kept.lock().unwrap().remove(id);
        }
        timed.end(done.as_ref().err());
        done
    }

    /// Has the Space write its files to its disk before its memory is saved. If the pause can't be
    /// resumed later, only what was never saved is lost. A Space that does not answer is paused all
    /// the same.
    fn write_out(&self, v: &SpaceView) {
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until && !v.writer.stalled() {
            if let Ok(mut s) = v.session.try_lock() {
                if let Err(e) = s.write_out() {
                    eprintln!("SealedOff: {}: its files were not written out: {e}", v.id);
                }
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Shows the windows of a Space that runs on because its pause failed.
    fn shown_again(self: &Arc<Self>, id: &str) -> Result<(), Error> {
        let _one_at_a_time = self.opening.lock().unwrap();
        let mut timed = sealedoff_devlog::span("space", id, || "windows again".into());
        let shown = self.show_started(id, &mut timed).map(|_| ());
        timed.end(shown.as_ref().err());
        shown
    }

    /// Finishes the start of Space `id` if that start began a resume. Nothing is done for any
    /// other. It is called while no other Space opens, and does the slow part without the engine's
    /// lock.
    pub(crate) fn bring_back(&self, id: &str) -> Result<(), EngineError> {
        let (job, fresh) = {
            let mut eng = self.engine.lock().unwrap();
            (eng.take_resume(id), eng.take_fresh(id))
        };
        self.kept.lock().unwrap().remove(id);
        self.fresh.lock().unwrap().remove(id);
        let mut fresh = fresh.map(Kept::read);
        if let Some(job) = job {
            let done = job.run();
            let mut eng = self.engine.lock().unwrap();
            match eng.resume_end(done)? {
                Resumed::AsItWas(kept) => {
                    self.kept
                        .lock()
                        .unwrap()
                        .insert(id.into(), Kept::read(kept));
                }
                Resumed::Fresh(kept) => {
                    eng.take_fresh(id);
                    fresh = Some(Kept::read(kept));
                }
            }
        }
        if let Some(kept) = fresh {
            self.fresh.lock().unwrap().insert(id.into(), kept.apps());
        }
        Ok(())
    }

    /// Tells the session of `v` what was remembered of its windows, before they are read. Returns
    /// how many there were, or 0 for a Space that was not paused.
    pub(crate) fn as_kept(&self, v: &SpaceView) -> usize {
        let Some(kept) = self.kept.lock().unwrap().remove(&v.id) else {
            return 0;
        };
        // The Space's clock stood still during the pause.
        if let Err(e) = v.session.lock().unwrap().set_clock() {
            eprintln!("SealedOff: {}: its clock was not set: {e}", v.id);
        }
        for app in kept.apps() {
            let face = self.face_of(&v.id, &app);
            v.faces.lock().unwrap().insert(app, face);
        }
        for (w, app) in &kept.owners {
            v.launches.belongs(*w, app);
        }
        *v.launched.lock().unwrap() = kept.launched;
        v.grant_focus();
        kept.windows
    }

    /// Waits until `v` shows as many windows as it had, for [`WINDOWS_BACK`] at most.
    pub(crate) fn windows_back(&self, v: &SpaceView, windows: usize) {
        let until = Instant::now() + WINDOWS_BACK;
        while windows > 0
            && Instant::now() < until
            && !v.ending.load(Ordering::SeqCst)
            && v.shown.lock().unwrap().len() < windows
        {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Returns the apps that were open in Space `id`, if it could not come back and started fresh.
    /// Returns `None` once the Space has stopped, or after [`Self::fresh_read`].
    pub fn fresh(&self, id: &str) -> Option<Vec<String>> {
        self.fresh.lock().unwrap().get(id).cloned()
    }

    /// Notes that the user has read that Space `id` started fresh.
    pub fn fresh_read(&self, id: &str) {
        self.fresh.lock().unwrap().remove(id);
    }

    /// Returns whether any Space runs, or is being paused or resumed.
    pub fn any_live(&self) -> bool {
        let m = self.engine.lock().unwrap();
        !m.running_ids().is_empty() || !m.turning_ids().is_empty()
    }

    /// Returns how often Space `id` has been told to stop. An opening compares this before and
    /// after it waited for its turn.
    pub(crate) fn stops_of(&self, id: &str) -> u64 {
        self.stops.lock().unwrap().get(id).copied().unwrap_or(0)
    }

    /// Notes that Space `id` is told to stop, whatever it is doing.
    pub(crate) fn told_to_stop(&self, id: &str) {
        *self.stops.lock().unwrap().entry(id.into()).or_default() += 1;
        self.fresh_read(id);
    }

    /// Waits until a pause or a resume that a stop has ended is cleaned up. Only then is the Space
    /// stopped.
    pub(crate) fn turned(&self, id: &str) {
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until && self.turning(id).is_some() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Ends the VM of Space `id` at once, so that the stop that is under way can finish. It is
    /// called only for a Space that is being stopped already.
    pub fn stop_now(&self, id: &str) {
        let vm = self.engine.lock().unwrap().ender(id);
        if let Some(vm) = vm {
            vm.end();
        }
    }

    /// Pauses those of `ids` that are paused when the Mac locks or is about to sleep, all at the
    /// same time. One that takes too long or fails is stopped instead. Returns the others, which
    /// the caller has to close.
    pub(crate) fn pause_with_mac(self: &Arc<Self>, ids: &[String]) -> Vec<String> {
        let until = Instant::now() + PAUSE_WITH_MAC;
        let (pausing, rest): (Vec<String>, Vec<String>) = {
            let eng = self.engine.lock().unwrap();
            ids.iter()
                .cloned()
                .partition(|id| eng.pauses_with_mac(id) && eng.pause_check(id).is_ok())
        };
        let doing: Vec<_> = pausing
            .into_iter()
            .map(|id| {
                let d = self.clone();
                let i = id.clone();
                (id, std::thread::spawn(move || d.put_aside(&i)))
            })
            .collect();
        for (id, t) in doing {
            while !t.is_finished() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(50));
            }
            let mut stop = !t.is_finished();
            if stop {
                eprintln!("SealedOff: {id}: no time to pause it: stopped");
                let gone = self.engine.lock().unwrap().lock(&id);
                if let Err(e) = gone {
                    eprintln!("SealedOff: {id} did not stop: {}", e.for_log());
                }
            }
            // The pause fails once its VM is gone. The Mac's lock or sleep is not held up any
            // longer than this: a pause that still hangs finds its Space stopped, and ends there.
            let last = Instant::now() + PAUSE_ENDS;
            while !t.is_finished() && Instant::now() < last {
                std::thread::sleep(Duration::from_millis(20));
            }
            if t.is_finished() {
                match t.join() {
                    Ok(Ok(())) => {}
                    Ok(Err(e)) => {
                        eprintln!(
                            "SealedOff: {id}: not paused at the Mac's lock: {}",
                            e.for_log()
                        );
                        stop = true;
                    }
                    Err(_) => stop = true,
                }
            }
            // A Space that ran on after its pause failed is stopped, so that nothing of it stays
            // open while the Mac is locked.
            if stop && self.engine.lock().unwrap().is_running(&id) {
                let views: Vec<_> = self.space(&id).into_iter().collect();
                self.close_view(&id);
                self.settle(&views, SHUT_DOWN_WITH_MAC);
                if let Err(e) = self.engine.lock().unwrap().lock(&id) {
                    eprintln!("SealedOff: {id} did not stop: {}", e.for_log());
                }
            }
        }
        rest
    }

    /// Returns whether Space `id` is being paused or resumed, and which.
    pub fn turning(&self, id: &str) -> Option<Turn> {
        self.engine.lock().unwrap().turning(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The apps are listed in the order in which they were opened, and only those that had a
    /// window.
    #[test]
    fn the_apps_that_were_open_in_the_order_they_were_opened() {
        let kept = Kept {
            owners: vec![
                (4, "mail".into()),
                (2, "web".into()),
                (5, "mail".into()),
                (6, "x".into()),
            ],
            launched: vec!["web".into(), "closed".into(), "mail".into()],
            windows: 4,
        };
        assert_eq!(kept.apps(), ["web", "mail", "x"]);
        let back = Kept::read(serde_json::to_value(&kept).unwrap());
        assert_eq!(back, kept);
        // What another version wrote, or nothing at all, is read as nothing.
        assert_eq!(Kept::read(serde_json::json!({"a": 1})), Kept::default());
        assert_eq!(Kept::read(serde_json::Value::Null), Kept::default());
    }
}
