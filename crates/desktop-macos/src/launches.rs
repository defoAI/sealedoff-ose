// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Follows an app that is opening in a Space until its first window is on the Mac's screen.
//!
//! The agent answers a launch as soon as the app's process has started, but the window comes later,
//! for a big app by a second or more. The user should see that the app is still opening, and should
//! be able to stop waiting. The guest's word is not taken for which app a window belongs to: the
//! host works that out from when the window opened.
//!
//! How it works:
//! 1. [`Launches::begin`] records the app that is opening. A Space opens one app at a time.
//! 2. [`Launches::opened`] gives each new window to an app: to the app that is opening; otherwise
//!    to an app that gave way and whose window is still expected; otherwise to the app whose window
//!    has the keyboard, since the new one is then its dialog or second window. A window that fits
//!    none of these belongs to no app.
//! 3. [`Launches::drew`] ends the wait when a window of the app has drawn its first frame.
//! 4. [`Launches::wait`] also ends when the user stops waiting, when the Space closes, or after a
//!    time limit. Once a launch is slow, another app that is asked for ends the wait as well
//!    ([`Launches::give_way`]), so an app that never shows a window doesn't hold up the rest.
//!
//! Where it fits:
//! - Each open Space has one `Launches`, in its `SpaceView`.
//! - `launching.rs` begins launches and waits for them; `events.rs` reports the windows.

use std::collections::HashMap;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

/// How far opening an app has got. The app's screen shows each stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    /// The Space's key is being unlocked, with Touch ID if the Space opens that way.
    Unlocking,
    /// The Space's virtual machine is starting, until its agent answers.
    Starting,
    /// The Space comes back from its pause, instead of starting.
    Resuming,
    /// The app was asked to start, and its first window has not drawn yet.
    Opening,
    /// The app is still opening after [`crate::SLOW_AFTER`].
    Slow,
}

impl Stage {
    /// Returns the last part of the key in words/en.js for this stage (`launch.stage.<key>`).
    pub fn key(self) -> &'static str {
        match self {
            Stage::Unlocking => "unlocking",
            Stage::Starting => "starting",
            Stage::Resuming => "resuming",
            Stage::Opening => "opening",
            Stage::Slow => "slow",
        }
    }
}

/// How opening an app ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Launched {
    /// The app's first window has drawn on the Mac's screen.
    Shown,
    /// The app was open already, so its windows came to the front.
    AlreadyOpen,
    /// No window came within the time limit, or the launch gave way to another. The app may still
    /// show a window later.
    NoWindow,
    /// The user stopped waiting, or the Space closed.
    Stopped,
}

impl Launched {
    /// Returns the word by which the app's screen tells the outcomes apart.
    pub fn key(self) -> &'static str {
        match self {
            Launched::Shown => "shown",
            Launched::AlreadyOpen => "already",
            Launched::NoWindow => "noWindow",
            Launched::Stopped => "stopped",
        }
    }
}

/// The launch that waits for its window now.
struct Pending {
    app: String,
    /// A window of the app has drawn.
    shown: bool,
    /// The wait is to end, because the user stopped it or the Space closes.
    stop: bool,
    /// The launch has taken so long that it may give way to another.
    slow: bool,
    /// Another app was asked for while this launch was slow.
    give_way: bool,
}

/// What [`Launches`] keeps behind its lock.
#[derive(Default)]
struct Inner {
    /// The app that each window belongs to, by the number the Space gave the window.
    owners: HashMap<u32, String>,
    pending: Option<Pending>,
    /// Apps that gave way, oldest first, and until when their window is still expected.
    late: Vec<(String, Instant)>,
}

/// The launches of one Space, and which app each of its windows belongs to.
#[derive(Default)]
pub struct Launches {
    inner: Mutex<Inner>,
    /// Wakes the thread in [`Self::wait`] when something changed.
    cv: Condvar,
}

impl Launches {
    /// Records that `app` is opening. Windows that open from now on belong to it. Returns false
    /// when another app is still opening in this Space.
    pub fn begin(&self, app: &str) -> bool {
        let mut i = self.inner.lock().unwrap();
        if i.pending.is_some() {
            return false;
        }
        i.pending = Some(Pending {
            app: app.to_string(),
            shown: false,
            stop: false,
            slow: false,
            give_way: false,
        });
        // If an earlier launch of the same app gave way, its late window now counts for this
        // launch.
        i.late.retain(|(a, _)| a != app);
        true
    }

    /// Ends a launch that the agent refused, so there is no window to wait for.
    pub fn abandon(&self) {
        self.inner.lock().unwrap().pending = None;
        self.cv.notify_all();
    }

