// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Compiles this crate's Objective-C files into one library, and links the frameworks they need.
//!
//! Where it fits:
//! - Cargo runs it before it compiles the crate. On another system than macOS it does nothing.
//! - The functions in these files are called by the Rust files beside them in `src`.

/// The files to compile, each `src/<name>.m`. `quiet.m` is added below for a build with the
/// self-tests' hooks.
const FILES: [&str; 19] = [
    "alerts",
    "alwayson",
    "card",
    "clipboard",
    "devices",
    "files",
    "front",
    "lockwatch",
    "notify",
    "panel",
    "question",
    "run",
    "guard",
    "secret",
    "services",
    "statusicon",
    "typing",
    "windowapp",
    "windowhost",
];

/// Apple's frameworks, each with the files that need it.
const FRAMEWORKS: [&str; 16] = [
    "AccessoryAccess",        // devices
    "AppKit",                 // nearly all
    "Carbon",                 // typing, windowhost: the keyboard's layout
    "CoreGraphics",           // files, alwayson, windowhost
    "CoreText",               // files: the recovery key's page
    "DiskArbitration",        // devices, files
    "Foundation",             // all
    "IOKit",                  // alwayson, devices, lockwatch
    "IOUSBHost",              // devices
    "Metal",                  // windowhost, windowapp
    "PDFKit",                 // files
    "QuartzCore",             // windowhost
    "Security",               // devices: this app's own entitlements
    "ServiceManagement",      // alwayson: the login item
    "UniformTypeIdentifiers", // files
    "UserNotifications",      // notify
];

/// Compiles and links everything, when the target is macOS.
fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let mut files = FILES.to_vec();
    let mut build = cc::Build::new();
    // The self-tests' hooks exist only in a build with the feature `self-test`.
    if std::env::var_os("CARGO_FEATURE_SELF_TEST").is_some() {
        build.define("SO_SELF_TEST", None);
        files.push("quiet");
    }
    println!("cargo:rerun-if-changed=src/cardview.h");
    println!("cargo:rerun-if-changed=src/guestview.h");
    println!("cargo:rerun-if-changed=src/quiet.h");
    println!("cargo:rerun-if-changed=src/guard.h");
    for name in files {
        let file = format!("src/{name}.m");
        println!("cargo:rerun-if-changed={file}");
        build.file(file);
    }
    // The oldest version the app runs on (its `minimumSystemVersion`): AccessoryAccess first
    // appears in macOS 27. So no file has to check which version it runs on.
    build
        .flag("-fobjc-arc")
        .flag("-fmodules")
        .flag("-mmacosx-version-min=27.0")
        .compile("sealedoff_platform_macos");
    for f in FRAMEWORKS {
        println!("cargo:rustc-link-lib=framework={f}");
    }
}
