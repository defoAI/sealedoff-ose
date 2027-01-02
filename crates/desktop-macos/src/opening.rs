// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Opens a Space on the Mac: starts it, connects to it, and makes a place for its windows.
//!
//! Opening takes seconds, and the engine's lock is needed when the Mac locks. So the lock is never
//! held here while this waits for a guest, and every such wait has a limit.
//!
//! How it works:
//! 1. The Space's disk images are checked, if they are new or changed ([`Desktop::check_images`]).
//! 2. The engine unlocks the Space's key and starts its virtual machine. `start`, which the caller
//!    gives, says how the key is unlocked.
//! 3. The host connects to the agent and waits for its first message, then connects to the
//!    compositor and opens the watch connection.
//! 4. The Space gets a free display slot and a `SpaceView`, and its display memory is given to the
//!    window host.
//! 5. The threads that read from the Space start.
//!
//! A Space that was paused only resumes, and its windows are shown again. A Mac Space has no agent,
//! so only its virtual machine starts and its one window is shown.
//!
//! Where it fits:
//! - Called by the app when the user opens a Space, and by `launching.rs`, `elsewhere.rs` and
//!   `sends/going.rs`, which need an open one.
//! - `ending.rs` does the reverse. `events.rs` and `elsewhere.rs` have the threads that are started
//!   here.

use crate::answers::{port, session};
use crate::frame::Frame;
use crate::view::SpaceView;
use crate::{Desktop, Error};
use sealedoff_engine::session::Session;
use sealedoff_engine::{EngineError, SpaceManager};
use sealedoff_platform_macos::apps as windowhost;
use sealedoff_protocol::HostMsg;
use sealedoff_window_core::Windows;
use std::os::unix::net::UnixStream;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long the host waits for an answer from a Space's agent. A guest that stays silent ends only
/// this wait, and holds up nobody else.
pub(crate) const GUEST_ANSWER: Duration = Duration::from_secs(60);

impl Desktop {
    /// Opens Space `id`, if it isn't open yet, and returns it. Its windows appear when its apps
    /// open.
    pub fn open(self: &Arc<Self>, id: &str) -> Result<Arc<SpaceView>, Error> {
        self.open_by(id, |eng| eng.start(id))
    }

    /// Opens Space `id` as [`Self::open`] does. `start` unlocks its key: with Touch ID, or with the
    /// master password or the recovery key when Touch ID can't (SE-2, SE-5).
    pub fn open_by(
        self: &Arc<Self>,
        id: &str,
        start: impl FnOnce(&mut SpaceManager) -> Result<(), EngineError>,
    ) -> Result<Arc<SpaceView>, Error> {
        self.open_staged(id, start, &|| {})
    }

