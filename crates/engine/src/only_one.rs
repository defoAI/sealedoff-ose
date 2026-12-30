// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes sure that only one SealedOff at a time uses a state folder.
//!
//! Two programs would each start a VM on the same encrypted disk, and what is on that disk would be
//! lost. So the first one locks the folder itself. Nothing is written, and the operating system
//! releases the lock when the program ends, however it ends.
//!
//! Where it fits:
//! - The app and the developer's command line call [`hold`] before they open the engine.

use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The folders that this program holds. They stay open until it ends, because closing one would
/// release its lock.
static HELD: Mutex<Vec<File>> = Mutex::new(Vec::new());

/// Locks `dir` for this program, and waits up to `wait` for another program that is just ending.
/// Returns `false` if another program has it; nothing in the folder may be opened then. Returns
/// `true` if this program holds it already.
pub fn hold(dir: &Path, wait: Duration) -> io::Result<bool> {
    let folder = File::open(dir)?;
    let same = |f: &File| -> io::Result<bool> {
        let (a, b) = (f.metadata()?, folder.metadata()?);
        Ok((a.dev(), a.ino()) == (b.dev(), b.ino()))
    };
    let mut held = HELD.lock().unwrap();
    for f in held.iter() {
        if same(f)? {
            return Ok(true);
        }
    }
    let until = Instant::now() + wait;
    loop {
        // SAFETY: `folder` is open, and the call takes numbers only.
        if unsafe { libc::flock(folder.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            held.push(folder);
            return Ok(true);
        }
        let e = io::Error::last_os_error();
        match e.raw_os_error() {
            Some(libc::EINTR) => continue,
            Some(libc::EWOULDBLOCK) if Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Some(libc::EWOULDBLOCK) => return Ok(false),
            // Some disks, such as certain network disks, have no such lock. If they were refused,
            // the user could not open the Spaces they keep there. The risk is that a second
            // SealedOff on the same folder is not noticed, and that two of them destroy a Space's
            // disk.
            Some(libc::ENOTSUP | libc::ENOLCK | libc::EINVAL) => {
                crate::error::say(
                    "this disk cannot tell whether another SealedOff has the Spaces open: open only one",
                );
                return Ok(true);
            }
            _ => return Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Tries to take the lock as another program would, through a file of its own.
    fn flock(f: &File) -> i32 {
        // SAFETY: `f` is open, and the call takes numbers only.
        unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) }
    }

    #[test]
    fn a_folder_is_held_by_one_program() {
        let dir = std::env::temp_dir().join(format!("so-only-one-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // A second open file counts as another program for `flock`.
        let other = File::open(&dir).unwrap();
        assert_eq!(flock(&other), 0);
        assert!(!hold(&dir, Duration::from_millis(60)).unwrap());
        drop(other);
        assert!(hold(&dir, Duration::ZERO).unwrap());
        assert!(hold(&dir, Duration::ZERO).unwrap(), "its own again");
        let other = File::open(&dir).unwrap();
        assert_ne!(flock(&other), 0, "kept");
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            0,
            "nothing written"
        );
        std::fs::remove_dir(&dir).unwrap();
    }
}
