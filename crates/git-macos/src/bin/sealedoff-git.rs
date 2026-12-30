// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! `sealedoff-git`: carries one connection of a Space to GitHub, and then ends.
//!
//! How it works:
//! 1. It shuts itself in, before it reads anything.
//! 2. It gets its order from the engine: the project, the key, and whom to trust.
//! 3. It carries the one request, says how that ended, and ends.
//!
//! Where it fits: only the engine starts it (`sealedoff_git_macos::carry`). Started by hand it has no order,
//! and ends.

#[cfg(target_os = "macos")]
fn main() {
    use sealedoff_git_gate::gate;
    use sealedoff_git_macos::{receive, send, shut_in, tls, Order};
    use std::fs::File;
    use std::os::fd::{FromRawFd, OwnedFd};

    // Its errors are the line to the engine, so a panic must not write to them.
    std::panic::set_hook(Box::new(|_| ()));
    if !shut_in::shut_in() {
        std::process::exit(1);
    }
    // SAFETY: the engine starts this program with a socket at each of the three, and nothing else here uses
    // them.
    let own = |fd| File::from(unsafe { OwnedFd::from_raw_fd(fd) });
    let (space, github, mut engine) = (own(0), own(1), own(2));
    let Ok(order) = receive::<Order>(&mut engine) else {
        std::process::exit(1);
    };
    let answer = gate::carry(space, || tls::to_github(github, &order.roots), &order.job);
    let sent = send(&mut engine, &answer);
    std::process::exit(i32::from(sent.is_err()));
}

#[cfg(not(target_os = "macos"))]
fn main() {}