    /// Gives the new window `w` to an app, if the host can tell which. `keyboard` is the window of
    /// this Space that has the keyboard now, if one has.
    pub fn opened(&self, w: u32, keyboard: Option<u32>) {
        let mut i = self.inner.lock().unwrap();
        let now = Instant::now();
        i.late.retain(|(_, until)| *until > now);
        let owner = match &i.pending {
            Some(p) => Some(p.app.clone()),
            None if !i.late.is_empty() => Some(i.late.remove(0).0),
            None => keyboard.and_then(|k| i.owners.get(&k).cloned()),
        };
        if let Some(o) = owner {
            i.owners.insert(w, o);
        }
    }

    /// Notes that window `w` belongs to `app`, as it was recorded before a pause.
    pub fn belongs(&self, w: u32, app: &str) {
        self.inner.lock().unwrap().owners.insert(w, app.into());
    }

    /// Notes that window `w` drew a frame, which ends the wait if the window belongs to the app
    /// that is opening. Called for every frame of every window.
    pub fn drew(&self, w: u32) {
        let mut i = self.inner.lock().unwrap();
        let Inner {
            owners, pending, ..
        } = &mut *i;
        if let Some(p) = pending {
            if !p.shown && owners.get(&w) == Some(&p.app) {
                p.shown = true;
                self.cv.notify_all();
            }
        }
    }

    /// Forgets window `w`, which closed.
    pub fn closed(&self, w: u32) {
        self.inner.lock().unwrap().owners.remove(&w);
    }

    /// Returns those of the windows `open` that belong to `app`.
    pub fn windows_of(&self, app: &str, open: &[u32]) -> Vec<u32> {
        let i = self.inner.lock().unwrap();
        open.iter()
            .copied()
            .filter(|w| i.owners.get(w).is_some_and(|a| a == app))
            .collect()
    }

    /// Counts the windows `open` of each app. The apps come in the order of `order` (the apps
    /// launched, oldest first), followed by any others by name.
    pub fn counts(&self, open: &[u32], order: &[String]) -> Vec<(String, usize)> {
        let i = self.inner.lock().unwrap();
        let mut n: HashMap<&str, usize> = HashMap::new();
        for w in open {
            if let Some(a) = i.owners.get(w) {
                *n.entry(a.as_str()).or_default() += 1;
            }
        }
        let mut out: Vec<(String, usize)> = order
            .iter()
            .filter_map(|a| n.remove(a.as_str()).map(|c| (a.clone(), c)))
            .collect();
        let mut rest: Vec<(String, usize)> =
            n.into_iter().map(|(a, c)| (a.to_string(), c)).collect();
        rest.sort();
        out.extend(rest);
        out
    }

    /// Returns the app that window `w` belongs to, or `None` if the host could not tell.
    pub fn owner(&self, w: u32) -> Option<String> {
        self.inner.lock().unwrap().owners.get(&w).cloned()
    }

    /// Returns the app that is opening now, if there is one.
    pub fn waiting_for(&self) -> Option<String> {
        self.inner
            .lock()
            .unwrap()
            .pending
            .as_ref()
            .map(|p| p.app.clone())
    }

    /// Ends the wait, because the user stopped it or the Space closes. The app's window still opens
    /// if it comes.
    pub fn stop(&self) {
        if let Some(p) = &mut self.inner.lock().unwrap().pending {
            p.stop = true;
        }
        self.cv.notify_all();
    }

    /// Notes that another app was asked for. A launch that is already slow then ends its wait with
    /// [`Launched::NoWindow`]. A launch that isn't slow yet keeps its turn.
    pub fn give_way(&self) {
        if let Some(p) = &mut self.inner.lock().unwrap().pending {
            p.give_way = p.slow;
        }
        self.cv.notify_all();
    }

