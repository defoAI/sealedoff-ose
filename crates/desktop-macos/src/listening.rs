// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Shows on the Mac which Space hears the microphone, and passes on what the user decides.
//!
//! The user should always see when a Space listens, and be able to stop it at once, even while the
//! engine is busy. The engine decides who may listen. One thread here follows it and updates
//! everything that shows it.
//!
//! How it works:
//! 1. [`Desktop::watch_listening`] starts the thread. It looks at the engine when it is woken, and
//!    often while a Space asks or listens.
//! 2. When something changed, it updates the buttons on the windows, tells the panel's thread, and
//!    keeps the display on during a call.
//! 3. The other functions carry out what the user chose, and wake the thread.
//!
//! Where it fits:
//! - `to_mac.rs` shows the question and the menu bar icon; `sound.rs` puts the buttons on the
//!   windows.
//! - The panel's section about the microphone comes from the app
//!   (`crates/host/src/microphone.rs`).
//! - The rules are in `crates/engine/src/microphone.rs`; the process that opens the microphone is
//!   in `crates/listen-macos`.

use crate::to_mac::Ev;
use crate::{windowhost, Desktop};
use sealedoff_engine::microphone::{Chosen, ListeningNow, Microphone, Muted, Question, Unheard};
use sealedoff_engine::sound::SoundNow;
use sealedoff_engine::EngineError;
use sealedoff_hypervisor::ListenHost;
use sealedoff_platform_macos::KeepAwake;
use std::collections::BTreeSet;
#[cfg(feature = "self-test")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How often the thread looks at the engine while a Space asks or listens.
const FOLLOW: Duration = Duration::from_millis(50);
/// How often the thread looks at other times, in case nothing woke it.
const LOOK_EVERY: Duration = Duration::from_secs(5);

/// Which Space asks for the microphone and which one listens, as the thread last saw it. It can be
/// read without waiting for the engine.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Shown {
    pub asks: Option<Question>,
    pub listens: Option<String>,
}

/// What this file keeps for the session.
pub(crate) struct Hearing {
    /// Wakes the thread.
    tell: Sender<()>,
    /// The receiving end of `tell`, until the thread takes it.
    rx: Mutex<Option<Receiver<()>>>,
    /// What the thread saw last.
    pub(crate) shown: Mutex<Shown>,
    /// Opens and closes the microphone's helper process. It is kept here as well as in the engine,
    /// so that the microphone can be closed while the engine is busy, such as with Touch ID.
    host: OnceLock<Arc<dyn ListenHost>>,
    /// Whether the display is being kept on now.
    #[cfg(feature = "self-test")]
    awake: AtomicBool,
}

impl Default for Hearing {
    fn default() -> Self {
        let (tell, rx) = channel();
        Hearing {
            tell,
            rx: Mutex::new(Some(rx)),
            shown: Mutex::default(),
            host: OnceLock::new(),
            #[cfg(feature = "self-test")]
            awake: AtomicBool::new(false),
        }
    }
}

/// Returns the buttons about the microphone for the windows of Space `id`: that it listens, or why
/// it can't. `now` is who listens, `unheard` why this Space was refused, and `say` gives the text
/// for a key in words/en.js.
pub(crate) fn mic_chips(
    id: &str,
    now: Option<&ListeningNow>,
    unheard: Option<Unheard>,
    say: impl Fn(&str) -> String,
) -> Vec<windowhost::Chip> {
    let one = |key: &str, symbol: &str, text: &str, does: &str| {
        vec![windowhost::Chip {
            key: key.into(),
            symbol: symbol.into(),
            text: say(text),
            say: say(does),
        }]
    };
    match (now.filter(|n| n.space == id), unheard) {
        (Some(n), _) if n.muted.is_some() => {
            one("mic-show", "mic.slash.fill", "mic.chip.muted", "mic.show")
        }
        (Some(n), _) if n.paused => one("mic-stop", "mic.fill", "mic.chip.paused", "mic.stop.say"),
        (Some(_), _) => one("mic-stop", "mic.fill", "mic.chip.on", "mic.stop.say"),
        (_, Some(Unheard::Refused)) => one("mic-ask", "mic.slash", "mic.chip.unheard", "mic.let"),
        (_, Some(Unheard::Blocked)) => one(
            "mic-blocked",
            "mic.slash",
            "mic.chip.blocked",
            "mic.change.say",
        ),
        _ => Vec::new(),
    }
}

