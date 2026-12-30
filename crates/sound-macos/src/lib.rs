// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Plays the sound of Spaces on the Mac, each in a process of its own.
//!
//! A Space's sound is data from a virtual machine that is not trusted. So it is played by a small
//! process in a sandbox, which holds the samples of one Space and no secret.
//!
//! Where it fits:
//! - The app gives a [`PlayHost`] to the engine, which uses it for each Space that has a sound
//!   card.
//! - `host.rs` runs in the app: it starts the process, and tells it the volume and the output.
//! - `play.rs` is that process, `bin/sealedoff-play.rs` its `main`.
//! - `device.rs` finds out which output the Mac uses, for the app and for the process.
//! - `output.rs` plays samples on one output.
//! - Streams, volume and resampling, which need no Mac, are in the crate `sound`.

#[cfg(target_os = "macos")]
pub mod device;
#[cfg(target_os = "macos")]
mod host;
#[cfg(target_os = "macos")]
mod output;
#[cfg(target_os = "macos")]
pub mod play;
#[cfg(target_os = "macos")]
pub use host::PlayHost;
