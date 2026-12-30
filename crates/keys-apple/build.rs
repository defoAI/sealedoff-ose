// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Compiles `src/se.swift` into a static library and links it, with the Swift runtime of macOS.
//!
//! Where it fits:
//! - Cargo runs this before it compiles the crate. On any other system than macOS it does nothing.
//! - CryptoKit has no Objective-C interface, which is why this part is Swift.

use std::path::Path;
use std::process::Command;

/// Compiles the library, then tells the linker where it and the Swift libraries are.
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    println!("cargo:rerun-if-changed=src/se.swift");
    let out = std::env::var("OUT_DIR").unwrap();
    let status = Command::new("xcrun")
        .args([
            "swiftc",
            "-parse-as-library",
            "-static",
            "-emit-library",
            "-O",
            "-module-name",
            "SOSecureEnclave",
            "-target",
            "arm64-apple-macos27.0",
            "src/se.swift",
            "-o",
        ])
        .arg(format!("{out}/libsose.a"))
        .status()
        .expect("xcrun swiftc");
    assert!(status.success(), "swiftc failed");
    println!("cargo:rustc-link-search=native={out}");
    println!("cargo:rustc-link-lib=static=sose");
    // The compiler brings some Swift libraries of its own. They lie beside it, in whichever
    // toolchain is selected.
    let found = Command::new("xcrun")
        .args(["--find", "swiftc"])
        .output()
        .expect("xcrun");
    let swiftc = String::from_utf8(found.stdout).expect("a path");
    let usr = Path::new(swiftc.trim()).parent().and_then(Path::parent);
    let libs = usr.expect("swiftc in a toolchain").join("lib/swift/macosx");
    println!("cargo:rustc-link-search=native={}", libs.display());
    println!("cargo:rustc-link-search=native=/usr/lib/swift");
    for f in ["CryptoKit", "LocalAuthentication", "Security", "Foundation"] {
        println!("cargo:rustc-link-lib=framework={f}");
    }
}
