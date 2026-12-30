// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs one VM in a process of its own (VM-1): the program `sealedoff-vmm`.
//!
//! The process holds no key, and enters a sandbox before it makes the VM. A guest that escaped from
//! its VM would therefore be in a process that reaches little more than that Space's own files. The
//! program must be signed with the virtualization entitlement.
//!
//! How it works:
//! 1. `sealedoff-vmm <log-dir>` runs a Linux VM. It takes its orders from the engine on file
//!    descriptor 3, and ends when the engine closes that socket.
//! 2. `sealedoff-vmm <log-dir> --mac` runs a macOS VM. The main thread belongs to AppKit, for the
//!    VM's window, and a second thread takes the orders.
//! 3. `sealedoff-vmm --latest-macos` prints the newest macOS this Mac can run, as JSON. It makes no
//!    VM, and asks Apple's catalog outside any sandbox.
//!
//! Where it fits:
//! - Started by `ProcessHypervisor` in `crates/hypervisor/src/process`, as the engine's own user:
//!   in the app, that is the signed-in user. An engine that runs as root (the developer's CLI)
//!   gives the process a user of its own if the Space has one.
//! - The orders are carried out by `serve_with` in `crates/hypervisor/src/process/serve.rs`, on the
//!   VM that `apple.rs` makes. The sandbox is in `sandbox.rs`.

/// Reads the arguments and runs one of the three modes. Does nothing on other systems than macOS.
fn main() {
    #[cfg(target_os = "macos")]
    {
        use sealedoff_hypervisor::process::{LATEST_MACOS_ARG, MAC_ARG};
        use sealedoff_hypervisor::Hypervisor;
        let args: Vec<String> = std::env::args().skip(1).collect();
        // Mode 3: look up the newest macOS, print it and end.
        if args.iter().any(|a| a == LATEST_MACOS_ARG) {
            let backend = sealedoff_hv_apple::AppleHypervisor {
                log_dir: "/tmp".into(),
            };
            match backend.mac_restore_image() {
                Ok(image) => println!("{}", serde_json::to_string(&image).unwrap_or_default()),
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            }
            return;
        }
        // Modes 1 and 2: run a VM. The first argument that is no option is the log folder.
        let mac = args.iter().any(|a| a == MAC_ARG);
        let log_dir = std::path::PathBuf::from(
            args.iter()
                .find(|a| !a.starts_with("--"))
                .cloned()
                .unwrap_or_else(|| "/tmp".into()),
        );
        if !mac {
            serve(log_dir);
            return;
        }
        // For a macOS guest, AppKit connects to the window server now, because the sandbox would
        // refuse it later. The process ends when the second thread is done with the engine's
        // orders.
        sealedoff_hv_apple::init_app();
        std::thread::spawn(move || {
            serve(log_dir);
            std::process::exit(0);
        });
        sealedoff_hv_apple::run_app();
    }
}

/// Carries out the engine's orders until the engine closes the control socket. Ends the process
/// with an error if the socket fails.
#[cfg(target_os = "macos")]
fn serve(log_dir: std::path::PathBuf) {
    let backend = sealedoff_hv_apple::AppleHypervisor {
        log_dir: log_dir.clone(),
    };
    // Called with the VM's spec just before the VM is made. The console log is created first:
    // inside the sandbox its folder can no longer be made.
    let confine = move |spec: &sealedoff_hypervisor::VmSpec| {
        let _ = std::fs::create_dir_all(&log_dir);
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(sealedoff_hv_apple::sandbox::console(&log_dir, &spec.space));
        sealedoff_hv_apple::sandbox::enter(&sealedoff_hv_apple::sandbox::profile(spec, &log_dir))
    };
    // SAFETY: the engine starts this program with its control socket on that file descriptor, and
    // nothing else in the process uses it.
    if let Err(e) = unsafe { sealedoff_hypervisor::process::serve_with(&backend, &confine) } {
        eprintln!("sealedoff-vmm: {e}");
        std::process::exit(1);
    }
}
