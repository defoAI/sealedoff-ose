// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Links the Mac's audio frameworks into `sealedoff-play` and the rest of this crate.
//!
//! Where it fits:
//! - Cargo runs this before it builds the crate. On any other system there is nothing to link.

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        println!("cargo:rustc-link-lib=framework=AudioToolbox");
        println!("cargo:rustc-link-lib=framework=CoreAudio");
    }
}
