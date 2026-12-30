// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests that a lock of the screen reaches SealedOff, and that the Mac waits before it sleeps
//! (SE-4).
//!
//! Where it fits:
//! - The functions are in `src/lib.rs`, over `src/lockwatch.m`. The app locks its Spaces with them.

#![cfg(target_os = "macos")]

use sealedoff_platform_macos::*;
use std::time::Duration;

#[test]
fn a_screen_lock_reaches_the_watcher() {
    // The notification has a name of this test's own. The real one would close the Spaces of a
    // SealedOff that is in use.
    let rx = watch_locks_for_test();
    post_screen_locked_for_test();
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(5)),
        Ok(LockEvent::ScreenLocked)
    );
}

/// macOS holds sleep back until SealedOff answers, for 20 seconds at most.
#[test]
fn sleep_waits_for_the_lock() {
    let _rx = watch_locks_for_test();
    assert!(
        sleep_is_held(),
        "registered for system power: sleep waits for the lock"
    );
    // An answer while the Mac is not about to sleep does no harm: it is discarded before the next
    // sleep.
    sleep_may_proceed();
}
