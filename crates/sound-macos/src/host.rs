// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Starts a `sealedoff-play` process for each Space with a sound card, and tells it how loud to
//! play.
//!
//! The process gets two sockets: a control socket, on which it is told the volume and the permitted
//! output, and the link, on which the Space's samples arrive.
//!
//! Where it fits:
//! - The engine calls this through the trait `SoundHost`; it runs in the app.
//! - The process itself is in `play.rs`.

use sealedoff_hypervisor::process::{private_command, send_fd};
use sealedoff_hypervisor::{Loudness, PlatformError, Player, SoundHost};
use std::io::Write;
use std::os::fd::{AsRawFd, IntoRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

/// How long the process has to fade out and end by itself, before it is killed.
const TIME_TO_END: Duration = Duration::from_millis(300);

/// Starts players. `program` is the path of `sealedoff-play`.
pub struct PlayHost {
    pub program: PathBuf,
}

impl SoundHost for PlayHost {
    fn play(&self, link: OwnedFd, loud: Loudness) -> Result<Box<dyn Player>, PlatformError> {
        let failed = |e: std::io::Error| PlatformError::Backend(format!("sealedoff-play: {e}"));
        let (ours, theirs) = UnixStream::pair().map_err(failed)?;
        let theirs = theirs.into_raw_fd();
        let child = private_command(&self.program, &[], theirs)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .spawn();
        // SAFETY: this process owns the descriptor since `into_raw_fd`, and the child has a copy of
        // its own.
        unsafe { libc::close(theirs) };
        let child = child.map_err(failed)?;
        // Only ten bytes are written at a time, so the socket does not fill up. If it ever did, the
        // write must fail and not wait.
        ours.set_nonblocking(true).map_err(failed)?;
        let mut p = Playing {
            child: Some(child),
            sock: ours,
            link,
        };
        send_fd(&p.sock, p.link.as_raw_fd()).map_err(failed)?;
        p.set(loud);
        Ok(Box::new(p))
    }
}

/// The length of a message on the control socket. Each message says everything: whether the sound
/// is on, the volume, and the permitted output.
pub(crate) const TOLD_BYTES: usize = 10;

/// Encodes `l` as a message for the control socket.
fn told(l: Loudness) -> [u8; TOLD_BYTES] {
    let mut b = [0; TOLD_BYTES];
    b[0] = l.on as u8;
    b[1] = l.volume.min(100);
    b[2..].copy_from_slice(&l.output.to_le_bytes());
    b
}

/// A running player. Dropping it lets the process fade out and end.
struct Playing {
    child: Option<Child>,
    sock: UnixStream,
    /// The link is kept open here too. While a file descriptor is on its way to another process,
    /// macOS empties its socket if nobody else holds it, and a player that is still starting would
    /// find its link closed.
    link: OwnedFd,
}

impl Player for Playing {
    fn set(&mut self, loud: Loudness) {
        let said = self.sock.write_all(&told(loud));
        // The process does not read what it is told. It is killed, so that it can't go on playing
        // something that was turned off.
        if said.is_err() {
            if let Some(c) = &mut self.child {
                let _ = c.kill();
            }
        }
    }

    fn alive(&mut self) -> bool {
        self.child
            .as_mut()
            .is_some_and(|c| matches!(c.try_wait(), Ok(None)))
    }
}

impl Drop for Playing {
    fn drop(&mut self) {
        let _ = self.sock.shutdown(std::net::Shutdown::Both);
        let Some(mut child) = self.child.take() else {
            return;
        };
        // The caller may hold the engine's lock, so another thread waits for the end.
        std::thread::spawn(move || {
            let until = Instant::now() + TIME_TO_END;
            while Instant::now() < until {
                if !matches!(child.try_wait(), Ok(None)) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            let _ = child.kill();
            let _ = child.wait();
        });
    }
}
