// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs a Space's start-up script as the Space opens, and has its apps wait for that.
//!
//! How it works:
//! 1. [`Desktop::startup_begin`] is called once the Space was told what it runs in the background,
//!    after which its kernel takes no more parts. If the Space's owner let its script run, a thread
//!    hands the folder over, on a connection of its own, and follows the script to its end.
//! 2. How it went is kept, and the user reads it on the Space's page. A script that failed does not
//!    keep the Space shut: its apps open all the same.
//! 3. [`Desktop::startup_wait`] returns when the script has ended.
//!
//! Where it fits:
//! - Called by `opening.rs` and `launching.rs`.
//! - The folder, the yes and what is kept are in `crates/engine/src/startup.rs`.

use crate::answers::{port, session};
use crate::view::SpaceView;
use crate::{Desktop, Error, GUEST_ANSWER};
use sealedoff_engine::session::Session;
use sealedoff_engine::startup::{state_word, what_word, Ran, StartupFile};
use sealedoff_protocol::{HostMsg, StartupState, StartupWhat, ABILITY_STARTUP};
use std::sync::atomic::Ordering::SeqCst;
use std::sync::Arc;
use std::time::Duration;

/// How long a script may take, in seconds. Then it is ended with all it started.
const WITHIN: u32 = 180;

impl Desktop {
    /// Starts the start-up script of the Space `v`, which has just started, if it has one that may run.
    /// Returns at once.
    pub(crate) fn startup_begin(self: &Arc<Self>, v: &Arc<SpaceView>) {
        let folder = self.engine.lock().unwrap().startup_folder(&v.id);
        let files = match folder {
            Ok(None) => return,
            Ok(Some(files)) => files,
            // The folder is not the one the yes was for. Nothing runs, and the page says so.
            Err(e) => return self.startup_failed(&v.id, &e.into()),
        };
        v.setting_up.store(true, SeqCst);
        let (d, v) = (self.clone(), v.clone());
        std::thread::spawn(move || {
            let timed = sealedoff_devlog::span("space", &v.id, || "start-up script".into());
            let done = d.startup_run(&v.id, &files);
            timed.end(done.as_ref().err());
            if let Err(e) = done {
                d.startup_failed(&v.id, &e);
            }
            v.setting_up.store(false, SeqCst);
        });
    }

    /// Hands `files` to Space `id`, runs the script, and keeps how it went.
    fn startup_run(&self, id: &str, files: &[StartupFile]) -> Result<(), Error> {
        let channel = self.dial(id, port::AGENT)?;
        let mut s = Session::open_within(Box::new(channel), session::STARTUP, Some(GUEST_ANSWER))?;
        if !s.can(ABILITY_STARTUP)? {
            return Err("its system is older than start-up scripts: update its template".into());
        }
        if s.startup_was_run()? {
            return Ok(());
        }
        // The Space was told its services on its main connection, and the agent reads each connection
        // by itself. The same word here comes before the script for certain, and is taken once.
        let services: HostMsg = self.engine.lock().unwrap().services_message(id);
        s.send(&services)?;
        s.startup_send(files)?;
        let said = s.startup_run(StartupWhat::Script, WITHIN, |_| {})?;
        let ran = Ran::of(StartupWhat::Script, &said);
        self.engine.lock().unwrap().startup_ran(id, ran)?;
        Ok(())
    }

    /// Keeps that the script of Space `id` did not run, with why.
    fn startup_failed(&self, id: &str, why: &Error) {
        eprintln!(
            "SealedOff: {id}: its start-up script: {}",
            crate::for_log(why)
        );
        let ran = Ran {
            at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
            what: what_word(StartupWhat::Script).into(),
            state: state_word(StartupState::NotStarted).into(),
            exit: -1,
            seconds: 0,
            output: format!("sealedoff: {why}\n"),
            cut: false,
        };
        let _ = self.engine.lock().unwrap().startup_ran(id, ran);
    }

    /// Waits until the start-up script of the Space `v` has ended, or the Space is ending. The engine's
    /// lock is free meanwhile.
    pub(crate) fn startup_wait(&self, v: &SpaceView) {
        while v.setting_up.load(SeqCst) && !v.ending.load(SeqCst) && self.space(&v.id).is_some() {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}
