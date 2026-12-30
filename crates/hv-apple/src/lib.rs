// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs the VMs of Spaces on Apple's Virtualization.framework.
//!
//! This is the Mac's implementation of the `Hypervisor` and `Vm` traits. It never holds a Space's
//! key: a disk is a socket on which the engine serves blocks it has already decrypted. No guest
//! packet reaches the Mac's network from here either (NW-2): the network device is one end of a
//! socket pair whose other end goes to the engine's network broker.
//!
//! The files beside this one:
//! - `apple.rs`: makes a VM from its spec, and starts, stops and connects to it.
//! - `mac.m`: what only a macOS guest needs, which is its identity, its install and its window.
//! - `shm.m`: the memory a Linux guest draws its windows in, as a device.
//! - `sound.rs` and `sound.m`: the sound card of a Linux Space.
//! - `usb.m`: the USB controller for a device that the user gives to a Space.
//! - `ffi.h`: every C function between the Rust and the Objective-C files.
//! - `sandbox.rs`: the sandbox that the VM's process enters before it makes the VM.
//! - `bin/sealedoff-vmm.rs`: the program that runs one VM with all of this.
//!
//! Where it fits:
//! - The app starts `sealedoff-vmm` once for each VM, through `crates/hypervisor/src/process`.
//! - The developer's CLI does the same, or uses [`AppleHypervisor`] in its own process.

#[cfg(target_os = "macos")]
mod apple;
#[cfg(target_os = "macos")]
pub mod sandbox;
#[cfg(target_os = "macos")]
mod sound;
#[cfg(target_os = "macos")]
pub use apple::{init_app, run_app, AppleHypervisor};

#[cfg(all(test, target_os = "macos"))]
mod tests {
    /// Returns each function in `text` whose name begins with `so_`, with its number of arguments.
    /// `is` gets the part of the line before the name, and tells a declaration from a call.
    fn declared(text: &str, is: fn(&str) -> bool) -> std::collections::BTreeMap<String, usize> {
        let mut out = std::collections::BTreeMap::new();
        for (at, _) in text.match_indices("so_") {
            let line = &text[text[..at].rfind('\n').map_or(0, |i| i + 1)..at];
            let rest = &text[at..];
            let Some((name, rest)) = rest.split_once('(') else {
                continue;
            };
            if !is(line) || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                continue;
            }
            let end = rest.find([';', '{']).unwrap();
            let args = rest[..end].trim_end();
            let args = &args[..args.rfind(')').unwrap()];
            let args = args
                .replace("(NSError *)", "")
                .replace("Fn(*mut NSError)", "");
            let count = match args.trim() {
                "" | "void" => 0,
                a => a.trim_end_matches(',').split(',').count(),
            };
            out.insert(name.to_string(), count);
        }
        out
    }

    /// The declarations in `ffi.h` and those in the Rust files are written by hand. A function that
    /// is missing on one side, or has another number of arguments there, would otherwise only show
    /// as memory read wrongly.
    #[test]
    fn rust_and_objective_c_declare_the_same_functions() {
        let c = declared(include_str!("ffi.h"), |line| {
            !line.starts_with([' ', '/']) && !line.is_empty()
        });
        let rust = [include_str!("apple.rs"), include_str!("sound.rs")].join("\n");
        let rust = declared(&rust, |line| line.ends_with("fn "));
        assert_eq!(c, rust);
        assert!(c.len() > 30, "{}", c.len());
    }
}
