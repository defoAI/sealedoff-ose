// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! The system calls that the packer and the unpacker make on entries of an open folder.
//!
//! Each call gets one single name and never follows a link, so a stranger's Space file can't lead
//! it outside the folder. All `unsafe` code of this crate is in this file.
//!
//! Every call is sound for the same reasons: the file descriptor is borrowed from an open file for
//! the whole call, the name is a C string that outlives it, and the system keeps neither
//! afterwards.
//!
//! Where it fits:
//! - Used by `archive.rs`, and by SealedOff's engine to read a project's folder
//!   (`crates/engine/src/project/mod.rs`). It is no part of the Space file format, and may change.
#![allow(unsafe_code)]
// The types of a file's mode and time have different widths on macOS and on Linux, so some casts
// are needed on one of them only.
#![allow(clippy::unnecessary_cast)]

use std::ffi::CStr;
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, IntoRawFd, OwnedFd};

/// An open folder.
pub type Dir<'a> = BorrowedFd<'a>;

/// What is known about an entry without opening it.
pub struct Looked {
    /// What it is.
    pub kind: Kind,
    /// Its permission bits.
    pub mode: u32,
    /// When it was last changed, in seconds since 1970.
    pub time: i64,
    /// The part of a second in that time, in billionths.
    pub nanos: i64,
    /// How many bytes it has.
    pub size: u64,
    /// The disk it is on, and its number there. No other entry has both at the same time.
    pub id: (u64, u64),
}

/// What an entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A folder.
    Folder,
    /// A file.
    File,
    /// A symbolic link.
    Link,
    /// A socket, a pipe or a device.
    Other,
}

