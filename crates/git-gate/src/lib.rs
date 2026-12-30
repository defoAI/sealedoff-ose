// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Lets Git in a Space fetch and push one project on GitHub, without the Space ever having the key.
//!
//! Git in the Space talks plain HTTP to an address that only the engine's network answers. This crate
//! reads such a request, and writes a new one to GitHub that has the key in it. Whatever runs in the
//! Space is taken to be hostile: nothing it sent is passed on as it was, but for the data of Git itself.
//!
//! How it works:
//! 1. [`request`] takes the request apart. Only four exist: the two that ask, a fetch and a push, each
//!    for the one project ([`Repo`]). The engine names the project; the request is only compared with it.
//! 2. For a push, [`commands`] reads which branches are to change. Deleting one is refused.
//! 3. [`gate`] writes the request to GitHub anew, with the key, and hands back only the body of a good
//!    answer of the right kind.
//! 4. [`message`] is what the engine and the program around this crate say to each other.
//!
//! Where it fits:
//! - `crates/git-macos` is the program: it makes the encrypted connection and shuts itself in.
//! - The connections come from the engine. This crate opens none, and reads and writes no file.

#![forbid(unsafe_code)]

pub mod body;
pub mod commands;
pub mod gate;
pub mod head;
pub mod message;
pub mod request;

pub use message::{Key, Repo};