    /// Waits for the launch that [`Self::begin`] recorded, and returns how it ended.
    ///
    /// Calls `slow` once, if the launch takes longer than `slow_after`. Gives up after `limit`.
    pub fn wait(&self, slow_after: Duration, limit: Duration, slow: impl FnOnce()) -> Launched {
        let start = Instant::now();
        let mut slow = Some(slow);
        let mut i = self.inner.lock().unwrap();
        let out = loop {
            match &i.pending {
                None => break Launched::Stopped,
                Some(p) if p.shown => break Launched::Shown,
                Some(p) if p.stop => break Launched::Stopped,
                Some(p) if p.give_way => {
                    let late = (p.app.clone(), start + limit);
                    i.late.push(late);
                    break Launched::NoWindow;
                }
                Some(_) => {}
            }
            let gone = start.elapsed();
            if gone >= limit {
                break Launched::NoWindow;
            }
            let next = if gone < slow_after {
                slow_after - gone
            } else {
                limit - gone
            };
            // The launch has just become slow: note it, and call `slow` without the lock, since it
            // tells the app's screen.
            if gone >= slow_after {
                if let Some(f) = slow.take() {
                    if let Some(p) = &mut i.pending {
                        p.slow = true;
                    }
                    drop(i);
                    f();
                    i = self.inner.lock().unwrap();
                    continue;
                }
            }
            i = self.cv.wait_timeout(i, next).unwrap().0;
        };
        // However the wait ended, the Space may open the next app.
        i.pending = None;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    use std::sync::Arc;

    const LONG: Duration = Duration::from_secs(5);

    #[test]
    fn a_launch_is_shown_only_when_its_window_draws() {
        let l = Arc::new(Launches::default());
        assert!(l.begin("files"));
        assert!(!l.begin("check"), "one launch at a time per Space");
        let l2 = l.clone();
        let t = std::thread::spawn(move || l2.wait(LONG, LONG, || {}));
        std::thread::sleep(Duration::from_millis(30));
        l.opened(4, None);
        std::thread::sleep(Duration::from_millis(30));
        assert!(
            !t.is_finished(),
            "an opened window with no frame isn't on screen yet"
        );
        l.drew(4);
        assert_eq!(t.join().unwrap(), Launched::Shown);
        assert_eq!(l.windows_of("files", &[4]), vec![4]);
        assert_eq!(l.waiting_for(), None);
    }

    #[test]
    fn another_apps_frame_never_ends_the_wait() {
        let l = Arc::new(Launches::default());
        // Files is already open and has the keyboard.
        assert!(l.begin("files"));
        l.opened(1, None);
        l.drew(1);
        assert_eq!(l.wait(LONG, LONG, || {}), Launched::Shown);
        assert!(l.begin("check"));
        l.drew(1);
        assert_eq!(
            l.wait(Duration::from_millis(20), Duration::from_millis(60), || {}),
            Launched::NoWindow
        );
    }

    #[test]
    fn later_windows_belong_to_the_app_with_the_keyboard() {
        let l = Launches::default();
        assert!(l.begin("files"));
        l.opened(1, None);
        l.drew(1);
        l.wait(LONG, LONG, || {});
        // The dialog of Files, opened while Files has the keyboard.
        l.opened(2, Some(1));
        // A window that nobody launched, while no window of the Space has the keyboard.
        l.opened(3, None);
        assert_eq!(l.windows_of("files", &[1, 2, 3]), vec![1, 2]);
        assert_eq!(
            l.counts(&[1, 2, 3], &["files".into()]),
            vec![("files".to_string(), 2)]
        );
        l.closed(2);
        assert_eq!(
            l.counts(&[1, 3], &["files".into()]),
            vec![("files".to_string(), 1)]
        );
    }

    #[test]
    fn counts_follow_the_launch_order() {
        let l = Launches::default();
        for (w, app) in [(1, "b"), (2, "a"), (3, "c")] {
            assert!(l.begin(app));
            l.opened(w, None);
            l.drew(w);
            l.wait(LONG, LONG, || {});
        }
        let c = l.counts(&[1, 2, 3], &["c".into(), "b".into()]);
        assert_eq!(c, vec![("c".into(), 1), ("b".into(), 1), ("a".into(), 1)]);
    }

    #[test]
    fn stopping_ends_the_wait_and_slow_is_said_once() {
        let l = Arc::new(Launches::default());
        assert!(l.begin("files"));
        let (tx, slow) = channel();
        let l2 = l.clone();
        let t = std::thread::spawn(move || {
            l2.wait(Duration::from_millis(10), LONG, move || {
                tx.send(()).unwrap()
            })
        });
        slow.recv_timeout(LONG).unwrap();
        l.stop();
        assert_eq!(t.join().unwrap(), Launched::Stopped);
        assert!(slow.recv().is_err(), "said twice");
        assert!(l.begin("files"), "a stopped wait frees the Space");
    }

    #[test]
    fn a_slow_launch_gives_way_and_its_late_window_is_still_its() {
        let l = Arc::new(Launches::default());
        assert!(l.begin("office"));
        let l2 = l.clone();
        let (tx, slow) = channel();
        // Long enough that the first request comes before the launch is slow, also on a busy Mac.
        let soon = Duration::from_millis(500);
        let t = std::thread::spawn(move || l2.wait(soon, LONG, move || tx.send(()).unwrap()));
        l.give_way();
        slow.recv_timeout(LONG)
            .expect("a launch that isn't slow keeps its turn");
        std::thread::sleep(Duration::from_millis(50));
        assert!(!t.is_finished(), "nor is an early ask remembered");
        l.give_way();
        assert_eq!(t.join().unwrap(), Launched::NoWindow);
        // The next app opens at once, and its window is its own.
        assert!(l.begin("files"));
        l.opened(1, None);
        l.drew(1);
        assert_eq!(l.wait(LONG, LONG, || {}), Launched::Shown);
        // The late window goes to the app that gave way, not to the app with the keyboard. The
        // window after it follows the keyboard again.
        l.opened(2, Some(1));
        l.opened(3, Some(1));
        assert_eq!(l.windows_of("office", &[1, 2, 3]), vec![2]);
        assert_eq!(l.windows_of("files", &[1, 2, 3]), vec![1, 3]);
    }

    #[test]
    fn a_refused_launch_frees_the_space() {
        let l = Launches::default();
        assert!(l.begin("files"));
        l.abandon();
        assert!(l.begin("check"));
    }
}
