// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs `sealedoff-window`, the process that shows the windows of one app in one Space.
//!
//! To the Mac it is an app of its own, with its own place in the Dock.
//!
//! Where it fits:
//! - SealedOff starts it (`src/apps/process.rs`). All it does is in `src/helper.rs`.

fn main() {
    #[cfg(target_os = "macos")]
    sealedoff_platform_macos::helper::main();
}
