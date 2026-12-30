// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tells the linker where libxkbcommon is, when the compositor is built for Linux.
//!
//! Smithay's keyboard code links to that C library. The compositor is one static program, so it
//! takes the static library from Alpine's package.
//!
//! Where it fits:
//! - `scripts/build-guest-kernel.sh` puts the package in `.cache/alpine-pkgs`.

/// Adds the library's folder to the linker's search path. Does nothing for a build on the Mac.
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        // The variable is read when this script runs, not when it is compiled (`env!`): a checkout
        // that was moved would otherwise go on searching its old folder.
        let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
        let dir = std::path::Path::new(&manifest)
            .join("../../.cache/alpine-pkgs/libxkbcommon-static/usr/lib");
        println!("cargo:rustc-link-search=native={}", dir.display());
        println!("cargo:rerun-if-changed={}", dir.display());
    }
}
