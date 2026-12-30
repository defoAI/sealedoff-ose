// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Starts `sealedoff-ask`, the program with which an assistant on this Mac works SealedOff.
//!
//! The tool is for macOS alone, because it asks macOS which program answers at SealedOff's socket.
//! On other systems it compiles to a program that only says so.
//!
//! Where it fits:
//! - Started by an assistant, or by the user in a shell. All its work is in the folder `tool/`.
//! - The app's end of the connection is `crates/host/src/control/`.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#![cfg_attr(test, allow(clippy::unwrap_used))]
// A refusal is large because it carries its sentences. One is made at most a few times in a run, so
// its size costs nothing.
#![allow(clippy::result_large_err)]

#[cfg(target_os = "macos")]
mod tool;

/// Runs the tool, or says that it needs macOS.
fn main() {
    #[cfg(target_os = "macos")]
    tool::main();
    #[cfg(not(target_os = "macos"))]
    eprintln!("sealedoff-ask runs on macOS only");
}
