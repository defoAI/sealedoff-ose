// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs a self-test or a journey without disturbing whoever is using the Mac.
//!
//! In a quiet process windows are made and drawn, but none is put on the screen, no app is brought
//! to the front, and no notification is posted.
//!
//! Where it fits:
//! - `quiet.m` does the work; this file switches it on. Both are compiled only with the feature
//!   `self-test`, which no shipped build has.
//! - `tests/apps.rs` and the app's journeys start it. A window process is told with [`ARGUMENT`].

use std::sync::atomic::{AtomicBool, Ordering};

/// The argument that makes a window process ([`crate::helper`]) quiet. An environment variable
/// would not reach that process: it is started with none of SealedOff's.
pub(crate) const ARGUMENT: &str = "--quiet";

/// Whether [`start`] was called.
static ON: AtomicBool = AtomicBool::new(false);

/// Returns whether this process is quiet.
pub fn on() -> bool {
    ON.load(Ordering::SeqCst)
}

/// Makes this process quiet until it ends. Main thread, before the process has a window.
pub fn start() {
    ON.store(true, Ordering::SeqCst);
    so_quiet_start()
}

/// Has SealedOff take process `pid` for the app in front, as if macOS had reported it.
pub fn front(pid: i32) {
    so_front_taken(pid)
}

// SAFETY: `quiet.m`'s and `front.m`'s, with their types. They take no pointer; the first is called
// on the main thread, the second goes there itself.
unsafe extern "C" {
    safe fn so_quiet_start();
    safe fn so_front_taken(pid: i32);
}
