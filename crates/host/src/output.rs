// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Follows what the Mac plays its sound on, and tells the engine.
//!
//! When sound moves from headphones to speakers, for example because they were unplugged, everybody
//! in the room could hear what a Space plays. The engine then silences the open Spaces until the
//! user turns them on again, so it has to know of every change.
//!
//! Where it fits:
//! - `engine/paths.rs` asks [`now`] once as the engine opens, and `engine/mod.rs` starts
//!   [`follow`].
//! - The rule about headphones is in `crates/engine/src/sound.rs`; which device counts as
//!   headphones is decided in `crates/sound-macos/src/device.rs`.

use sealedoff_desktop_macos::Desktop;
use sealedoff_engine::sound::OutputNow;
use sealedoff_sound_macos::device::{on_change, Where};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::sync::Arc;
use std::time::Duration;

/// How often the output is looked at even if the Mac reports no change, in case a report is missed.
const LOOK_EVERY: Duration = Duration::from_secs(5);

/// Returns what the Mac plays on now, or `None` if it has no output. In a UI test these are always
/// made-up speakers.
pub fn now() -> Option<OutputNow> {
    if crate::journeys::enabled() {
        return Some(crate::journeys::SPEAKERS);
    }
    Where::now().map(|w| OutputNow {
        id: w.id,
        personal: w.personal(),
    })
}

/// Starts a thread that tells the engine whenever the Mac plays on something else. `last` is what
/// the engine knows already.
///
/// There is only one thread, so the changes arrive in their order. A UI test makes its own changes,
/// so nothing is followed there.
pub fn follow(desktop: Arc<Desktop>, mut last: Option<OutputNow>) {
    if crate::journeys::enabled() {
        return;
    }
    let (told, tell) = channel();
    on_change(move || {
        let _ = told.send(());
    });
    std::thread::spawn(move || loop {
        match tell.recv_timeout(LOOK_EVERY) {
            // Several reports at once need only one look.
            Err(RecvTimeoutError::Disconnected) => return,
            _ => while tell.try_recv().is_ok() {},
        }
        let is = now();
        if is != last {
            last = is;
            desktop.output_is(is);
        }
    });
}
