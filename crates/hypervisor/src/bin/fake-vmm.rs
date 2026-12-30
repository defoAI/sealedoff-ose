// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs a VMM process around the fake backend, to test that each VM runs in a process of its own
//! (VM-1).
//!
//! It speaks the same control protocol as the real `sealedoff-vmm`. Its arguments make it misbehave
//! in the ways the engine must cope with:
//! - `--fds-to <file>` first writes the numbers of the file descriptors the process was started
//!   with, one a line.
//! - `--hang-stop` makes a VM that never stops.
//! - `--mute` answers the request that makes the VM, and then nothing more.
//!
//! Where it fits:
//! - Started by `tests/process.rs` in this crate. It is built only with the feature `fake`.
//! - The fake backend is in `../fake.rs`, and the serving in `../process/serve.rs`.

/// Reads the arguments, then serves the engine until it closes the control socket.
fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(i) = args.iter().position(|a| a == "--fds-to") {
        // List the open file descriptors before anything else is opened.
        let open: Vec<String> = (0..4096)
            // SAFETY: `fcntl` takes only numbers; for a closed fd it returns an error, which is the
            // answer wanted.
            .filter(|&fd| unsafe { libc::fcntl(fd, libc::F_GETFD) } >= 0)
            .map(|fd| fd.to_string())
            .collect();
        std::fs::write(&args[i + 1], open.join("\n")).expect("write the fd list");
    }
    let backend = sealedoff_hypervisor::fake::FakeHypervisor::default();
    // The VM never stops, as with a VMM that hangs.
    if args.iter().any(|a| a == "--hang-stop") {
        backend.hang.lock().unwrap().push("work".into());
    }
    // The process answers the first request, which makes the VM, and nothing after it.
    if args.iter().any(|a| a == "--mute") {
        use std::io::{Read, Write};
        use std::os::fd::FromRawFd;
        // SAFETY: the engine started this process with its control socket on fd 3, and nothing else
        // here uses that fd.
        let mut s = unsafe { std::os::unix::net::UnixStream::from_raw_fd(3) };
        let mut b = [0u8; 65536];
        let _ = s.read(&mut b);
        let _ = s.write_all(b"{\"ok\":true}\n");
        loop {
            std::thread::sleep(std::time::Duration::from_secs(60));
        }
    }
    // SAFETY: as above; the branch above never gets here, so this is the only use of that fd.
    if let Err(e) = unsafe { sealedoff_hypervisor::process::serve(&backend) } {
        eprintln!("sealedoff-fake-vmm: {e}");
        std::process::exit(1);
    }
}
