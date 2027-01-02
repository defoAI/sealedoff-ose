// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Shows every running Space on the Mac: its windows, sound, clipboard, files and devices.
//!
//! This crate is the *host session*. The engine decides what may happen, the crate `platform-macos`
//! draws and listens on the Mac, and [`Desktop`] stands between the two. There is one `Desktop` in
//! a program. For each running Space it keeps a [`SpaceView`], which holds the connections to the
//! Space's agent and compositor and the memory its windows are drawn from.
//!
//! How it works:
//! 1. Opening a Space starts it in the engine, connects to its agent and its compositor, and gives
//!    it a *display slot*. A window's number on the Mac carries that slot in its top 8 bits, so
//!    input goes to exactly that Space.
//! 2. The Space's compositor reports its windows, and the Mac draws them. Keys, clicks and new
//!    sizes go back to the Space that has the window.
//! 3. When something is copied in a Space, the host takes the text at once if the Space may let
//!    text out, so that nothing in the Space can replace it later. When the user presses ⌘V, the
//!    engine decides whether the text may go to that Space, and the user is asked if it says so
//!    (PO-1).
//! 4. A link, a file or a send leaves a Space only after the engine or the user has allowed it.
//! 5. When a Space stops, its windows close first, then it writes its files out, and then the
//!    engine stops its virtual machine. A Space that forgets is only paused when the Mac locks; it
//!    ends when its last window closes.
//!
//! # Locks
//!
//! The engine is behind one mutex, which is held only for moments. No thread may hold it while it
//! waits for a guest, the main thread or the user, since locking the Mac needs it. For the same
//! reason the window host and the panel are never called with it held. Every lock here is taken
//! with `.lock().unwrap()`: a release build ends the whole program on a panic (`Cargo.toml`), so no
//! thread ever finds a poisoned lock, and in a test a poisoned lock should fail the test.
//!
//! # Wiping
//!
//! Copied text is wiped from this program's own buffers once it has been used. AppKit, the
//! clipboard and the Space keep copies that this program can't reach: wiping shortens how long a
//! text stays in memory, and is no promise that it is gone.
//!
//! Where it fits:
//! - Used by the app (the Mac app) and by the developer's CLI (`sealedoff-dev desktop`).
//! - `opening.rs`, `ending.rs`: a Space's session begins and ends.
//! - `view.rs`, `frame.rs`: what is kept of one running Space; how its windows look.
//! - `events.rs`, `typing.rs`: input to the Spaces and window events from them; keyboard layouts
//!   and composed text.
//! - `launching.rs`, `launches.rs`: apps opened; the wait for their first window.
//! - `paste.rs`, `clipboard.rs`, `to_mac.rs`: pasting into a Space; reading what a Space copied;
//!   the menu bar panel and the way to the Mac's clipboard.
//! - `elsewhere.rs`, `sends/`: links and files opened in a throwaway; files sent between Spaces and
//!   the Mac.
//! - `projects.rs`: a project that the user brings from the Mac whole.
//! - `sound.rs`, `listening.rs`, `devices.rs`: the speaker, the microphone, USB devices.
//! - `answers.rs`, `outbox.rs`: what a Space's agent answers; the queue of messages to a Space.

#![cfg(target_os = "macos")]

use sealedoff_engine::crossings::TEXT_TYPES;

mod answers;
mod clipboard;
pub mod devices;
mod elsewhere;
mod ending;
mod events;
mod frame;
pub mod launches;
mod launching;
pub mod listening;
mod opening;
mod outbox;
mod paste;
mod pause;
pub mod projects;
pub mod sends;
pub mod sound;
mod startup;
pub mod to_mac;
mod typing;
mod view;
pub use elsewhere::NO_WINDOW_AFTER;
pub use frame::{persona_symbol, sf_symbol, Frame};
pub use launches::{Launched, Stage};
pub use launching::{FILES, SLOW_AFTER, WINDOW_LIMIT};
pub(crate) use opening::GUEST_ANSWER;
use sealedoff_engine::SpaceManager;
pub use view::{global, OpenWindow, SpaceView};
pub(crate) use view::{split, SLOTS};
// `apps` has the same functions as the window host, but draws each app's windows in a process of
// its own.
use sealedoff_platform_macos::apps as windowhost;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// Any error of this crate. Those that a caller tells apart have types of their own: the engine's
/// errors, those of the Space image, and [`OpeningAnother`].
pub type Error = Box<dyn std::error::Error + Send + Sync>;

