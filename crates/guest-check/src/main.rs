// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Starts the check app, the test window whose keys the library's description lists.
//!
//! It is a static program. An image has it only when it was built with
//! `scripts/build-space-image.sh --checks`, as `/usr/libexec/sealedoff/probe-client`. Its id,
//! `dev.sealedoff.probe-client`, is in the records of Spaces made for tests, so it stays as it is.
//!
//! Where it fits:
//! - A test on the Mac has the Space's agent start it, like any other app.
//! - `client.rs` is its window, and `tone.rs` its sound.

#[cfg(target_os = "linux")]
mod client;
#[cfg(target_os = "linux")]
mod tone;

/// Opens the window, and runs until the program is ended from outside.
#[cfg(target_os = "linux")]
fn main() {
    client::main();
}

/// Refuses to run anywhere but in a Space.
#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("sealedoff-guest-check runs only inside a Space");
    std::process::exit(2);
}
