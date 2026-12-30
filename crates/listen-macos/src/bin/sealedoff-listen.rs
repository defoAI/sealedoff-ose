// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The program `sealedoff-listen`, which hears the microphone for one Space.
//!
//! Where it fits:
//! - SealedOff starts it as an app of its own, through `host.rs`, after the user has said yes.
//! - Everything it does is in `listen.rs`.

fn main() {
    #[cfg(target_os = "macos")]
    sealedoff_listen_macos::listen::main();
}