impl Desktop {
    /// Sets what opens the Mac's microphone for a Space. Without it, no Space can listen.
    pub fn set_listen_host(&self, host: Arc<dyn ListenHost>) {
        self.engine.lock().unwrap().set_listen_host(host.clone());
        let _ = self.hearing.host.set(host);
    }

    /// Wakes the thread, since something about the microphone may have changed.
    pub(crate) fn hearing_changed(&self) {
        let _ = self.hearing.tell.send(());
    }

    /// Starts the thread that follows who hears the microphone. Only the first call does anything.
    pub(crate) fn watch_listening(self: &Arc<Self>) {
        let Some(rx) = self.hearing.rx.lock().unwrap().take() else {
            return;
        };
        let d = self.clone();
        std::thread::spawn(move || {
            let mut wait = LOOK_EVERY;
            let mut awake = None;
            // The Spaces whose windows had a button about the microphone at the last look.
            let mut said: BTreeSet<String> = BTreeSet::new();
            loop {
                // Wait until something changed or it is time to look. Several wake-ups count as
                // one.
                match rx.recv_timeout(wait) {
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return,
                    _ => while rx.try_recv().is_ok() {},
                }
                // Ask the engine who asks, who listens, and which windows have to say something
                // about it.
                let (shown, now, touched, under_way) = {
                    let mut m = d.engine.lock().unwrap();
                    m.tend_listening(Instant::now());
                    let now = m.listening_now();
                    let touched: BTreeSet<String> = m
                        .running_ids()
                        .into_iter()
                        .filter(|id| {
                            now.as_ref().is_some_and(|n| n.space == *id)
                                || m.unheard(id).is_some()
                                || m.sound_now(id).is_some_and(|s| s.quieted && s.playing)
                        })
                        .collect();
                    let shown = Shown {
                        asks: m.microphone_question(),
                        listens: now.as_ref().map(|n| n.space.clone()),
                    };
                    (shown, now, touched, m.listening_under_way())
                };
                wait = if under_way { FOLLOW } else { LOOK_EVERY };
                // Keep the display on while a Space listens, or the Mac could lock itself in the
                // middle of a call.
                let hears = now.as_ref().is_some_and(|n| n.muted.is_none());
                if hears != awake.is_some() {
                    awake = hears
                        .then(|| KeepAwake::hold_display("SealedOff: a Space listens"))
                        .flatten();
                    #[cfg(feature = "self-test")]
                    d.hearing.awake.store(awake.is_some(), Ordering::SeqCst);
                }
                // Update the buttons of the Spaces that have something to say now, or had at the
                // last look.
                for id in touched.union(&said) {
                    d.chips_shown(id);
                }
                said = touched;
                // Tell the panel and the icon if who asks or who listens has changed.
                let was = std::mem::replace(&mut *d.hearing.shown.lock().unwrap(), shown.clone());
                if was != shown {
                    d.to_mac.tell(Ev::Hearing);
                }
            }
        });
    }

    /// Lets the Space of question `number` listen, because the user said yes. `microphone` is the
    /// one that was shown beside the question.
    pub fn microphone_yes(&self, number: u64, microphone: Option<String>) {
        let now = Instant::now();
        let mut m = self.engine.lock().unwrap();
        m.microphone_yes(number, microphone, now);
        drop(m);
        self.hearing_changed();
    }

    /// Puts off question `number`, because the user chose *Not now*. The app in the Space goes on
    /// waiting.
    pub fn microphone_not_now(&self, number: u64) {
        let mut m = self.engine.lock().unwrap();
        m.microphone_not_now(number, Instant::now());
        drop(m);
        self.hearing_changed();
    }

    /// Asks the user again about Space `id`, which was refused before, and opens the panel for it.
    pub fn microphone_ask(&self, id: &str) {
        let asks = self.engine.lock().unwrap().microphone_ask(id);
        self.hearing_changed();
        if asks {
            self.to_mac.tell(Ev::Panel);
        }
    }