/// Returns the text of `e` for a log: an engine error without the names in it.
pub fn for_log(e: &Error) -> String {
    e.downcast_ref::<sealedoff_engine::EngineError>()
        .map_or_else(|| e.to_string(), sealedoff_engine::EngineError::for_log)
}

/// The error for an app that was asked for in a Space where another one is still opening.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpeningAnother;

impl std::fmt::Display for OpeningAnother {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("another app is opening in this Space")
    }
}

impl std::error::Error for OpeningAnother {}

/// The app's callback for a send that waits for the user to choose where it goes. It gets the
/// send's id, and whether the sheet may come to the front (the user is working where the send came
/// from) or should only ask for attention.
type SendHook = Box<dyn Fn(u64, bool) + Send + Sync>;

/// The app's callback for a press on the button that says a Space runs with older apps. It gets the
/// Space's id.
type UpdateHook = Arc<dyn Fn(&str) + Send + Sync>;

/// The words of the language SealedOff is set to, so that windows, the panel and questions drawn by
/// the Mac use the same words as the app's screen.
pub use sealedoff_words::Words as Strings;

/// The host session: the Mac's side of every running Space. There is one in the whole program, made
/// by [`Desktop::start`].
pub struct Desktop {
    /// The engine, which decides everything. See *Locks* above.
    pub engine: Arc<sealedoff_devlog::Lock<SpaceManager>>,
    /// The words of the language SealedOff is set to.
    pub strings: Strings,
    /// Called when the user presses the keys that stop everything in a Space's window.
    #[allow(clippy::type_complexity)]
    pub(crate) everything_pressed: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// Called when the user presses the button that says a Space runs with older apps.
    pub(crate) update_pressed: Mutex<Option<UpdateHook>>,
    /// The open Spaces, each at the index of its display slot.
    slots: Mutex<Vec<Option<Arc<SpaceView>>>>,
    /// The clipboard reads that wait for a Space's answer.
    pending: clipboard::ClipboardReads,
    /// The answer that a self-test gives to every question in the user's place.
    #[cfg(feature = "self-test")]
    auto_answer: Mutex<Option<bool>>,
    /// The change count of the Mac's pasteboard when it was last looked at. A different count means
    /// that something was copied since.
    mac_seen: Mutex<i64>,
    /// The way to the thread that owns the panel and the text on the Mac's clipboard.
    to_mac: to_mac::ToMac,
    /// Held while a Space opens. Spaces open one at a time, so two never take the same display
    /// slot.
    opening: Mutex<()>,
    /// Held while a disk image is hashed, so that only one is at a time
    /// ([`Desktop::check_images`]).
    checking: Mutex<()>,
    /// The files being sent.
    pub(crate) sends: sends::Sends,
    /// The projects on their way from the Mac into a Space.
    pub(crate) projects: projects::Projects,
    /// Called when a send waits for the user to choose where it goes.
    on_send: Mutex<Option<SendHook>>,
    /// The devices on their way into or out of a Space.
    pub(crate) devices: devices::Handing,
    /// Which Space hears the microphone.
    pub(crate) hearing: listening::Hearing,
    /// What is remembered of the windows of a Space that is being paused or resumed, until they are
    /// shown again.
    pub(crate) kept: Mutex<HashMap<String, pause::Kept>>,
    /// How often each Space was told to stop. An opening that waited for its turn sees from this
    /// that it is over.
    pub(crate) stops: Mutex<HashMap<String, u64>>,
    /// The Spaces that could not come back from a pause, with the apps that were open in each.
    pub(crate) fresh: Mutex<HashMap<String, Vec<String>>>,
}

static DESKTOP: OnceLock<Arc<Desktop>> = OnceLock::new();

impl Desktop {
    /// Starts the host session on `engine` and returns it. Only the first call in a program starts
    /// one; later calls return the same session.
    ///
    /// From then on the input of every window goes through it, and its threads follow the
    /// clipboard, devices, sound and the microphone.
    pub fn start(engine: Arc<sealedoff_devlog::Lock<SpaceManager>>) -> Arc<Desktop> {
        DESKTOP
            .get_or_init(|| {
                #[cfg(feature = "self-test")]
                sealedoff_platform_macos::say_self_test();
                let d = Arc::new(Desktop::new(engine));
                d.hook_input();
                d.start_to_mac();
                d.watch_devices();
                d.watch_sound();
                d.watch_listening();
                d
            })
            .clone()
    }