    /// Checks the disk images that are new or changed, such as after an update of the app, by
    /// computing their hashes.
    ///
    /// The engine's lock is free meanwhile, so clicks in open Spaces don't wait. The app calls this
    /// for every image when it starts (`space` is `None`), and a Space that opens calls it for its
    /// own. An image that doesn't match is left as it is here: starting the Space refuses it.
    pub fn check_images(&self, space: Option<&str>) {
        let mut tried = std::collections::HashSet::new();
        loop {
            {
                let _one = self.checking.lock().unwrap();
                // The list is asked for again each time, since another thread may have checked an
                // image meanwhile.
                let next = self
                    .engine
                    .lock()
                    .unwrap()
                    .images_to_check(space)
                    .into_iter()
                    .find(|c| !tried.contains(c.path()));
                let Some(c) = next else { return };
                tried.insert(c.path().to_path_buf());
                if let Some(done) = c.run() {
                    if let Err(e) = self.engine.lock().unwrap().image_checked(done) {
                        sealedoff_devlog::event!(Warn, "image", "-", "its check was not kept: {e}");
                    }
                }
            }
            // Checking in the background pauses after each image, so that a Space the user is
            // opening gets its turn.
            if space.is_none() {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }

    /// Opens Space `id` as [`Self::open_by`] does. `started` is called once the key is unlocked and
    /// the virtual machine is starting, so that the screen can say "Starting".
    pub fn open_staged(
        self: &Arc<Self>,
        id: &str,
        start: impl FnOnce(&mut SpaceManager) -> Result<(), EngineError>,
        started: &dyn Fn(),
    ) -> Result<Arc<SpaceView>, Error> {
        let (view, links) = self.open_one(id, start, started)?;
        self.startup_wait(&view);
        // This waits for the agent's answer, so it comes after `open_one` has let the next Space
        // open.
        if links {
            let _ = view.session.lock().unwrap().link_rule(true);
        }
        Ok(view)
    }

    /// Connects to vsock port `port` of Space `id`'s virtual machine. The engine's lock is free
    /// while this waits for the guest.
    pub(crate) fn dial(&self, id: &str, port: u32) -> Result<UnixStream, Error> {
        let c = self.engine.lock().unwrap().connector(id);
        let c = c.ok_or("the Space is not running")?;
        Ok(UnixStream::from(c.connect_fd(port)?))
    }

    /// Does the part of [`Self::open_staged`] during which no other Space may open. Also returns
    /// whether the Space's links open in a throwaway.
    fn open_one(
        self: &Arc<Self>,
        id: &str,
        start: impl FnOnce(&mut SpaceManager) -> Result<(), EngineError>,
        started: &dyn Fn(),
    ) -> Result<(Arc<SpaceView>, bool), Error> {
        let mut timed = sealedoff_devlog::span("space", id, || "open".into());
        let stops = self.stops_of(id);
        let _one_at_a_time = self.opening.lock().unwrap();
        timed.step("its turn");
        if self.space(id).is_none() {
            self.check_images(Some(id));
        }
        timed.step("images checked");
        if let Some(v) = self.space(id) {
            // The Space is open already. If it was paused because the Mac locked, it resumes and
            // its windows are shown again.
            let paused = self.engine.lock().unwrap().is_paused(id);
            if paused {
                start(&mut self.engine.lock().unwrap())?;
                windowhost::set_hidden(v.slot, false);
            }
            timed.end(None::<&Error>);
            return Ok((v, false));
        }
        // Unlock the key and start the virtual machine, unless the Space was stopped before its turn
        // came.
        let up = {
            let mut eng = self.engine.lock().unwrap();
            match self.stops_of(id) == stops {
                true => start(&mut eng),
                false => Err(EngineError::StoppedMeanwhile(id.into())),
            }
        };
        if let Err(e) = up {
            timed.end(Some(&e));
            return Err(e.into());
        }
        timed.step("started");
        started();
        if let Err(e) = self.bring_back(id) {
            timed.end(Some(&e));
            return Err(e.into());
        }
        let shown = self.show_started(id, &mut timed);
        timed.end(shown.as_ref().err());
        if shown.is_err() {
            // A Space that could not be connected is stopped, not left running without windows.
            let _ = self.engine.lock().unwrap().lock(id);
        }
        shown
    }

    /// Connects to Space `id`, which has just started, and makes a place for its windows. Returns
    /// the Space, and whether its links open in a throwaway.
    pub(crate) fn show_started(
        self: &Arc<Self>,
        id: &str,
        timed: &mut sealedoff_devlog::Span,
    ) -> Result<(Arc<SpaceView>, bool), Error> {
        // Connect to the agent, and wait for its first message.
        let control = self.dial(id, port::AGENT)?;
        timed.step("guest reached");
        // One read may take a few seconds. The first message as a whole must come within
        // GUEST_ANSWER, whatever else the guest sends.
        control.set_read_timeout(Some(Duration::from_secs(5)))?;
        control.set_write_timeout(Some(GUEST_ANSWER))?;
        let session =
            Session::open_within(Box::new(control), session::DESKTOP, Some(GUEST_ANSWER))?
                .of_space(id);
        timed.step("agent said hello");
        // Connect to the compositor, and open the watch connection for what the Space asks for.
        let events = self.dial(id, port::COMPOSITOR)?;
        timed.step("compositor reached");
        let watch = self.dial(id, port::AGENT).ok();
        // Take what is needed from the engine, and put the Space's view together. This is quick, so
        // the lock may be held.
        let (view, watch, links, read_only, language, services) = {
            let eng = self.engine.lock().unwrap();
            let record = eng.space(id).cloned().ok_or("no such Space")?;
            events.set_read_timeout(Some(Duration::from_millis(200)))?;
            let display = eng.display(id).ok_or("no display memory")?;
            let memory = display.len();
            // Two read-only handles to the display memory: one for the Mac's windows and their
            // processes, one for small pictures of windows. Neither can write to it.
            let read_only = display.read_only()?;
            let look_only = display.read_only().ok();
            let slot = {
                let slots = self.slots.lock().unwrap();
                slots
                    .iter()
                    .position(Option::is_none)
                    .ok_or("too many open Spaces")? as u8
            };
            let view = Arc::new(SpaceView {
                id: id.to_string(),
                frame: Mutex::new(
                    Frame::of(&record)
                        .with_net(&eng.network_status(id))
                        .with_capture(eng.captured(id)),
                ),
                launched: Mutex::default(),
                launches: Default::default(),
                faces: Mutex::default(),
                slot,
                writer: crate::outbox::Outbox::new(events.try_clone()?)?,
                windows: Arc::new(Mutex::new(Windows::new(memory as u64))),
                memory: memory as u64,
                look_only,
                session: Mutex::new(session),
                shown: Mutex::default(),
                ever_shown: AtomicBool::new(false),
                ending: AtomicBool::new(false),
                setting_up: AtomicBool::new(false),
                focus_grant: Mutex::default(),
                said_no_at: Mutex::default(),
                copy_key_at: Mutex::default(),
                click_at: Mutex::default(),
                ctrl: AtomicBool::new(false),
                chips: Mutex::default(),
                takes_text: AtomicBool::new(false),
                layout_read: Mutex::default(),
            });
            // A throwaway can't ask for anything outside itself.
            let watch = watch.filter(|_| !record.throwaway);
            let language = eng.language_message(id);
            (
                view,
                watch,
                record.links_to_throwaway,
                (read_only, memory),
                language,
                eng.services_message(id),
            )
        };
        // The Space is told its language before its first app starts.
        if let Some(m) = language {
            view.session.lock().unwrap().send(&m)?;
        }
        // And what it runs in the background. A Space whose template is older than this app does not know
        // the message, and has no such service either.
        {
            let mut session = view.session.lock().unwrap();
            if session.can(sealedoff_protocol::ABILITY_SERVICES)? {
                session.send(&services)?;
            }
        }
        // Then its start-up script, if its owner let it run. That may take minutes, and other Spaces can
        // open meanwhile; what opens an app in this one waits for it.
        self.startup_begin(&view);
        // The engine's lock is free again here, since this waits for the main thread, which may
        // itself be waiting for that lock in a paste.
        let (read_only, memory) = read_only;
        windowhost::add_memory(view.slot, read_only, memory)?;
        self.slots.lock().unwrap()[view.slot as usize] = Some(view.clone());
        // Tell the compositor about the Mac's screen and keyboard, and start the threads that read
        // from the Space.
        view.send(&HostMsg::Scale {
            scale: windowhost::scale(),
        });
        self.types_as(&view, &windowhost::layout());
        let kept = self.as_kept(&view);
        self.read(view.clone(), events);
        self.windows_back(&view, kept);
        if let Some(w) = watch {
            self.watch(view.clone(), w);
        }
        Ok((view, links))
    }

    /// Opens Mac Space `id`: starts it with `start` if it isn't running, and brings its one window
    /// to the front. Such a Space has no agent and no session here.
    pub fn open_mac(
        &self,
        id: &str,
        start: impl FnOnce(&mut SpaceManager) -> Result<(), EngineError>,
    ) -> Result<(), Error> {
        let _one_at_a_time = self.opening.lock().unwrap();
        let mut eng = self.engine.lock().unwrap();
        if !eng.is_running(id) {
            start(&mut eng)?;
        }
        let r = eng.space(id).cloned().ok_or("no such Space")?;
        let look = Frame::of(&r)
            .with_net(&eng.network_status(id))
            .with_capture(eng.captured(id))
            .mac_look(&self.strings, true);
        eng.show_mac(id, &look)?;
        Ok(())
    }
}
