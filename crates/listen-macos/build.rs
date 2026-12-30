// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Compiles `listen.m`, the Objective-C half of this crate, and links the Mac's frameworks it uses.
//!
//! Where it fits:
//! - Cargo runs this before it builds the crate. On any other system there is nothing to build.

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    println!("cargo:rerun-if-changed=src/listen.m");
    cc::Build::new()
        .file("src/listen.m")
        .flag("-fobjc-arc")
        .flag("-fmodules")
        .compile("sealedoff_listen");
    for f in ["AVFoundation", "CoreMedia", "AppKit"] {
        println!("cargo:rustc-link-lib=framework={f}");
    }
}
