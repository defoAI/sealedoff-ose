// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Brings an app's windows, SealedOff itself or a question to the front of the Mac.
//!
//! macOS lets only the app in front give its place away. SealedOff and the window processes are
//! different apps to macOS, so whichever of them is in front is asked to yield before another one
//! comes. When an app that is not ours is in front, SealedOff asks macOS once and takes no for an
//! answer.
//!
//! How it works:
//! 1. [`bring`] puts a wish into a queue, which one thread works through, so that two wishes do not
//!    get in each other's way.
//! 2. [`bring_now`] has the app in front yield, asks the wanted one to come, and checks that it
//!    did.
//! 3. A question ([`ask`], [`ask_ticks`]) first brings SealedOff forward, and afterwards brings the
//!    app back that was in front.
//!
//! Where it fits:
//! - The rest of `apps/` calls it when the user opens or picks a window; the app calls it before it
//!   shows something of its own.
//! - `front.m` tells which app is in front and does the yielding. The questions themselves are in
//!   `alerts.rs`.

use super::process::{Process, READY_WAIT};
use super::router;
use crate::wire::Down;
use crate::{alerts, windowhost};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How long the app in front has to answer that it yields.
pub(crate) const YIELD_WAIT: Duration = Duration::from_secs(1);

/// How often one of our apps is asked to come forward before SealedOff gives up.
pub(crate) const BRING_TRIES: usize = 5;

/// How long each of those tries may take to have an effect.
pub(crate) const BRING_WAIT: Duration = Duration::from_millis(200);

/// Who should come to the front.
pub(crate) enum Target {
    /// An app's window process.
    App(Arc<Process>),
    /// SealedOff itself.
    Host,
}

/// Queues the wish to bring `target` to the front. Any thread. `done` gets a message once the wish
/// was carried out, whether or not macOS granted it.
pub(crate) fn bring(target: Target, done: Option<mpsc::Sender<()>>) {
    /// Who should come, and who wants to know.
    type Wish = (Target, Option<mpsc::Sender<()>>);
    static WISHES: OnceLock<Mutex<mpsc::Sender<Wish>>> = OnceLock::new();
    // The first wish starts the thread.
    let wishes = WISHES.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Wish>();
        std::thread::spawn(move || {
            for (target, done) in rx {
                bring_now(&target);
                if let Some(d) = done {
                    let _ = d.send(());
                }
            }
        });
        Mutex::new(tx)
    });
    let _ = wishes.lock().unwrap().send((target, done));
}

/// Carries out one wish: asks the app in front to yield, then asks `target` to come.
pub(crate) fn bring_now(target: &Target) {
    let me = std::process::id() as i32;
    // A process that has just started must have finished launching first.
    let pid = match target {
        Target::Host => me,
        Target::App(p) => {
            if !p.wait(READY_WAIT, |h| h.ready || h.gone) {
                return;
            }
            p.pid
        }
    };
    #[cfg(feature = "self-test")]
    if crate::quiet::on() {
        return taken(target, pid);
    }
    // The request can fail to take effect, so it is checked and repeated. An app that is not ours
    // keeps the front if macOS says so; that is tried only once.
    for _ in 0..BRING_TRIES {
        let front = windowhost::front();
        // Have the app in front yield, if it is one of ours.
        let ours = if front == pid {
            false
        } else if front == me {
            windowhost::yield_to(pid);
            true
        } else {
            let holder = router()
                .processes
                .values()
                .find(|p| p.pid == front)
                .cloned();
            if let Some(h) = &holder {
                let before = h.heard.lock().unwrap().yields;
                h.send(Down::Yield { pid });
                h.wait(YIELD_WAIT, |x| x.yields > before || x.gone);
            }
            holder.is_some()
        };
        // Ask the target to come.
        match target {
            Target::Host => windowhost::activate(),
            Target::App(p) => p.send(Down::Activate),
        }
        if !ours {
            return;
        }
        // Wait for the front to change.
        let asked = Instant::now();
        while asked.elapsed() < BRING_WAIT {
            std::thread::sleep(Duration::from_millis(10));
            // The target came, or the user went somewhere else meanwhile.
            if windowhost::front() != front {
                return;
            }
        }
    }
}

/// Does what [`bring_now`] does in a quiet process, where no real app comes to the front.
///
/// SealedOff takes `target` for the app in front, and the window that had the keyboard in another
/// process loses it.
#[cfg(feature = "self-test")]
fn taken(target: &Target, pid: i32) {
    crate::quiet::front(pid);
    if let Some(w) = windowhost::key_window() {
        let r = router();
        let holder = r.windows.get(&w).and_then(|w| r.processes.get(&w.key));
        let elsewhere = holder.is_some_and(|p| p.pid != pid);
        drop(r);
        if elsewhere {
            windowhost::key_moved(w, false);
        }
    }
    match target {
        Target::Host => windowhost::activate(),
        Target::App(p) => p.send(Down::Activate),
    }
}

/// Brings SealedOff itself to the front, because it is about to show something the user asked for.
/// Waits for that, two seconds at most.
pub fn come_forward() {
    let (tx, rx) = mpsc::channel();
    bring(Target::Host, Some(tx));
    let _ = rx.recv_timeout(YIELD_WAIT * 2);
}

/// Asks a question as [`alerts::ask`] does, in front of the app it is about. That app comes back
/// after the answer.
pub fn ask(title: &str, body: &str, yes: &str, no: &str) -> bool {
    answer(title, body, yes, no) == Some(true)
}

/// Asks as [`ask`] does; returns `None` if the question ended without the user, as
/// [`alerts::answer`] does.
pub fn answer(title: &str, body: &str, yes: &str, no: &str) -> Option<bool> {
    let front = windowhost::front();
    let from = router()
        .processes
        .values()
        .find(|p| p.pid == front)
        .cloned();
    if from.is_some() {
        come_forward();
    }
    let answer = alerts::answer(title, body, yes, no);
    if let Some(p) = from {
        bring(Target::App(p), None);
    }
    answer
}

/// Shows a message with one button, in front of the app it is about.
pub fn tell(title: &str, body: &str, ok: &str) {
    ask(title, body, ok, "");
}

/// Asks a question with tick boxes as [`alerts::ask_ticks`] does, in front of a Space's app that is
/// in front. That app comes back after the answer.
pub fn ask_ticks(
    title: &str,
    body: &str,
    ticks: &[alerts::Tick],
    words: &alerts::TickWords,
) -> (alerts::Ticked, Vec<bool>) {
    let front = windowhost::front();
    let from = router()
        .processes
        .values()
        .find(|p| p.pid == front)
        .cloned();
    if from.is_some() {
        come_forward();
    }
    let answer = alerts::ask_ticks(title, body, ticks, words);
    if let Some(p) = from {
        bring(Target::App(p), None);
    }
    answer
}
