// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Watches a running build, and tells when it must end from outside.
//!
//! A build can hang in ways that the builder does not notice, and a lost connection does not come
//! back inside the package manager. So a build is ended when nothing has moved for too long, or
//! when the Mac has had no internet for a while.
//!
//! How it works:
//! 1. The thread that watches a build calls `look` again and again, with the number of bytes moved
//!    so far.
//! 2. `look` answers with the reason to stop, if there is one ([`Stop`]).
//! 3. A build that lost the internet starts again by itself later; one that is stuck counts as
//!    failed.
//!
//! Where it fits:
//! - Each job in `jobs.rs` has one [`Control`]. The template builder (`templates/build.rs`) asks it
//!   while it works.

use super::*;

/// How long the Mac may be without internet before a build that needs it is stopped. The build
/// starts again when the internet is back, because a dropped connection does not come back inside
/// the package manager.
pub const OFFLINE_ENDS: Duration = Duration::from_secs(20);

/// Returns how long a step may go without anything moving: first the time after which the screen
/// says that it takes longer than usual, then the time after which the build is ended. The values
/// leave room above the longest pauses that real builds have in each step.
pub fn patience(step: &str) -> (Duration, Duration) {
    let (said, ended) = match step {
        step::PACKAGES | step::UPGRADE | step::LANGUAGES => (60, 300),
        _ => (45, 180),
    };
    (Duration::from_secs(said), Duration::from_secs(ended))
}

/// Why a build was ended from outside.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    Cancelled,
    /// The user chose *Try again*: this attempt ends, and the job runs again.
    Again,
    Offline,
    /// Nothing moved for the longer of the two times of [`patience`].
    Stuck,
}

/// What was last seen to move in a build.
struct Moves {
    /// How many bytes had moved at the last look.
    bytes: u64,
    /// When that number last changed.
    at: Instant,
    /// Since when there has been no internet.
    offline_since: Option<Instant>,
    /// For each step, the longest time in which nothing moved, in milliseconds.
    longest: BTreeMap<&'static str, u64>,
}

/// The switches and the watch of one job.
pub struct Control {
    /// The user cancelled the job.
    pub(super) cancel: AtomicBool,
    /// The user chose *Try again*.
    pub(super) again: AtomicBool,
    /// Tells whether this computer has a way to the internet.
    online: fn() -> bool,
    moves: Mutex<Moves>,
}

impl Control {
    /// Makes the control of a new job. `online` tells whether this computer has a way to the
    /// internet.
    pub fn new(online: fn() -> bool) -> Arc<Control> {
        Arc::new(Control {
            cancel: AtomicBool::new(false),
            again: AtomicBool::new(false),
            online,
            moves: Mutex::new(Moves {
                bytes: 0,
                at: Instant::now(),
                offline_since: None,
                longest: BTreeMap::new(),
            }),
        })
    }

    /// Returns whether the user cancelled the job.
    pub fn cancelled(&self) -> bool {
        self.cancel.load(SeqCst)
    }

    /// Returns whether there is a way to the internet now.
    pub fn online(&self) -> bool {
        (self.online)()
    }

    /// Prepares for a new attempt. Only a cancel is kept from the one before.
    pub(super) fn reset(&self) {
        self.again.store(false, SeqCst);
        let mut m = self.moves.lock().unwrap();
        m.bytes = 0;
        m.at = Instant::now();
        m.offline_since = None;
    }

    /// Returns for how long neither a step nor a byte has moved.
    pub fn quiet(&self, steps: &Steps) -> Duration {
        let bytes = self.moves.lock().unwrap().at.elapsed();
        bytes.min(steps.moved().elapsed())
    }

    /// Looks at a running build once, and returns why it must end now, if it must. `bytes` is
    /// everything it has read, written and received so far. `network` says that it needs the
    /// internet.
    pub fn look(&self, steps: &Steps, bytes: u64, network: bool) -> Option<Stop> {
        if self.cancelled() {
            return Some(Stop::Cancelled);
        }
        if self.again.load(SeqCst) {
            return Some(Stop::Again);
        }
        let quiet = self.quiet(steps);
        let step = steps.running();
        let mut m = self.moves.lock().unwrap();
        if let Some(k) = step {
            let l = m.longest.entry(k).or_default();
            *l = (*l).max(quiet.as_millis() as u64);
        }
        if bytes != m.bytes {
            m.bytes = bytes;
            m.at = Instant::now();
        }
        if network && !(self.online)() {
            let since = *m.offline_since.get_or_insert_with(Instant::now);
            return (since.elapsed() >= OFFLINE_ENDS).then_some(Stop::Offline);
        }
        m.offline_since = None;
        (quiet >= patience(step.unwrap_or(step::START)).1).then_some(Stop::Stuck)
    }

    /// Returns for each step the longest time in which nothing moved, in milliseconds.
    pub fn longest_quiet(&self) -> BTreeMap<&'static str, u64> {
        self.moves.lock().unwrap().longest.clone()
    }
}

/// An address on the internet, to ask the system for a route to. Nothing is sent to it. Any address
/// would do that is reached by the same way as the rest of the internet.
const OUT_THERE: &str = "1.1.1.1:443";

/// The same for IPv6.
const OUT_THERE_V6: &str = "[2606:4700:4700::1111]:443";

/// Returns whether this computer has a way to the internet. It asks the system for a route and
/// sends nothing.
pub fn has_route() -> bool {
    let to = |bind: &str, addr: &str| {
        std::net::UdpSocket::bind(bind).is_ok_and(|s| s.connect(addr).is_ok())
    };
    to("0.0.0.0:0", OUT_THERE) || to("[::]:0", OUT_THERE_V6)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `no-progress-is-ended`: a sign of life from the agent does not count as progress; only a
    /// step or a byte does.
    #[test]
    fn a_build_where_nothing_moves_is_ended() {
        let c = Control::new(|| true);
        let steps = Steps::new(&["start", "packages"]);
        steps.progress("packages", 1, 10);
        assert_eq!(c.look(&steps, 5, true), None);
        let (_, ends) = patience("packages");
        let back = |by: Duration| {
            c.moves.lock().unwrap().at = Instant::now().checked_sub(by).unwrap();
            steps.moved_back(by);
        };
        back(ends - Duration::from_secs(2));
        assert_eq!(c.look(&steps, 5, true), None);
        assert!(
            c.quiet(&steps) >= patience("packages").0,
            "said long before"
        );
        back(ends);
        assert_eq!(c.look(&steps, 5, true), Some(Stop::Stuck));
        // A step that moves on, or a byte, starts the wait again.
        steps.progress("packages", 2, 10);
        assert_eq!(c.look(&steps, 5, true), None);
        steps.moved_back(ends);
        c.look(&steps, 6, true);
        assert_eq!(c.look(&steps, 6, true), None);
        assert!(c.longest_quiet()["packages"] >= ends.as_millis() as u64);
        for k in ["start", "index", "packages", "upgrade", "apps", "seal"] {
            assert!(patience(k).0 < patience(k).1);
        }
    }

    #[test]
    fn no_internet_ends_a_build_that_needs_it_only() {
        let c = Control::new(|| false);
        let steps = Steps::new(&["start"]);
        assert_eq!(c.look(&steps, 0, true), None, "not at once");
        c.moves.lock().unwrap().offline_since = Instant::now().checked_sub(OFFLINE_ENDS);
        assert_eq!(c.look(&steps, 1, true), Some(Stop::Offline));
        assert_eq!(c.look(&steps, 2, false), None);
    }
}
