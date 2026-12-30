// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The clock of the sound card: how many frames of time have passed.
//!
//! It counts 48,000 frames a second by the computer's own steady clock, whatever is plugged in,
//! playing or muted, so a Space can't learn anything about the Mac from its pace. After a stall, a
//! pause or sleep it goes on from the present. Catching up in a burst would leave the Space's
//! driver waiting forever.
//!
//! Where it fits:
//! - `crates/hv-apple/src/sound.rs` asks it at each step how far to move the card on (`card.rs`).

use crate::{MAX_ADVANCE, RATE};

/// The longest delay that is caught up on, one step at a time: 50 ms.
const MAX_BEHIND: u64 = RATE as u64 / 20;

/// Counts frames from the moment it was last started.
#[derive(Default)]
pub struct Clock {
    /// When the count was last started, in nanoseconds.
    since: Option<u64>,
    /// The frames counted since then.
    counted: u64,
}

impl Clock {
    /// Returns how many frames to move the card on by at the time `now`, at most [`MAX_ADVANCE`].
    /// The first call starts the clock.
    pub fn due(&mut self, now: u64) -> usize {
        let since = *self.since.get_or_insert(now);
        let passed = (now.saturating_sub(since) as u128 * RATE as u128 / 1_000_000_000) as u64;
        let behind = passed.saturating_sub(self.counted);
        if behind > MAX_BEHIND {
            self.since = Some(now);
            self.counted = 0;
            return MAX_ADVANCE;
        }
        let n = behind.min(MAX_ADVANCE as u64);
        self.counted += n;
        n as usize
    }

    /// Stops the clock, because nothing runs.
    pub fn stop(&mut self) {
        *self = Clock::default();
    }
}
