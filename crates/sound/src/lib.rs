// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The sound of a Space, without any device, clock or platform API.
//!
//! There is one format everywhere: 16-bit, 48 kHz, stereo. A frame is one sample for each of the
//! two channels.
//!
//! How it works:
//! 1. A Space's apps play on a virtual sound card, which mixes them.
//! 2. The samples travel over a link to the process that plays the Space on the Mac.
//! 3. There they wait in a ring, from which the Mac's audio thread takes them at its own pace.
//! 4. What the microphone hears travels over another link in the other direction.
//!
//! The files beside this one:
//! - `card.rs`: the sound card of a Space's VM.
//! - `clock.rs`: how many frames of time have passed for the card.
//! - `limiter.rs`: keeps mixed streams within full scale.
//! - `link.rs`: the messages that carry samples between processes.
//! - `player.rs`: the ring, and what the audio thread does with it.
//! - `resample.rs`: follows the pace of the Mac's device.
//!
//! Where it fits:
//! - `crates/hv-apple/src/sound.rs` runs the card in the VM's process, `crates/sound-macos` plays,
//!   and `crates/listen-macos` listens to the microphone.

#![forbid(unsafe_code)]

pub mod card;
pub mod clock;
pub mod limiter;
pub mod link;
pub mod player;
pub mod resample;

pub use clock::Clock;
pub use limiter::Limiter;
pub use player::{Player, Ring};
pub use resample::Resampler;

/// Frames in a second.
pub const RATE: usize = 48_000;
/// Left and right.
pub const CHANNELS: usize = 2;
/// Bytes in one frame.
pub const FRAME: usize = CHANNELS * 2;
/// The most frames that one step of the card's clock covers: 10 ms. That is also the smallest
/// period an app may use, so no step can use up two buffers of one stream.
pub const MAX_ADVANCE: usize = RATE / 100;

/// Returns the gain for a volume slider at `position` (0 to 100): the cube, which matches how
/// loudness is heard.
pub fn loudness(position: u8) -> f32 {
    (position.min(100) as f32 / 100.0).powi(3)
}
