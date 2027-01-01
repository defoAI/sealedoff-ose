// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The program `sealedoff-net`: carries the network of one Space, and can do nothing else.
//!
//! How it works:
//! 1. It gives up every right that macOS lets it give up. If that fails, it ends, and the Space has
//!    no internet.
//! 2. It serves the Space over the three sockets that it was started with, until the engine closes
//!    them. It says nothing anywhere else, a crash included.
//!
//! Where it fits: the engine starts one for each Space without appliances
//! (`crates/net-keeper/src/apart.rs`). `tests/shut_in.rs` shows what is left to somebody who has
//! taken it over.

#[cfg(target_os = "macos")]
fn main() {
    use sealedoff_net_keeper::{serve, Ends};
    use std::os::fd::{FromRawFd, OwnedFd};

    std::panic::set_hook(Box::new(|_| ()));
    if !sealedoff_shut_in_macos::shut_in() {
        std::process::exit(1);
    }
    // SAFETY: the engine starts this program with a socket in each of these three places. Nothing
    // else here uses them, and each is taken once.
    let own = |fd| unsafe { OwnedFd::from_raw_fd(fd) };
    let ends = Ends {
        frames: own(0),
        asks: own(1),
        line: own(2),
    };
    std::process::exit(i32::from(serve(ends).is_err()));
}

#[cfg(not(target_os = "macos"))]
fn main() {}
