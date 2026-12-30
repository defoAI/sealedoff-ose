// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Copies what this process and its children print to stderr into the log.
//!
//! A pipe takes the place of file descriptor 2, so output that never goes through the log (a
//! library's, a child process's) is caught as well. What comes out of the pipe goes unchanged to
//! the terminal and line by line into the file.
//!
//! Where it fits:
//! - `mod.rs` calls [`capture`] when the log starts, and runs [`read_stderr`] on a thread of its
//!   own.

use super::{enabled, write_file, LOG};
use crate::Level;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::Ordering;

/// Puts a pipe in the place of stderr. Returns the terminal that was there and the pipe's reading
/// end.
pub(super) fn capture() -> std::io::Result<(File, OwnedFd)> {
    let bad = std::io::Error::last_os_error;
    // SAFETY: `fcntl`, `dup2` and `close` take numbers, and `pipe` has room for the two fds it
    // writes. Each fd is checked, and has one owner alone.
    unsafe {
        let terminal = libc::fcntl(2, libc::F_DUPFD_CLOEXEC, 10);
        if terminal < 0 {
            return Err(bad());
        }
        let terminal = File::from_raw_fd(terminal);
        let mut ends = [0; 2];
        if libc::pipe(ends.as_mut_ptr()) < 0 {
            return Err(bad());
        }
        let (read, write) = (OwnedFd::from_raw_fd(ends[0]), OwnedFd::from_raw_fd(ends[1]));
        libc::fcntl(read.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC);
        if libc::dup2(write.as_raw_fd(), 2) < 0 {
            return Err(bad());
        }
        Ok((terminal, read))
    }
}

/// Reads the pipe until the log ends. What arrives goes unchanged to the terminal, and line by line
/// into the file.
pub(super) fn read_stderr(pipe: OwnedFd) {
    let Some(log) = LOG.get() else { return };
    let mut pipe = File::from(pipe);
    let (mut buf, mut rest) = ([0u8; 8192], Vec::new());
    loop {
        let mut p = libc::pollfd {
            fd: pipe.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // A child process may keep the pipe open after this process has ended the log, so the end
        // is known by a flag and not by EOF.
        let ending = log.ending.load(Ordering::SeqCst);
        // SAFETY: `p` is one `pollfd`, which is the count given.
        let n = unsafe { libc::poll(&mut p, 1, if ending { 0 } else { 100 }) };
        if n == 0 && ending {
            break;
        }
        if n <= 0 {
            continue;
        }
        let Ok(n @ 1..) = pipe.read(&mut buf) else {
            break;
        };
        if let Some(mut t) = log.terminal.as_ref() {
            let _ = t.write_all(&buf[..n]);
        }
        rest.extend_from_slice(&buf[..n]);
        while let Some(end) = rest.iter().position(|b| *b == b'\n') {
            let l: Vec<u8> = rest.drain(..=end).collect();
            printed(&l);
        }
        if rest.len() > 64 << 10 {
            printed(&std::mem::take(&mut rest));
        }
    }
    printed(&rest);
}

fn printed(line: &[u8]) {
    let l = String::from_utf8_lossy(line);
    if l.trim().is_empty() {
        return;
    }
    let (level, what) = told(&l);
    if enabled(level) {
        write_file(level, "stderr", "-", what);
    }
}

/// Returns the level of a printed line, and its text without the prefix.
///
/// What the engine and the app print themselves ("SealedOff: …") says that something went wrong, so
/// it is a warning.
fn told(l: &str) -> (Level, &str) {
    match l.strip_prefix("SealedOff: ") {
        Some(w) if w.starts_with("state ") => (Level::Info, w),
        Some(w) => (Level::Warn, w),
        // The disk server, the window processes and the VMMs print only what went wrong.
        None if l.starts_with("sealedoff-") => (Level::Warn, l),
        None => (Level::Info, l),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engine_s_own_words_are_warnings() {
        assert_eq!(told("SealedOff: work: no").0, Level::Warn);
        assert_eq!(told("SealedOff: state /tmp").0, Level::Info);
        assert_eq!(told("sealedoff-nbd: a read took 3 s").0, Level::Warn);
        assert_eq!(told("[net] 3 open").0, Level::Info);
    }
}