    /// Closes the microphone at once, without waiting for the engine.
    pub(crate) fn hush(&self) {
        if let Some(h) = self.hearing.host.get() {
            h.end_all();
        }
    }

    /// Stops the Space that listens, and tells it so.
    pub fn stop_listening(&self) {
        self.hush();
        self.engine.lock().unwrap().stop_listening();
        self.hearing_changed();
    }

    /// Mutes the Space that listens, or, with `mute` false, lets it hear `microphone` again.
    pub fn mute_me(&self, mute: bool, microphone: Option<String>) {
        if mute {
            self.hush();
        }
        let mut m = self.engine.lock().unwrap();
        match mute {
            true => m.mute_me(),
            false => m.unmute_me(microphone, Instant::now()),
        }
        drop(m);
        self.hearing_changed();
    }

    /// Sets what happens when Space `id` wants the microphone: the user is asked, or it is blocked.
    pub fn set_microphone(&self, id: &str, to: Microphone) -> Result<(), EngineError> {
        let done = self.engine.lock().unwrap().set_microphone(id, to);
        self.hearing_changed();
        done
    }

    /// Lets other Spaces play on through the speakers while one listens. Returns false and changes
    /// nothing while a Space that hides who the user is runs, since a sound heard from one Space in
    /// another would tie the two together.
    pub fn keep_playing(&self) -> bool {
        let kept = self.engine.lock().unwrap().keep_playing();
        self.hearing_changed();
        kept
    }

    /// Sets which microphone Spaces hear.
    pub fn choose_microphone(
        &self,
        chosen: Option<Chosen>,
        microphone: Option<String>,
    ) -> Result<(), EngineError> {
        let mut m = self.engine.lock().unwrap();
        let done = m.choose_microphone(chosen, microphone, Instant::now());
        drop(m);
        self.hearing_changed();
        done
    }

    /// Carries out a press on button `key` of Space `id`: one from [`mic_chips`] or from
    /// [`Self::quieted_chip`].
    pub(crate) fn mic_chip_pressed(&self, id: &str, key: &str) {
        match key {
            "mic-stop" => self.stop_listening(),
            "mic-ask" => self.microphone_ask(id),
            "mic-blocked" => self.to_mac.press(&format!("settings:{id}")),
            "sound-keep" if self.keep_playing() => {}
            _ => self.to_mac.tell(Ev::Panel),
        }
    }

    /// Returns the button for a Space that would be playing but is kept quiet while another one
    /// listens. `name` is the quiet Space's name.
    pub(crate) fn quieted_chip(&self, name: &str, s: &SoundNow) -> Option<windowhost::Chip> {
        let who = self.hearing.shown.lock().unwrap().listens.clone();
        let who = who.filter(|_| s.quieted && s.playing && s.on)?;
        let who = self.name_of(&sealedoff_policy::Endpoint::Space(who));
        Some(windowhost::Chip {
            key: "sound-keep".into(),
            symbol: "speaker.slash.fill".into(),
            text: self.strings.t("mic.quiet", &[("name", &who)]),
            say: self
                .strings
                .t("mic.quiet.say", &[("name", name), ("who", &who)]),
        })
    }

    /// Returns what the buttons on Space `id`'s windows say, without the speaker and the keyboard
    /// layout, for the tests that click through the app.
    #[cfg(feature = "self-test")]
    pub fn mic_seen(&self, id: &str) -> Vec<String> {
        let Some(v) = self.space(id) else {
            return Vec::new();
        };
        let chips = v.chips.lock().unwrap();
        let mic = chips
            .iter()
            .filter(|c| c.key != crate::sound::SPEAKER && c.key != crate::typing::LAYOUT);
        mic.map(|c| c.text.clone()).collect()
    }

    /// Returns whether the display is being kept on for a call, for the same tests.
    #[cfg(feature = "self-test")]
    pub fn kept_on(&self) -> bool {
        self.hearing.awake.load(Ordering::SeqCst)
    }
}

/// Returns whether the Space was muted because its microphone disappeared.
pub fn went(n: &ListeningNow) -> bool {
    n.muted == Some(Muted::Gone)
}
