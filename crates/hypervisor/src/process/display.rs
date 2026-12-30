// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The shared memory in which the guest draws a Space's windows.
//!
//! The engine makes the memory, and the Space's VM process maps it into the guest. The Mac's side
//! reads the frames from the same pages, so no frame is copied between processes.
//!
//! How it works:
//! 1. The engine makes a [`DisplayMemory`] before it starts the VM process, and sends it the file
//!    descriptor.
//! 2. The VM process maps it and leaves it in [`PendingDisplay`], where the backend finds it as it
//!    makes the VM.
//! 3. An app's window process gets a descriptor that can only read ([`DisplayMemory::read_only`]).
//!
//! Where it fits:
//! - Made by `mod.rs` and mapped by `serve.rs`; `crates/hv-apple` puts it in front of the guest as
//!   a device.
//! - `crates/window-core` and the window host read the frames.

use super::fds::{fd_stat, set_cloexec};
use std::io::Read;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};

/// The display's shared memory, mapped here for the window host. It is a POSIX shared-memory object
/// whose name is removed as soon as it is made, so only a process that was given its file
/// descriptor can reach it.
///
/// **The guest controls what is in it, and may change it while it is read**, from another process
/// and at any time. So this type gives out no slice of it. Whoever reads takes a copy
/// ([`Self::read`]) and checks that copy; reading the memory a second time may give something else.
pub struct DisplayMemory {
    /// The memory's file descriptor, which can read and write.
    pub(super) fd: OwnedFd,
    /// The same memory opened for reading only, which an app's window process gets. `None` for
    /// memory that another process created.
    view: Option<OwnedFd>,
    /// Where the memory is mapped in this process.
    ptr: *mut u8,
    len: usize,
}

// SAFETY: the pointer is to a shared mapping that only this value unmaps, once, when it is dropped.
// A mapping belongs to the process, not to the thread that made it.
unsafe impl Send for DisplayMemory {}

impl DisplayMemory {
    /// Makes new memory of `len` bytes, without a name by which another process could open it.
    pub fn create(len: usize) -> std::io::Result<Self> {
        let name =
            std::ffi::CString::new(format!("/sod-{}-{:x}", std::process::id(), random_tag()?))
                .unwrap();
        // SAFETY: `name` ends in a NUL and outlives the call.
        let fd = unsafe {
            libc::shm_open(
                name.as_ptr(),
                libc::O_RDWR | libc::O_CREAT | libc::O_EXCL,
                0o600,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `fd` was just opened, and nothing else owns it.
        let fd = unsafe { OwnedFd::from_raw_fd(fd) };
        // SAFETY: `name` ends in a NUL and outlives the call.
        let view = unsafe { libc::shm_open(name.as_ptr(), libc::O_RDONLY, 0) };
        let failed = std::io::Error::last_os_error();
        // SAFETY: `name` ends in a NUL and outlives the call.
        unsafe { libc::shm_unlink(name.as_ptr()) };
        if view < 0 {
            return Err(failed);
        }
        // SAFETY: `view` was just opened, and nothing else owns it.
        let view = unsafe { OwnedFd::from_raw_fd(view) };
        set_cloexec(fd.as_raw_fd())?;
        set_cloexec(view.as_raw_fd())?;
        // SAFETY: an open fd and a number.
        if unsafe { libc::ftruncate(fd.as_raw_fd(), len as libc::off_t) } < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut memory = Self::map(fd, len)?;
        memory.view = Some(view);
        Ok(memory)
    }

    /// Maps memory that someone else created, as the VMM does with the engine's. Memory shorter
    /// than `len` is refused: touching what is past its end would end the process.
    pub fn map(fd: OwnedFd, len: usize) -> std::io::Result<Self> {
        if fd_stat(&fd)?.st_size < len as libc::off_t {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "display memory shorter than it was said to be",
            ));
        }
        // SAFETY: a new mapping at an address the system chooses, so it covers nothing in use.
        let ptr = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if ptr == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error());
        }
        Ok(Self {
            fd,
            view: None,
            ptr: ptr as *mut u8,
            len,
        })
    }

    /// Returns where the memory is mapped, for the framework that maps it into the guest and the
    /// GPU that draws from it.
    ///
    /// The pointer is valid while this value lives, for [`Self::len`] bytes, and only for reads
    /// that expect the bytes to change (volatile ones, or the GPU's).
    pub fn as_ptr(&self) -> *mut u8 {
        self.ptr
    }

    /// Returns the size of the memory in bytes.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Returns whether the memory has no bytes.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Copies the `N` bytes at `at`. Returns `None` if they are not all inside the memory.
    ///
    /// The guest may write during the read, so the copy can mix old and new bytes.
    pub fn read<const N: usize>(&self, at: usize) -> Option<[u8; N]> {
        let end = at.checked_add(N)?;
        if end > self.len {
            return None;
        }
        // SAFETY: `at..at + N` is inside the mapping, which lives as long as `self`, and a byte
        // needs no alignment. The read is volatile because the guest may be writing.
        Some(std::array::from_fn(|i| unsafe {
            self.ptr.add(at + i).read_volatile()
        }))
    }

    /// Returns the memory's file descriptor, which can read and write.
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    /// Returns a file descriptor that can read this memory and never write it, for a process that
    /// only draws it. Fails for memory that another process created.
    pub fn read_only(&self) -> std::io::Result<OwnedFd> {
        self.view
            .as_ref()
            .ok_or_else(|| std::io::Error::other("not this process's memory to share"))?
            .try_clone()
    }
}

