// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Presses keys and clicks for self-tests, in whichever process has the window.
//!
//! Each function sends the press to the window process, or, for a window that SealedOff draws
//! itself, calls the function of the same name in [`windowhost`].
//!
//! Where it fits:
//! - The self-tests of the CLI, the app's journeys and `tests/apps.rs` call it. It exists only in a
//!   build with the feature `self-test`.

use super::router;
use crate::windowhost;
use crate::wire::{Down, Simulated};

/// Has the process that shows `window` do `what`. Returns false when no process of ours shows it.
pub(crate) fn simulate(window: u32, what: Simulated) -> bool {
    let p = {
        let r = router();
        r.windows
            .get(&window)
            .and_then(|w| r.processes.get(&w.key).cloned())
    };
    let Some(p) = p else { return false };
    // From now on the process's keys and clicks count although it may not be in front.
    p.pressed.store(true, std::sync::atomic::Ordering::SeqCst);
    /// The macOS key code of V: ⌘V is counted, so that exactly this many pastes are let through.
    const V: u16 = 0x09;
    if what == Simulated::Shortcut(V) {
        *p.simulated.lock().unwrap() += 1;
    }
    p.send(Down::Simulate { what, window });
    true
}

/// Presses and releases a key.
pub fn simulate_key(window: u32, code: u16) {
    if !simulate(window, Simulated::Key(code)) {
        windowhost::simulate_key(window, code)
    }
}

/// Presses a key with ⌘.
pub fn simulate_shortcut(window: u32, code: u16) {
    if !simulate(window, Simulated::Shortcut(code)) {
        windowhost::simulate_shortcut(window, code)
    }
}

/// Presses a key with Shift and ⌘.
pub fn simulate_shift_shortcut(window: u32, code: u16) {
    if !simulate(window, Simulated::ShiftShortcut(code)) {
        windowhost::simulate_shift_shortcut(window, code)
    }
}

/// Clicks at a guest pixel.
pub fn simulate_click(window: u32, x: i32, y: i32, right: bool) {
    if !simulate(window, Simulated::Click { x, y, right }) {
        windowhost::simulate_click(window, x, y, right)
    }
}

/// Presses the window's first chip.
pub fn simulate_chip(window: u32) {
    if !simulate(window, Simulated::Chip) {
        windowhost::simulate_chip(window)
    }
}

/// Presses the window's close button.
pub fn simulate_close(window: u32) {
    if !simulate(window, Simulated::Close) {
        windowhost::simulate_close(window)
    }
}
