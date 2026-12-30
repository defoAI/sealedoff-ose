// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Starts SealedOff's engine.
//!
//! Everything else is in the library beside this file, so that its tests can use it too.
//!
//! Where it fits:
//! - This is the program inside `SealedOff Engine.app`; `lib.rs` has what it runs.

/// Hands over to the library, which runs until SealedOff is quit.
fn main() {
    sealedoff_host::run()
}