impl Drop for DisplayMemory {
    fn drop(&mut self) {
        // SAFETY: mapped with this length in `map`, and unmapped only here.
        unsafe { libc::munmap(self.ptr as *mut libc::c_void, self.len) };
    }
}

/// Returns a random number for the memory's name, so that nobody can guess the name before it is
/// removed.
fn random_tag() -> std::io::Result<u64> {
    let mut b = [0u8; 8];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

/// Passes the display memory that the engine created to the backend's `create`, in this VM process.
///
/// A backend calls [`PendingDisplay::take`] when it sets up its shared-memory device. The memory
/// waits in a static, because [`Hypervisor::create`](crate::Hypervisor::create) takes only what
/// every platform has. That is safe because a VM process makes one VM.
pub struct PendingDisplay;

/// The address and the length of the waiting memory.
static PENDING: std::sync::Mutex<Option<(usize, usize)>> = std::sync::Mutex::new(None);

impl PendingDisplay {
    /// Leaves memory of `len` bytes at `ptr` for the backend.
    pub(super) fn set(ptr: *mut u8, len: usize) -> Self {
        *PENDING.lock().unwrap() = Some((ptr as usize, len));
        PendingDisplay
    }

    /// Takes the engine's display memory for the VM that is being made, if there is one.
    pub fn take() -> Option<(*mut u8, usize)> {
        PENDING
            .lock()
            .unwrap()
            .take()
            .map(|(p, l)| (p as *mut u8, l))
    }
}

impl Drop for PendingDisplay {
    fn drop(&mut self) {
        PENDING.lock().unwrap().take();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The file descriptor that an app's window process gets can read the pixels, and can never be
    /// mapped for writing, whatever that process tries.
    #[test]
    fn the_read_only_handle_reads_and_never_writes() {
        let len = 1 << 16;
        let memory = DisplayMemory::create(len).unwrap();
        // SAFETY: inside the mapping, which nothing else uses.
        unsafe { *memory.as_ptr() = 0x5a };
        let view = memory.read_only().unwrap();
        // SAFETY: a new mapping at an address the system chooses, so it covers nothing in use.
        let map = |prot| unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                prot,
                libc::MAP_SHARED,
                view.as_raw_fd(),
                0,
            )
        };
        assert_eq!(
            map(libc::PROT_READ | libc::PROT_WRITE),
            libc::MAP_FAILED,
            "mapped for writing"
        );
        let p = map(libc::PROT_READ);
        assert_ne!(p, libc::MAP_FAILED);
        // SAFETY: `p` was just mapped for reading.
        assert_eq!(unsafe { *(p as *const u8) }, 0x5a);
        // SAFETY: the whole of that mapping, which only this test has.
        let made_writable = unsafe { libc::mprotect(p, len, libc::PROT_READ | libc::PROT_WRITE) };
        assert_ne!(made_writable, 0, "made writable later");
        // SAFETY: as above, and not used after.
        unsafe { libc::munmap(p, len) };
        // Memory that another process created can't be shared further from here.
        let other = DisplayMemory::map(memory.fd().try_clone_to_owned().unwrap(), len).unwrap();
        assert!(other.read_only().is_err());
    }

    #[test]
    fn only_what_is_there_is_mapped_and_read() {
        let len = 1 << 16;
        let memory = DisplayMemory::create(len).unwrap();
        // SAFETY: inside the mapping, which nothing else uses.
        unsafe { *memory.as_ptr().add(len - 1) = 7 };
        assert_eq!(memory.read(len - 2), Some([0, 7]));
        assert_eq!(memory.read::<2>(len - 1), None);
        assert_eq!(memory.read::<4>(usize::MAX), None);
        // A size larger than the memory really has is refused, instead of a crash at the first
        // access past its end.
        let fd = || memory.fd().try_clone_to_owned().unwrap();
        assert!(DisplayMemory::map(fd(), len).is_ok());
        assert!(DisplayMemory::map(fd(), 4 * len).is_err());
    }
}
