// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The Files program, which shows the home of a Space in a window.
//!
//! `sealedoff-guest-files [--at <folder>] [--select <name>]`, installed in the Space's image as
//! `/usr/libexec/sealedoff/files`. It runs on Linux only; elsewhere it prints that and ends.
//!
//! Where it fits:
//! - Started by the agent, without arguments or with a folder and a file to show
//!   (`crates/guest-agent/src/files.rs`).
//! - `shell.rs` is the window's connection to Wayland, and `keymap.rs` tells it what a key types.
//!   Everything else is in the library, `lib.rs`.

#[cfg(target_os = "linux")]
mod keymap;
#[cfg(target_os = "linux")]
mod shell;

/// Runs the window until it is closed.
#[cfg(target_os = "linux")]
fn main() {
    shell::main();
}

/// Says that Files runs only inside a Space, and fails.
#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("sealedoff-guest-files runs only inside a Space");
    std::process::exit(2);
}
