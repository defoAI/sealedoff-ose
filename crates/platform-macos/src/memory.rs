// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Maps a Space's display memory so that its windows can be drawn from it.
//!
//! The guest draws every window of its Space into one piece of memory, which the Mac owns. The
//! process that shows the windows maps it for reading only. The guest can write to it at any
//! moment, so nothing here hands out a Rust reference into it, only its address.
//!
//! Where it fits:
//! - `windowhost.rs` keeps one [`Mapped`] for each Space, and gives its address to Metal in
//!   `windowhost.m`.
//! - The memory itself is made by `DisplayMemory` in `crates/hypervisor`.

use std::io::{Error, ErrorKind};
use std::os::fd::{AsRawFd, OwnedFd};

/// The display memory of one Space, mapped for reading only. Dropping it removes the mapping, so
/// nothing may still draw from it then.
pub(crate) struct Mapped {
    /// The address of the first byte.
    at: *mut libc::c_void,
    len: usize,
}

// SAFETY: a mapping belongs to the process, not to the thread that made it, and this value alone
// unmaps it, once, when dropped.
unsafe impl Send for Mapped {}

impl Mapped {
    /// Maps the first `len` bytes of `memory`.
    ///
    /// Fails when the memory is shorter than that: reading past its end would kill the process.
    pub(crate) fn of(memory: &OwnedFd, len: usize) -> std::io::Result<Self> {
        // SAFETY: a `stat` is numbers alone, and all zeroes is one.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: an open descriptor, and a `stat` that outlives the call.
        if unsafe { libc::fstat(memory.as_raw_fd(), &mut st) } != 0 {
            return Err(Error::last_os_error());
        }
        if u64::try_from(st.st_size).is_ok_and(|size| size < len as u64) {
            let short = "display memory shorter than it was said to be";
            return Err(Error::new(ErrorKind::InvalidInput, short));
        }
        // SAFETY: a new mapping where the system chooses, so over nothing that is in use.
        let at = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_SHARED,
                memory.as_raw_fd(),
                0,
            )
        };
        if at == libc::MAP_FAILED {
            return Err(Error::last_os_error());
        }
        Ok(Mapped { at, len })
    }

    /// Returns the address of the first byte.
    pub(crate) fn at(&self) -> *mut libc::c_void {
        self.at
    }

    /// Returns the number of mapped bytes.
    pub(crate) fn len(&self) -> usize {
        self.len
    }
}

impl Drop for Mapped {
    fn drop(&mut self) {
        // SAFETY: the mapping made in `of`, whole and once.
        unsafe { libc::munmap(self.at, self.len) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sealedoff_hypervisor::process::DisplayMemory;

    #[test]
    fn memory_shorter_than_it_is_said_to_be_is_refused() {
        let m = DisplayMemory::create(16384).unwrap();
        let view = m.read_only().unwrap();
        assert_eq!(Mapped::of(&view, 16384).unwrap().len(), 16384);
        assert!(Mapped::of(&view, 16384 * 2).is_err());
    }
}
