// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps the file system of the home as large as its disk, and gives back what it no longer needs.
//!
//! The disk of a home can become larger from one start to the next. The kernel can make a mounted file
//! system larger by itself, in steps that a power cut can't leave half done. What is deleted in the
//! home still takes room on the Mac until the file system says which parts of its disk are free.
//!
//! How it works:
//! - [`grow`] is called after the home was mounted and before any app runs.
//! - [`give_back`] starts a thread that tells the disk what is free, some time after the start and then
//!   every few hours.
//!
//! Where it fits:
//! - Called by `init.rs`. The disk is served by the engine (`crates/storage`).

#![deny(clippy::undocumented_unsafe_blocks)]

use std::fs::File;
use std::io::{Error, Result};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::time::Duration;

/// The kernel's `EXT4_IOC_RESIZE_FS`, which takes the new number of blocks as 64 bits.
const RESIZE: libc::Ioctl = 0x4008_6610u32 as libc::Ioctl;
/// The kernel's `FITRIM`, which takes a [`Range`].
const TRIM: libc::Ioctl = 0xC018_5879u32 as libc::Ioctl;

/// The kernel's `struct fstrim_range`: the part of the file system to look at, and the shortest free run
/// that counts. Afterwards `len` is how many bytes were free.
#[repr(C)]
struct Range {
    start: u64,
    len: u64,
    least: u64,
}

/// Makes the file system at `home` as large as its disk, whose size the kernel has in `size` in units of
/// 512 bytes. Does nothing if it has that size.
///
/// If this fails, the home works at the size it has, and it is tried again at the next start.
pub fn grow(home: &Path, size: &Path) -> Result<()> {
    let text = std::fs::read_to_string(size)?;
    let units: u64 = text.trim().parse().map_err(Error::other)?;
    let dir = File::open(home)?;
    let blocks = units * 512 / std::os::unix::fs::MetadataExt::blksize(&dir.metadata()?);
    // SAFETY: `dir` is open, and the call reads one 64-bit number, which outlives it.
    match unsafe { libc::ioctl(dir.as_raw_fd(), RESIZE, &blocks) } {
        0 => Ok(()),
        _ => Err(Error::last_os_error()),
    }
}

/// Tells the disk which parts of the file system at `home` are free. Returns how many bytes.
pub fn trim(home: &Path) -> Result<u64> {
    let dir = File::open(home)?;
    let mut all = Range {
        start: 0,
        len: u64::MAX,
        // A free run shorter than this is not worth a request.
        least: 64 << 10,
    };
    // SAFETY: `dir` is open, and the call reads and writes one `Range`, which outlives it.
    match unsafe { libc::ioctl(dir.as_raw_fd(), TRIM, &mut all) } {
        0 => Ok(all.len),
        _ => Err(Error::last_os_error()),
    }
}

/// Gives back what is free in the home, first when the start is over, and then every six hours.
pub fn give_back(home: &'static str) {
    let work = move || {
        std::thread::sleep(Duration::from_secs(120));
        loop {
            if let Err(e) = trim(Path::new(home)) {
                eprintln!("sealedoff-agent: free room was not given back: {e}");
                return;
            }
            std::thread::sleep(Duration::from_secs(6 * 60 * 60));
        }
    };
    if let Err(e) = std::thread::Builder::new().spawn(work) {
        eprintln!("sealedoff-agent: free room is not given back: {e}");
    }
}
