// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Holds what every part of this program shares: the app's state, the threads that work runs on, the
//! main thread, and the way to the app's window.
//!
//! The window is in another program, the app, which may not be running. So nothing here waits for
//! it. What the page should hear is sent if the app is connected, and what the user should see
//! brings the app forward, or starts it.
//!
//! How it works:
//! - [`Handle`] is small and copied freely. All of them stand for the one [`Inner`] that lives as
//!   long as the program.
//! - [`spawn`], [`spawn_blocking`] and [`block_on`] run work on one set of threads.
//! - [`Window`] says what is known of the app's window, and asks for it to be shown.
//!
//! Where it fits:
//! - `engine/mod.rs` makes the one handle. `door.rs` connects the app to its [`Window`].

use crate::engine::App;
use sealedoff_api::ToApp;
use serde::Serialize;
use serde_json::Value;
use std::collections::VecDeque;
use std::future::Future;
use std::sync::{Mutex, OnceLock};
pub use tokio::task::JoinHandle;

/// The app's state, as a command gets it.
pub type Shared<'a> = &'a App;

/// The version of SealedOff.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The most events that wait for the app while it is not connected. It asks for everything anew
/// when it connects, so only what a user's click began has to wait, and that is one or two.
const MOST_WAITING: usize = 16;

/// What stands behind every [`Handle`].
#[derive(Default)]
struct Inner {
    /// The state, once the engine is open.
    app: OnceLock<App>,
    window: Window,
}

/// The way to everything that is shared. It is cheap to copy.
#[derive(Clone, Copy)]
pub struct Handle(&'static Inner);

impl Handle {
    /// Makes the one handle, when the program starts.
    pub fn first() -> Self {
        Handle(Box::leak(Box::default()))
    }

    /// Gives the program its state. From then on commands can be answered.
    pub fn manage(&self, app: App) {
        assert!(self.0.app.set(app).is_ok(), "the state is given once");
    }

    /// Returns the state. Only what runs after [`Handle::manage`] may call this.
    pub fn state(&self) -> Shared<'static> {
        self.0.app.get().expect("the engine is open")
    }

    /// Returns the state, or `None` while the engine is not open yet.
    pub fn try_state(&self) -> Option<Shared<'static>> {
        self.0.app.get()
    }

    /// Returns what is known of the app's window.
    pub fn window(&self) -> &'static Window {
        &self.0.window
    }

    /// Tells the page that `event` happened, with `payload`. If the app is not connected, the event
    /// waits for it.
    pub fn emit(&self, event: &str, payload: impl Serialize) {
        let payload = serde_json::to_value(payload).unwrap_or(Value::Null);
        self.0.window.say(ToApp::Event {
            name: event.into(),
            payload,
        });
    }

    /// Runs `f` on the main thread, where the Mac's own windows must be drawn.
    pub fn run_on_main_thread(&self, f: impl FnOnce() + Send + 'static) {
        sealedoff_platform_macos::run::on_main(f);
    }

    /// Ends the program, after every Space is stopped and its key is dropped.
    pub fn exit(&self) {
        let h = *self;
        self.run_on_main_thread(move || crate::engine::end(h));
    }

    /// Ends the program and has the app start it again.
    pub fn restart(&self) {
        self.0.window.restart();
        self.exit();
    }
}

/// What the app says of its window.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Seen {
    /// It is on the screen, and not in the Dock.
    pub visible: bool,
    /// It has the keyboard.
    pub focused: bool,
}

/// The app's window, as far as this program knows it.
#[derive(Default)]
pub struct Window(Mutex<Link>);

/// The connection to the app, if there is one.
#[derive(Default)]
struct Link {
    /// Takes what is to be sent. `None` while no app is connected.
    to: Option<Box<dyn Fn(ToApp) + Send>>,
    seen: Seen,
    /// What waits for the app to connect.
    waiting: VecDeque<ToApp>,
}

impl Window {
    /// Connects the app: `to` sends it something. What waited for it is sent now.
    pub fn connected(&self, to: impl Fn(ToApp) + Send + 'static) {
        let mut link = self.0.lock().unwrap();
        for w in link.waiting.drain(..) {
            to(w);
        }
        link.to = Some(Box::new(to));
    }

