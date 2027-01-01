// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Wakes a loop that sleeps in `poll` when another thread has something for it.
//!
//! Where it fits:
//! - A broker has one for the changes in its `PolicySwitch`, and each link of the engine for its
//!   commands (`crates/engine/src/net.rs`).

use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::sync::Arc;

/// The loop's end. Its descriptor is ready to read once the bell was rung.
pub struct Bell(UnixStream);

/// The end for other threads.
#[derive(Clone)]
pub struct Ringer(Arc<UnixStream>);

impl Bell {
    /// Makes a bell. If it fails, a loop has to look by itself from time to time.
    pub fn new() -> std::io::Result<(Bell, Ringer)> {
        let (a, b) = UnixStream::pair()?;
        a.set_nonblocking(true)?;
        b.set_nonblocking(true)?;
        Ok((Bell(a), Ringer(Arc::new(b))))
    }

    /// Returns the descriptor to wait for.
    pub fn fd(&self) -> i32 {
        self.0.as_raw_fd()
    }

    /// Makes it silent again. This has to come before looking at what there is to do: what is asked for
    /// afterwards rings again.
    pub fn hush(&mut self) {
        while matches!(self.0.read(&mut [0; 64]), Ok(1..)) {}
    }
}

impl Ringer {
    /// Ends the loop's sleep. If there is no room, it was rung before and not heard yet.
    pub fn ring(&self) {
        let _ = (&*self.0).write(&[1]);
    }
}