/// Turns the return value of a call into a result.
fn done(rc: libc::c_int) -> io::Result<()> {
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Opens `name` in `dir`, but fails if it is a link.
fn open(dir: Dir, name: &CStr, flags: libc::c_int, mode: libc::c_uint) -> io::Result<OwnedFd> {
    // SAFETY: as the module says.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            mode,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `openat` just returned this descriptor, and nothing else holds it.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// Opens a folder.
pub fn open_folder(dir: Dir, name: &CStr) -> io::Result<OwnedFd> {
    open(dir, name, libc::O_RDONLY | libc::O_DIRECTORY, 0)
}

/// Opens a file for reading. If a pipe is in its place, this does not wait for a writer, so the
/// caller must check what was opened before it reads.
pub fn open_file(dir: Dir, name: &CStr) -> io::Result<File> {
    open(dir, name, libc::O_RDONLY | libc::O_NONBLOCK, 0).map(File::from)
}

/// Makes a new file that only its owner can use. Fails if the name exists.
pub(crate) fn make_file(dir: Dir, name: &CStr) -> io::Result<File> {
    let new = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL;
    open(dir, name, new, 0o600).map(File::from)
}

/// Makes a new folder that only its owner can use. Fails if the name exists.
pub(crate) fn make_folder(dir: Dir, name: &CStr) -> io::Result<()> {
    // SAFETY: as the module says.
    done(unsafe { libc::mkdirat(dir.as_raw_fd(), name.as_ptr(), 0o700) })
}

/// Makes a new link to `to`, which is stored and not looked at. Fails if the name exists.
pub(crate) fn make_link(dir: Dir, name: &CStr, to: &CStr) -> io::Result<()> {
    // SAFETY: as the module says; `to` is a C string like `name`.
    done(unsafe { libc::symlinkat(to.as_ptr(), dir.as_raw_fd(), name.as_ptr()) })
}

/// Removes a file or a link, but never a folder.
pub(crate) fn remove(dir: Dir, name: &CStr) -> io::Result<()> {
    // SAFETY: as the module says.
    done(unsafe { libc::unlinkat(dir.as_raw_fd(), name.as_ptr(), 0) })
}

/// Finds out what `name` in `dir` is.
pub fn look(dir: Dir, name: &CStr) -> io::Result<Looked> {
    // SAFETY: a `stat` is plain numbers, for which all zeros is a valid value.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: see the top of this file; `st` is this function's own to fill.
    done(unsafe {
        libc::fstatat(
            dir.as_raw_fd(),
            name.as_ptr(),
            &mut st,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    })?;
    Ok(Looked {
        kind: match st.st_mode & libc::S_IFMT {
            libc::S_IFDIR => Kind::Folder,
            libc::S_IFREG => Kind::File,
            libc::S_IFLNK => Kind::Link,
            _ => Kind::Other,
        },
        mode: st.st_mode as u32 & 0o777,
        time: st.st_mtime as i64,
        nanos: st.st_mtime_nsec as i64,
        size: st.st_size as u64,
        id: (st.st_dev as u64, st.st_ino as u64),
    })
}

/// Reads where a link points. Returns at most `most` bytes, or one more if the target is longer.
pub fn read_link(dir: Dir, name: &CStr, most: usize) -> io::Result<Vec<u8>> {
    let mut to = vec![0u8; most + 1];
    // SAFETY: see the top of this file; the call writes no more than the given length of `to`.
    let n = unsafe {
        libc::readlinkat(
            dir.as_raw_fd(),
            name.as_ptr(),
            to.as_mut_ptr().cast(),
            to.len(),
        )
    };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    to.truncate(n as usize);
    Ok(to)
}

/// Changes the owner of `name` to `owner`, a user and a group. A link itself is changed, and not
/// what it points at.
pub(crate) fn give_to(dir: Dir, name: &CStr, owner: (u32, u32)) -> io::Result<()> {
    // SAFETY: as the module says.
    done(unsafe {
        libc::fchownat(
            dir.as_raw_fd(),
            name.as_ptr(),
            owner.0,
            owner.1,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    })
}

/// Sets the permission bits of an open file or folder.
pub(crate) fn set_mode(of: &impl AsRawFd, mode: u32) -> io::Result<()> {
    // SAFETY: `of` is open for the whole call.
    done(unsafe { libc::fchmod(of.as_raw_fd(), mode as libc::mode_t) })
}

/// Returns `time` as both the time of the last access and that of the last change.
fn both(time: i64) -> [libc::timespec; 2] {
    let t = libc::timespec {
        tv_sec: time as _,
        tv_nsec: 0,
    };
    [t, t]
}

/// Sets when an open file or folder was last changed. An error is ignored, because a file is still
/// useful on a disk that can't store the time.
pub(crate) fn set_time(of: &impl AsRawFd, time: i64) {
    // SAFETY: `of` is open for the whole call, and the two times outlive it.
    let _ = unsafe { libc::futimens(of.as_raw_fd(), both(time).as_ptr()) };
}

/// Sets the time of a link, which can't be opened. An error is ignored, as in [`set_time`].
pub(crate) fn set_link_time(dir: Dir, name: &CStr, time: i64) {
    // SAFETY: see the top of this file; the two times outlive the call.
    let _ = unsafe {
        libc::utimensat(
            dir.as_raw_fd(),
            name.as_ptr(),
            both(time).as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
}

/// A folder that is being read. It is closed when this is dropped.
struct Reading(*mut libc::DIR);

impl Drop for Reading {
    fn drop(&mut self) {
        // SAFETY: `fdopendir` returned this pointer, and it is closed only here, once.
        unsafe { libc::closedir(self.0) };
    }
}

/// Sets the C library's error number to 0.
fn clear_errno() {
    #[cfg(target_os = "macos")]
    let errno = libc::__error;
    #[cfg(not(target_os = "macos"))]
    let errno = libc::__errno_location;
    // SAFETY: this is the C library's own number for this thread, which can always be written.
    unsafe { *errno() = 0 };
}

/// Lists the names in a folder, in the order of their bytes.
pub fn names_in(dir: Dir) -> io::Result<Vec<Vec<u8>>> {
    // `fdopendir` takes over the descriptor it is given, so it gets one of its own.
    let own = dir.try_clone_to_owned()?.into_raw_fd();
    // SAFETY: `own` is an open folder that nothing else holds.
    let d = unsafe { libc::fdopendir(own) };
    if d.is_null() {
        let e = io::Error::last_os_error();
        // SAFETY: `fdopendir` failed, so `own` still belongs to this function, and is closed once.
        drop(unsafe { OwnedFd::from_raw_fd(own) });
        return Err(e);
    }
    let d = Reading(d);
    // The copy of the descriptor shares its place in the folder with `dir`. Without this, a folder that
    // was read before would seem to be empty.
    // SAFETY: `d` is open, and only this thread reads it.
    unsafe { libc::rewinddir(d.0) };
    let mut names = Vec::new();
    loop {
        // A null pointer means the end of the folder or an error, and only `errno` tells which. If
        // an error were taken for the end, only a part of the folder would be packed.
        clear_errno();
        // SAFETY: `d` is open, and only this thread reads it.
        let entry = unsafe { libc::readdir(d.0) };
        if entry.is_null() {
            match io::Error::last_os_error() {
                e if e.raw_os_error() == Some(0) => break,
                e => return Err(e),
            }
        }
        // SAFETY: the entry, whose name ends in a zero byte, stays valid until the next `readdir`.
        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) }.to_bytes();
        if name != b"." && name != b".." {
            names.push(name.to_vec());
        }
    }
    names.sort();
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsFd;

    #[test]
    fn a_folder_reads_the_same_a_second_time() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("a"), "").unwrap();
        let dir = File::open(d.path()).unwrap();
        for _ in 0..2 {
            assert_eq!(names_in(dir.as_fd()).unwrap(), [b"a"]);
        }
    }
}
