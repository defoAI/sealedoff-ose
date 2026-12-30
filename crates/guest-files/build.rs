// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Writes the words of Files, in every language, into the program.
//!
//! The Space's image carries only the lines that `keys.txt` names, not all of SealedOff's words.
//!
//! How it works:
//! 1. The lines whose keys begin as `keys.txt` says are picked from the tables of `crates/words`.
//! 2. They are written as Rust source to `tables.rs` in the build folder.
//! 3. For Linux, the linker is told where Alpine's static libxkbcommon is.
//!
//! Where it fits:
//! - `src/language.rs` includes `tables.rs`.
//! - `crates/guest-compositor/build.rs` links the same libxkbcommon.

use std::fmt::Write;

/// Writes `tables.rs` and prints Cargo's instructions.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=keys.txt");
    // Which lines are wanted: a key, or how a group of keys begins, on each line of the file.
    let keys = std::fs::read_to_string("keys.txt").expect("keys.txt");
    let starts: Vec<&str> = keys
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .collect();
    let parts = || sealedoff_words::parts(|k| starts.iter().any(|s| k.starts_with(s)));
    // The languages that may be shown; the others are drafts.
    let offered: Vec<&str> = parts()
        .iter()
        .map(|p| p.tag)
        .filter(|t| sealedoff_words::offered(t))
        .collect();
    // Two constants: the tags of those languages, and one table for each language, English first.
    let mut out =
        format!("/// Those its reviewers have read.\npub const OFFERED: &[&str] = &{offered:?};\n");
    out.push_str("pub const TABLES: &[Table] = &[\n");
    for p in parts() {
        let lines: Vec<(&String, &String)> = p.lines.iter().collect();
        writeln!(out, "({:?}, {}, &{lines:?}),", p.tag, p.rtl).unwrap();
    }
    out.push_str("];\n");
    let to = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("tables.rs");
    std::fs::write(to, out).expect("tables.rs");
    // `src/keymap.rs` needs libxkbcommon, which `scripts/build-guest-kernel.sh` downloads.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR");
        let dir = std::path::Path::new(&manifest)
            .join("../../.cache/alpine-pkgs/libxkbcommon-static/usr/lib");
        println!("cargo:rustc-link-search=native={}", dir.display());
        println!("cargo:rerun-if-changed={}", dir.display());
    }
}
