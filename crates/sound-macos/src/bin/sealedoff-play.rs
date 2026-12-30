// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The program `sealedoff-play`, which plays the sound of one Space.
//!
//! Where it fits:
//! - The engine starts it through `host.rs`, with a control socket as file descriptor 3.
//! - Everything it does is in `play.rs`.

fn main() {
    #[cfg(target_os = "macos")]
    sealedoff_sound_macos::play::main();
}
