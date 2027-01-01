// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Carries one connection of a Space to GitHub, in a program of its own that can reach nothing else.
//!
//! The program reads what a Space sends and what a server answers, and it has the key to one project. So it
//! holds nothing else, and can open nothing: no file, no connection, no program.
//!
//! How it works:
//! 1. The engine has both connections open already, and calls [`carry`]. It starts `sealedoff-git` with the
//!    Space's connection as its input, GitHub's as its output, and a line to the engine as its errors.
//! 2. Over that line it sends the [`Order`]: the project, the key, and the certificates that macOS trusts.
//! 3. The program shuts itself in ([`shut_in`]) before it reads any of it, encrypts the connection to GitHub
//!    ([`tls`]) and lets `sealedoff-git-gate` do the rest. It answers how it ended, and ends.
//!
//! One program serves one connection. What a Space did to one is gone with it.
//!
//! Where it fits:
//! - `crates/git-gate` decides what passes. This crate has only what needs macOS or encryption.

#![cfg(target_os = "macos")]

pub mod roots;
pub use sealedoff_shut_in_macos as shut_in;
pub mod tls;

use sealedoff_git_gate::message::{Answer, Job};
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;
use zeroize::Zeroizing;

/// The longest message between the engine and the program. The certificates are most of it.
const MAX_MESSAGE: usize = 4 << 20;
/// How long the program may take to end once it has nothing more to say.
const END: Duration = Duration::from_secs(5);

/// What the engine sends to the program.
#[derive(Serialize, Deserialize)]
pub struct Order {
    pub job: Job,
    /// The certificates that GitHub's may come from, as [`roots::of_this_mac`] returns them.
    pub roots: Vec<Vec<u8>>,
}

/// Writes one message: its length, then itself.
pub fn send(to: &mut impl Write, what: &impl Serialize) -> io::Result<()> {
    let bytes = Zeroizing::new(serde_json::to_vec(what)?);
    let n = u32::try_from(bytes.len()).map_err(io::Error::other)?;
    to.write_all(&n.to_be_bytes())?;
    to.write_all(&bytes)?;
    to.flush()
}

/// Reads one message.
pub fn receive<T: for<'a> Deserialize<'a>>(from: &mut impl Read) -> io::Result<T> {
    let mut n = [0; 4];
    from.read_exact(&mut n)?;
    let n = u32::from_be_bytes(n) as usize;
    if n > MAX_MESSAGE {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut bytes = Zeroizing::new(vec![0; n]);
    from.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// Carries the request on `space` to `github` with the program at `program`, and returns how it ended.
/// Both are connected sockets, and how long either may be silent is set on them already. This waits until
/// the connection is done, so it must not run with a lock held.
pub fn carry(program: &Path, space: OwnedFd, github: OwnedFd, order: &Order) -> io::Result<Answer> {
    let (mut line, theirs) = UnixStream::pair()?;
    let mut child = Command::new(program)
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::from(space))
        .stdout(Stdio::from(github))
        .stderr(Stdio::from(OwnedFd::from(theirs)))
        .spawn()?;
    let answer = send(&mut line, order).and_then(|()| receive(&mut line));
    // It has nothing left to do. If it is still there after a moment, it is ended.
    let until = std::time::Instant::now() + END;
    while child.try_wait()?.is_none() {
        if answer.is_err() || std::time::Instant::now() > until {
            let _ = child.kill();
            child.wait()?;
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    answer
}
