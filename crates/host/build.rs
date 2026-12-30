// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tells the source whether this is a release.
//!
//! A release build refuses the hooks and debug checks that only a test build may have. `src/lib.rs`
//! does that check, with the `release_profile` setting made here.
//!
//! Where it fits:
//! - Run by Cargo before it compiles the engine's program.

/// Sets `release_profile` for a release.
fn main() {
    // The setting follows the name of the Cargo profile itself. src/lib.rs compares it with
    // `debug_assertions`, because any profile derived from `release` can turn those on.
    println!("cargo::rustc-check-cfg=cfg(release_profile)");
    println!("cargo::rerun-if-changed=build.rs");
    if std::env::var("PROFILE").as_deref() == Ok("release") {
        println!("cargo::rustc-cfg=release_profile");
    }
}
