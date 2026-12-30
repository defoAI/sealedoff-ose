// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks what the protocol promises: every message arrives as it was sent, and every limit holds
//! when a message is made and again when it is read.
//!
//! The files:
//! - `samples.rs`: one of each message, for the other files.
//! - `frames.rs`: frames, the numbers of the messages, and input that is broken.
//! - `pace.rs`: how many messages a second a guest may send.
//! - `windows.rs`, `files.rs`, `apps.rs`, `spaces.rs`: the limits of the messages, by subject.
//!
//! Where it fits:
//! - The code is in `src`; the tests of names are in `../names.rs`.

mod apps;
mod files;
mod frames;
mod pace;
mod samples;
mod spaces;
mod windows;