    fn new(engine: Arc<sealedoff_devlog::Lock<SpaceManager>>) -> Desktop {
        engine.lock().unwrap().resume_in_steps();
        Desktop {
            engine,
            strings: Strings::load(),
            update_pressed: Mutex::new(None),
            everything_pressed: Mutex::new(None),
            slots: Mutex::new(vec![None; SLOTS]),
            pending: clipboard::ClipboardReads::new(sealedoff_protocol::MAX_CLIPBOARD),
            #[cfg(feature = "self-test")]
            auto_answer: Mutex::new(None),
            mac_seen: Mutex::new(windowhost::pasteboard_count()),
            to_mac: Default::default(),
            opening: Mutex::new(()),
            checking: Mutex::new(()),
            sends: Default::default(),
            projects: Default::default(),
            on_send: Mutex::new(None),
            devices: Default::default(),
            hearing: Default::default(),
            kept: Default::default(),
            stops: Default::default(),
            fresh: Default::default(),
        }
    }

    /// Sets the callback for a send that waits for the user. It gets the send's id, and whether the
    /// app's sheet may come to the front.
    pub fn on_send(&self, f: impl Fn(u64, bool) + Send + Sync + 'static) {
        *self.on_send.lock().unwrap() = Some(Box::new(f));
    }

    /// Sets the answer that is given to every question in the user's place, for self-tests. `None`
    /// asks the user again.
    #[cfg(feature = "self-test")]
    pub fn set_auto_answer(&self, answer: Option<bool>) {
        *self.auto_answer.lock().unwrap() = answer;
    }

    /// Returns the answer a self-test gives in the user's place, or `None` when the user is to be
    /// asked.
    fn auto_answer(&self) -> Option<bool> {
        #[cfg(feature = "self-test")]
        return *self.auto_answer.lock().unwrap();
        #[cfg(not(feature = "self-test"))]
        None
    }

    /// Lets each app of each Space draw its windows in a process of its own from now on, so that it
    /// has its own place in the Dock and in ⌘Tab.
    ///
    /// `program` is `sealedoff-window` in its signed bundle. Must be called on the main thread.
    /// Without this call SealedOff draws every window itself.
    pub fn apps_in_the_dock(&self, program: std::path::PathBuf) {
        const WORDS: [&str; 8] = [
            "hide",
            "hideOthers",
            "showAll",
            "quit",
            "window",
            "minimize",
            "zoom",
            "front",
        ];
        windowhost::start(
            program,
            WORDS.map(|w| self.strings.t(&format!("dock.menu.{w}"), &[])),
        );
    }

    /// Returns the Space in display slot `slot`, if there is one.
    fn view(&self, slot: u8) -> Option<Arc<SpaceView>> {
        self.slots
            .lock()
            .unwrap()
            .get(slot as usize)
            .cloned()
            .flatten()
    }

    /// Returns Space `id`, if it is open in this session.
    pub fn space(&self, id: &str) -> Option<Arc<SpaceView>> {
        self.slots
            .lock()
            .unwrap()
            .iter()
            .flatten()
            .find(|v| v.id == id)
            .cloned()
    }

    /// Returns every open Space.
    fn all(&self) -> Vec<Arc<SpaceView>> {
        self.slots
            .lock()
            .unwrap()
            .iter()
            .flatten()
            .cloned()
            .collect()
    }

    /// Gives Space `id`'s open windows the name, colour and symbol that the engine has for it now.
    /// Does nothing for a Space that isn't open.
    pub fn restyle(&self, id: &str) {
        let Some(v) = self.space(id) else {
            // A Mac Space has no view here. If one is running, its one window takes the new look
            // without coming to the front.
            let mut m = self.engine.lock().unwrap();
            if let Some(r) = m.space(id).filter(|r| r.is_mac()).cloned() {
                if m.is_running(id) {
                    let look = Frame::of(&r).mac_look(&self.strings, false);
                    if let Err(e) = m.show_mac(id, &look) {
                        sealedoff_devlog::event!(Warn, "window", id, "kept its look: {e}");
                    }
                }
            }
            return;
        };
        let frame = {
            let m = self.engine.lock().unwrap();
            let Some(r) = m.space(id) else { return };
            Frame::of(r)
                .with_net(&m.network_status(id))
                .with_capture(m.captured(id))
        };
        let mut now = v.frame.lock().unwrap();
        if *now != frame {
            windowhost::restyle(v.slot, frame.look(), &frame.tag(&self.strings), &frame.name);
            *now = frame;
        }
        drop(now);
        self.chips_shown(id);
    }
}
