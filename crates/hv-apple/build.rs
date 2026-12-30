// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Compiles the Objective-C files of this crate and links Apple's frameworks.
//!
//! The Rust bindings to Virtualization.framework lack the classes that are new in macOS 27 (custom
//! virtio devices and USB passthrough), and a Mac guest's window is AppKit. Those parts are written
//! in Objective-C.
//!
//! Where it fits:
//! - Cargo runs this before it compiles the crate. On any other system than macOS it does nothing.
//! - `src/lib.rs` says what each of the `.m` files does.

/// Builds one static library for each `.m` file, for macOS 27 or later.
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    println!("cargo:rerun-if-changed=src/ffi.h");
    for name in ["shm", "mac", "sound", "usb"] {
        let file = format!("src/{name}.m");
        println!("cargo:rerun-if-changed={file}");
        cc::Build::new()
            .file(file)
            .flag("-fobjc-arc")
            .flag("-fmodules")
            .flag("-mmacosx-version-min=27.0")
            .compile(&format!("sealedoff_{name}"));
    }
    for f in [
        "Virtualization",
        "Foundation",
        "AppKit",
        "QuartzCore",
        "AccessoryAccess",
    ] {
        println!("cargo:rustc-link-lib=framework={f}");
    }
}
