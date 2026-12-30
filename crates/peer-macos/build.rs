// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Compiles `peer.m`, the Objective-C half of this crate, and links the Mac's frameworks it uses.
//!
//! Where it fits:
//! - Cargo runs this before it builds the crate. On any other system there is nothing to build.

fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    println!("cargo:rerun-if-changed=src/peer.m");
    cc::Build::new()
        .file("src/peer.m")
        .flag("-fobjc-arc")
        .flag("-fmodules")
        .compile("sealedoff_peer");
    for f in ["Foundation", "Security"] {
        println!("cargo:rustc-link-lib=framework={f}");
    }
    println!("cargo:rustc-link-lib=bsm");
}
