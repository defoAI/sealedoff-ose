// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Opens the Mac's microphone for one Space, in a program of its own.
//!
//! macOS gives the right to the microphone to an app, not to a part of it. So a small app inside
//! SealedOff's, `sealedoff-listen`, is the only one with that right. It runs only while a Space
//! listens, and has a connection to that one Space.
//!
//! Where it fits:
//! - `host.rs` runs in SealedOff's app: it starts the listener, checks that it is the right
//!   program, and makes sure that it ends. The app gives a [`Host`] to the engine.
//! - `listen.rs` is the listener, and `bin/sealedoff-listen.rs` its `main`.
//! - `listen.m` has what needs Apple's frameworks: it starts the listener as an app, lists the
//!   microphones and records.
//! - This file has what both sides share: the functions of `listen.m`, and the bytes and times of
//!   their conversation.

#[cfg(target_os = "macos")]
mod host;
#[cfg(target_os = "macos")]
pub mod listen;
#[cfg(target_os = "macos")]
pub use host::{microphones, Host, Microphone};

/// The functions of `listen.m`.
#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::c_char;
    // Each function copies the strings it is given before it returns. The caller frees what
    // `so_microphones` returns. `so_listen` is called once, on the main thread, and calls back for
    // as long as the program runs.
    extern "C" {
        pub fn so_open_app(path: *const c_char, argument: *const c_char, language: *const c_char);
        pub fn so_microphones() -> *mut c_char;
        pub fn so_know_myself();
        pub fn so_listen(
            which: *const c_char,
            samples: extern "C" fn(*const i16, usize),
            say: extern "C" fn(u8),
        ) -> !;
    }
}

/// How often SealedOff tells the listener that it still runs. The listener ends if it is told
/// nothing for as long as [`LEASE`].
#[cfg(target_os = "macos")]
const BEAT: std::time::Duration = std::time::Duration::from_millis(250);
/// The longest that the listener goes on without a sign of SealedOff.
#[cfg(target_os = "macos")]
const LEASE: std::time::Duration = std::time::Duration::from_secs(1);
/// What the listener tells SealedOff, one byte each time. `listen.m` has the same numbers, and one
/// more: 4 means that the microphone could not be opened, or stopped. SealedOff takes any number
/// that is not here for that.
#[cfg(target_os = "macos")]
mod says {
    /// The microphone is open.
    pub const OPEN: u8 = 1;
    /// The user, or macOS itself, does not allow the microphone.
    pub const REFUSED: u8 = 2;
    /// The microphone was unplugged, or does not exist.
    pub const GONE: u8 = 3;
    /// The listener's first message: it has checked that SealedOff started it.
    pub const READY: u8 = 5;
}
/// The longest id of a microphone, in bytes.
#[cfg(target_os = "macos")]
const MAX_ID: usize = 1024;
