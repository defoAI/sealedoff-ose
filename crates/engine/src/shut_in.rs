// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs the process that carries a Space's network, and starts it again when it ends.
//!
//! How it works:
//! - Each Space without appliances has one [`ShutIn`]. Its link hands the Space's frames to the
//!   process, and takes what comes back.
//! - If the process ends, the link carries nothing until another one runs. The first new one is
//!   started at once, later ones after a growing pause. After [`FEW`] that did not last, the screen
//!   says that the firewall didn't start; it is still tried again now and then.
//! - There is no other way out: without the program a Space has no internet.
//!
//! Where it fits:
//! - Owned by a link in `net.rs`. The process and what decides for it are in `crates/net-keeper`.

use crate::firewall::Rules;
use sealedoff_net_keeper::{Apart, Host, Keeper, Names, Reaches};
use sealedoff_netbroker::frames::FramedLink;
use sealedoff_netbroker::{Counters, Serve};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How many in a row may end early before the screen says that it doesn't start.
const FEW: u32 = 3;
/// A process that lasted this long counts as one that works.
const LASTED: Duration = Duration::from_secs(60);
/// The longest pause before another try.
const LONGEST: Duration = Duration::from_secs(30);

/// Whether what enforces a Space's rules is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum State {
    Runs = 0,
    /// It ended and is being started again. The Space is offline meanwhile.
    Starting = 1,
    /// It didn't start, several times. The Space is offline.
    Failed = 2,
}

impl State {
    /// Returns the word for it in views.
    pub fn key(self) -> &'static str {
        match self {
            State::Runs => "runs",
            State::Starting => "starting",
            State::Failed => "failed",
        }
    }

    /// Reads a state from the number it is stored as.
    pub(crate) fn of(n: &AtomicU8) -> State {
        match n.load(Ordering::SeqCst) {
            0 => State::Runs,
            1 => State::Starting,
            _ => State::Failed,
        }
    }
}

/// What a process is started with.
pub struct Parts {
    pub host: Option<Arc<dyn Host>>,
    pub names: Names,
    pub reaches: Reaches,
    pub rules: Rules,
}

/// One Space's network process, and what is needed to start another.
pub struct ShutIn {
    parts: Parts,
    git: Option<Serve>,
    counters: Arc<Counters>,
    state: Arc<AtomicU8>,
    runs: Option<(Apart, FramedLink<UnixStream>)>,
    began: Instant,
    /// How many ended early in a row.
    early: u32,
    /// When to try again.
    next: Instant,
}

impl ShutIn {
    /// Prepares a process. [`Self::connect`] tells where it counts and says how it is, and starts it.
    pub fn new(parts: Parts) -> ShutIn {
        ShutIn {
            parts,
            git: None,
            counters: Default::default(),
            state: Default::default(),
            runs: None,
            began: Instant::now(),
            early: 0,
            next: Instant::now(),
        }
    }

    /// Starts the process. It counts in `counters`, and `state` says how it is.
    pub(crate) fn connect(&mut self, counters: Arc<Counters>, state: Arc<AtomicU8>) {
        self.counters = counters;
        self.state = state;
        self.start();
    }

    /// Starts a process, or plans the next try.
    fn start(&mut self) {
        let p = &self.parts;
        self.began = Instant::now();
        let start = |host: &Arc<dyn Host>| -> std::io::Result<_> {
            let near = sealedoff_netbroker::is_near_this_mac;
            let keeper = Keeper::new(p.rules.clone(), p.names.clone(), p.reaches.clone(), near);
            let (apart, frames) = Apart::start(
                host.as_ref(),
                keeper,
                p.rules.clone(),
                self.git.clone(),
                self.counters.clone(),
            )?;
            Ok((apart, FramedLink::new(frames)?))
        };
        let missing = || Err(std::io::ErrorKind::NotFound.into());
        match p.host.as_ref().map_or_else(missing, start) {
            Ok(r) => {
                self.runs = Some(r);
                self.say(State::Runs);
            }
            Err(e) => {
                sealedoff_devlog::event!(Warn, "net", "", "a network process did not start: {e}");
                self.ended();
            }
        }
    }

    fn say(&self, s: State) {
        self.state.store(s as u8, Ordering::SeqCst);
    }

    /// The process is gone. Its connections were cut with it.
    fn ended(&mut self) {
        self.runs = None;
        self.counters.flows.lock().unwrap().clear();
        self.counters.open.store(0, Ordering::Relaxed);
        self.early = match self.began.elapsed() > LASTED {
            true => 1,
            false => self.early.saturating_add(1),
        };
        self.say(match self.early > FEW {
            true => State::Failed,
            false => State::Starting,
        });
        let pause = Duration::from_millis(250) * 2u32.pow(self.early.min(10) - 1);
        self.next = match self.early {
            1 => Instant::now(),
            _ => Instant::now() + pause.min(LONGEST),
        };
    }

    /// Starts another one, if it is time for it.
    pub(crate) fn look_after(&mut self) {
        if self.runs.is_none() && Instant::now() >= self.next {
            self.start();
        }
    }

    /// Tries again at once (*Try again*).
    pub(crate) fn try_again(&mut self) {
        if self.runs.is_none() {
            self.early = 0;
            self.start();
        }
    }

    pub(crate) fn set_rules(&mut self, rules: Rules) {
        self.parts.rules = rules.clone();
        if let Some((a, _)) = &self.runs {
            a.set_rules(rules);
        }
    }

    pub(crate) fn set_git(&mut self, git: Option<Serve>) {
        self.git = git.clone();
        if let Some((a, _)) = &self.runs {
            a.set_git(git);
        }
    }

    pub(crate) fn close(&self, id: u64) {
        if let Some((a, _)) = &self.runs {
            a.close(id);
        }
    }

    /// Hands the process a frame of the Space. Returns the answer that the link must give itself: an
    /// address, while no process runs.
    pub(crate) fn send(&mut self, frame: &[u8]) -> Option<Vec<u8>> {
        match &mut self.runs {
            Some((_, link)) => {
                if link.send(frame).is_err() {
                    self.ended();
                }
                None
            }
            None => sealedoff_netbroker::dhcp_answer(frame),
        }
    }

    /// Returns the frames that the process has for the Space.
    pub(crate) fn receive(&mut self) -> Vec<Vec<u8>> {
        let Some((_, link)) = &mut self.runs else {
            return Vec::new();
        };
        match (link.recv(), link.flush()) {
            (Ok(Some(frames)), Ok(_)) => frames,
            _ => {
                self.ended();
                Vec::new()
            }
        }
    }

    /// Returns the socket to wait for, and whether there is something to write to it.
    pub(crate) fn waits(&self) -> Option<(i32, bool)> {
        let (_, link) = self.runs.as_ref()?;
        Some((link.fd(), link.wants_write()))
    }
}