    /// Forgets the app, which has gone.
    pub fn gone(&self) {
        let mut link = self.0.lock().unwrap();
        link.to = None;
        link.seen = Seen::default();
    }

    /// Notes what the app says of its window.
    pub fn is(&self, seen: Seen) {
        self.0.lock().unwrap().seen = seen;
    }

    /// Returns what the app said last. Without an app nothing is seen.
    pub fn seen(&self) -> Seen {
        self.0.lock().unwrap().seen
    }

    /// Sends `what` to the app, or keeps an event until it connects.
    fn say(&self, what: ToApp) {
        let mut link = self.0.lock().unwrap();
        if let Some(to) = &link.to {
            return to(what);
        }
        if matches!(what, ToApp::Event { .. }) {
            if link.waiting.len() == MOST_WAITING {
                link.waiting.pop_front();
            }
            link.waiting.push_back(what);
        }
    }

    /// Brings the window to the front. If the app is not running, it is started, and shows its
    /// window by itself.
    pub fn show(&self) {
        let there = self.0.lock().unwrap().to.is_some();
        if there {
            self.say(ToApp::Show);
        } else {
            sealedoff_platform_macos::run::open_app_around();
        }
    }

    /// Takes the window off the screen.
    pub fn hide(&self) {
        self.say(ToApp::Hide);
    }

    /// Bounces the app's icon in the Dock.
    pub fn attention(&self, until_seen: bool) {
        self.say(ToApp::Attention { until_seen });
    }

    /// Ends the app, because SealedOff was quit.
    pub fn quit(&self) {
        self.say(ToApp::Quit);
    }

    /// Has the app end and start again.
    pub fn restart(&self) {
        self.say(ToApp::Restarting);
    }
}

/// Returns the threads that all work runs on.
fn threads() -> &'static tokio::runtime::Runtime {
    static THREADS: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    THREADS.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_time()
            .thread_name("so-work")
            .build()
            .expect("macOS gives this program threads")
    })
}

/// Starts `f` and returns at once.
pub fn spawn<T: Send + 'static>(f: impl Future<Output = T> + Send + 'static) -> JoinHandle<T> {
    threads().spawn(f)
}

/// Runs `f` on a thread that may wait.
pub fn spawn_blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> JoinHandle<T> {
    threads().spawn_blocking(f)
}

/// Runs `f` to its end on this thread, which must not be one that work runs on.
pub fn block_on<T>(f: impl Future<Output = T>) -> T {
    threads().block_on(f)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn event(n: usize) -> ToApp {
        ToApp::Event {
            name: format!("e{n}"),
            payload: Value::Null,
        }
    }

    /// An event that nobody can hear yet waits for the app. Orders about a window that is not there
    /// do not.
    #[test]
    fn what_happens_before_the_app_connects_is_told_when_it_does() {
        let w = Window::default();
        w.say(event(1));
        w.hide();
        w.say(event(2));
        let (tx, rx) = mpsc::channel();
        w.connected(move |x| tx.send(x).unwrap());
        w.say(event(3));
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            [event(1), event(2), event(3)]
        );
    }

    #[test]
    fn only_the_newest_events_wait() {
        let w = Window::default();
        (0..MOST_WAITING + 3).for_each(|n| w.say(event(n)));
        let (tx, rx) = mpsc::channel();
        w.connected(move |x| tx.send(x).unwrap());
        let got: Vec<_> = rx.try_iter().collect();
        assert_eq!(got.len(), MOST_WAITING);
        assert_eq!(got[0], event(3));
    }

    /// When the app ends, its window is no longer in front of the user.
    #[test]
    fn a_window_is_not_seen_once_its_app_has_gone() {
        let w = Window::default();
        w.connected(|_| ());
        w.is(Seen {
            visible: true,
            focused: true,
        });
        assert!(w.seen().focused);
        w.gone();
        assert_eq!(w.seen(), Seen::default());
    }
}
