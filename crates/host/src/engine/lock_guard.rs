// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Closes the Spaces that ask before they open, whenever the Mac locks.
//!
//! The Mac counts as locked when its screen locks, when it is about to sleep, and when the user
//! switches to another account. A Space that needs Touch ID or a password to open must not stay
//! open then. Every other Space keeps running with its windows. An idle Mac or a sleeping display
//! changes nothing.
//!
//! How it works:
//! 1. One thread waits for the Mac's events. It ends every assistant's connection and announces
//!    sleep at once.
//! 2. A second thread does what takes time, one event after another: it clears the clipboard, sends
//!    devices back to the Mac, and closes Spaces.
//! 3. Before sleep, macOS waits until the second thread is done.
//!
//! Where it fits:
//! - Started by `mod.rs` when the app starts, but not in a journey.
//! - The events come from `crates/platform-macos`. Closing the Spaces is in `crates/desktop-macos`.

use super::settings::Settings;
use sealedoff_desktop_macos::Desktop;
use std::sync::{Arc, Mutex};

/// Starts the guard for the Mac's lock (SE-4).
///
/// If *Ask for Touch ID again after my Mac locks* is on in `settings`, the "with SealedOff" session
/// ends at each lock too, so that the next start asks again.
pub(super) fn lock_guard(desktop: Arc<Desktop>, settings: Arc<Mutex<Settings>>) {
    use sealedoff_platform_macos::{sleep_may_proceed, watch_locks, LockEvent};
    // A journey simulates the lock itself (`test_mac_lock`). A real lock of the Mac must not
    // disturb it.
    if crate::journeys::enabled() {
        return;
    }
    let events = watch_locks();
    let sleep = desktop.engine.lock().unwrap().sleep_signal();
    // Sleep is announced as soon as macOS reports it, even while the guard is still closing Spaces
    // for the screen lock, so that a Mac Space that is shutting down stops in time.
    let (tx, rx) = std::sync::mpsc::channel();
    let announce = sleep.clone();
    std::thread::spawn(move || {
        for e in events {
            // Before anything else, every assistant's connection ends and its question is taken
            // down.
            crate::control::end_all();
            crate::secrets::lock();
            if e == LockEvent::SystemSleep {
                announce.announce();
            }
            if tx.send(e).is_err() {
                return;
            }
        }
    });
    std::thread::spawn(move || {
        for e in rx {
            // This is done again here, because an assistant may have connected in between.
            crate::control::end_all();
            crate::secrets::lock();
            let timed = sealedoff_devlog::span("mac", "-", || format!("{e:?}"));
            // Neither a Space's text nor the recovery key stays on the Mac's clipboard while the
            // Mac is locked.
            desktop.off_the_mac();
            crate::waysin::clear_copy();
            // A poisoned lock (from a panic elsewhere, in a development build) must not stop the
            // guard.
            let again = settings
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .touch_id_after_lock;
            let asking = desktop
                .engine
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .any_asking();
            // Every device goes back to the Mac when it locks, even if no Space asks before it
            // opens and so none closes.
            desktop.devices_home(sealedoff_engine::devices::Left::MacLocked);
            if guard_acts(asking, again) {
                match desktop.close_asking(again) {
                    Ok(closed) if !closed.is_empty() => {
                        eprintln!("SealedOff: {e:?}: closed {} Spaces", closed.len())
                    }
                    Ok(_) => {}
                    Err(err) => {
                        eprintln!("SealedOff: {e:?}: a Space did not close: {}", err.for_log())
                    }
                }
            }
            // macOS held off sleep until the Spaces were closed. It may go on now.
            if e == LockEvent::SystemSleep {
                sleep_may_proceed();
                sleep.clear();
            }
            timed.end(None::<&String>);
        }
    });
}

/// Returns whether the guard has to close anything when the Mac locks: a running Space asks before
/// it opens, or the user wants Touch ID again after each lock, which ends the session.
pub(super) fn guard_acts(any_asking: bool, touch_id_after_lock: bool) -> bool {
    any_asking || touch_id_after_lock
}

#[cfg(test)]
mod tests {
    use super::*;

    // The watcher reports only the screen lock, sleep and a change of user. An idle Mac or a
    // sleeping display never gets this far.
    #[test]
    fn the_guard_closes_what_asks_and_ends_the_session_only_when_asked() {
        assert!(guard_acts(true, false), "a Space that asks is running");
        assert!(
            guard_acts(false, true),
            "Touch ID again after the lock: the session ends"
        );
        assert!(
            !guard_acts(false, false),
            "nothing asks and the session goes on"
        );
    }
}
