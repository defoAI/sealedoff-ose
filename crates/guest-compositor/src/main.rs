// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Draws the windows of a Space's Linux apps into memory that the Mac shows (AP-1).
//!
//! The apps are Wayland clients. There is no screen and no graphics card in a Space: the compositor
//! writes finished pictures into the display memory, a virtual device whose memory the Mac's side
//! owns, and the Mac draws them in windows of its own. It runs as root, because the kernel lets
//! only root open that memory; `crates/guest-agent/src/main.rs` lists what else runs as root in a
//! Space, and why.
//!
//! How it works:
//! 1. An app draws into shared memory and commits its surface; the compositor copies the picture.
//! 2. It draws the app's whole window, with its layers and menus, into one of the two places that
//!    the window has in the display memory.
//! 3. It tells the host over vsock port 1025 which window changed, and in which of the two places.
//! 4. The host sends keys, the pointer, composed text and pastes on the same connection. The
//!    compositor passes them to the app whose window they name.
//!
//! The files:
//! - `compositor.rs`: the state, the main loop, and the Wayland protocols the apps speak.
//! - `compositor/drawing.rs`: a window's surfaces drawn as one picture.
//! - `compositor/input.rs`: every message from the host.
//! - `compositor/clipboard.rs`: the clipboard between the Space's apps and the host.
//! - `memory.rs`: the display memory, and which part of it is free.
//! - `pixels.rs`: pictures copied, cut, stretched and blended.
//! - `text_input.rs`: composed text for apps that speak Wayland's text-input protocol.
//! - `accents.rs`: dead keys put on their letters.
//! - `arriving.rs`: a paste put together from its parts.
//! - `typing_tests.rs`: tests of the whole compositor with an app and a host.
//!
//! Where it fits:
//! - The agent starts it before any app (`crates/guest-agent/src/init.rs`).
//! - On the Mac, `crates/desktop-macos` connects to it, and `crates/window-core` checks all that it
//!   says.

#[cfg(target_os = "linux")]
mod accents;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod arriving;
#[cfg(target_os = "linux")]
mod compositor;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod memory;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
mod pixels;
#[cfg(target_os = "linux")]
mod text_input;
#[cfg(all(test, target_os = "linux"))]
mod typing_tests;

/// Runs the compositor until the VM ends.
#[cfg(target_os = "linux")]
fn main() {
    compositor::main();
}

/// Refuses to run anywhere but in a Space. The crate builds on the Mac too, so that the tests of
/// its portable files run there.
#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("sealedoff-guest-compositor runs inside a Space (Linux)");
    std::process::exit(2);
}
