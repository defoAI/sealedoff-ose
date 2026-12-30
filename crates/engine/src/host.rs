// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Small services of the operating system: free space, accounts, private files and folders, limits.
//!
//! Files that hold keys or records must be readable by this user only from the moment they exist,
//! and are replaced in one step, so that a crash leaves the old or the new content. The functions
//! here take care of that.
//!
//! Where it fits:
//! - Used by nearly every module of the engine; `lib.rs` re-exports what they need.
//! - Anything that differs between macOS and Linux at this level belongs here. Virtual machines,
//!   keys and devices are behind the traits of `crates/hypervisor` instead.

use crate::error::said;
use std::ffi::{CStr, CString, OsStr};
use std::fs::{self, File};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Returns how many bytes are free for this user on the volume that holds `path`, or `None` when
/// that cannot be read.
pub fn free_bytes(path: &Path) -> Option<u64> {
    let c = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: `statvfs` is a C struct of numbers, for which all zeros is a value.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c` ends in a zero byte and `st` may be written; both outlive the call.
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    Some(st.f_bavail as u64 * st.f_frsize as u64)
}

/// Returns how many bytes the file at `path` takes on the disk, without its holes; 0 when it does
/// not exist.
pub(crate) fn bytes_on_disk(path: &Path) -> u64 {
    // `blocks` counts units of 512 bytes, whatever block size the file system has.
    fs::metadata(path).map_or(0, |m| m.blocks() * 512)
}

/// A day, in seconds.
pub(crate) const DAY: u64 = 24 * 60 * 60;

/// Returns the time in seconds since 1970.
pub(crate) fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Writes a file that only this user can read, such as a wrapped key. An old file is replaced in
/// one step.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    // Remove a temporary file that a crash left, because `create_new` would refuse to replace it.
    let _ = fs::remove_file(&tmp);
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    fs::rename(&tmp, path)
}

/// Deletes the file at `path`. A file that does not exist counts as deleted.
pub(crate) fn remove(path: &Path) -> std::io::Result<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Files that are deleted when this is dropped, however the work they were made for ended. It must
/// be declared before whatever has the files open, so that it is dropped after that.
pub(crate) struct RunFiles(Vec<PathBuf>);

impl RunFiles {
    /// Takes the files that are to be deleted at the end.
    pub(crate) fn of(files: impl IntoIterator<Item = PathBuf>) -> Self {
        RunFiles(files.into_iter().collect())
    }

    /// Adds one more file to delete.
    pub(crate) fn add(&mut self, file: PathBuf) {
        self.0.push(file);
    }

    /// Leaves the files in place, because the caller removes them itself.
    pub(crate) fn keep(mut self) {
        self.0.clear();
    }
}

impl Drop for RunFiles {
    fn drop(&mut self) {
        for f in &self.0 {
            // The file may not exist yet, if the work failed early.
            remove_said(f);
        }
    }
}

/// Deletes the file at `path` as [`remove`] does, but only prints a failure. For work that does not
/// depend on the deletion.
pub(crate) fn remove_said(path: &Path) {
    let kind = path.extension().unwrap_or_default().to_string_lossy();
    said(format_args!("a .{kind} file was not deleted"), remove(path));
}

/// Raises this process's limit on open files towards its hard limit. The engine serves every Space
/// from one process, and each connection, disk and channel needs a file descriptor. A Mac app
/// starts with a limit of 256, which a few busy Spaces would reach. The network brokers' own limits
/// keep any one Space well below the new one.
pub fn raise_open_file_limit() {
    // macOS's `OPEN_MAX`: a process gets no more than this, whatever its hard limit says.
    /// macOS's `OPEN_MAX`: a process gets no more than this, whatever its hard limit says.
    const WANT: libc::rlim_t = 10240;
    let mut l = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `l` may be read and written, and outlives both calls.
    unsafe {
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut l) == 0 && l.rlim_cur < WANT {
            l.rlim_cur = WANT.min(l.rlim_max);
            // If this is refused, the old limit stays, which is enough for a few Spaces.
            libc::setrlimit(libc::RLIMIT_NOFILE, &l);
        }
    }
}

/// Returns the id of the user who runs this program.
pub(crate) fn uid() -> u32 {
    // SAFETY: `getuid` takes no arguments and always succeeds.
    unsafe { libc::getuid() }
}

/// What the engine reads of a system account.
pub(crate) struct Account {
    pub(crate) uid: u32,
    pub(crate) gid: u32,
    home: Option<PathBuf>,
}

/// Returns the account called `name`, if there is one.
pub(crate) fn account_named(name: &str) -> Option<Account> {
    let name = CString::new(name).ok()?;
    account(|entry, room, len, found| {
        // SAFETY: `name` ends in a zero, and `account` gives the rest as the call wants it.
        unsafe { libc::getpwnam_r(name.as_ptr(), entry, room, len, found) }
    })
}

/// Returns the account that `ask`, one of the `getpw…_r` calls, finds. `ask` is called once. It
/// gets an entry to fill, a buffer for the texts that the entry points to, the buffer's length, and
/// a place for the pointer that tells whether an account was found.
fn account(
    ask: impl FnOnce(
        *mut libc::passwd,
        *mut libc::c_char,
        libc::size_t,
        *mut *mut libc::passwd,
    ) -> libc::c_int,
) -> Option<Account> {
    // SAFETY: `passwd` is a C struct of numbers and pointers, for which all zeros is a value.
    let mut entry: libc::passwd = unsafe { std::mem::zeroed() };
    let mut room = vec![0 as libc::c_char; 16 << 10];
    let mut found = std::ptr::null_mut();
    // The return value is not needed: `found` stays null when there is no account or it cannot be
    // read.
    ask(&mut entry, room.as_mut_ptr(), room.len(), &mut found);
    if found.is_null() {
        return None;
    }
    let home = (!entry.pw_dir.is_null()).then(|| {
        // SAFETY: the call found an entry, so `pw_dir` points to a text that ends in a zero byte,
        // inside `room`, which is still alive.
        let dir = unsafe { CStr::from_ptr(entry.pw_dir) };
        PathBuf::from(OsStr::from_bytes(dir.to_bytes()))
    });
    Some(Account {
        uid: entry.pw_uid,
        gid: entry.pw_gid,
        home,
    })
}

/// Returns the user's home folder. It is read from the user's account and not from the environment,
/// because whoever starts the app could name another folder there.
pub fn home() -> PathBuf {
    account(|entry, room, len, found| {
        // SAFETY: `account` gives everything as the call wants it.
        unsafe { libc::getpwuid_r(uid(), entry, room, len, found) }
    })
    .and_then(|a| a.home)
    // If the account cannot be read, use a folder in which nothing is found and nothing can be
    // written.
    .unwrap_or_else(|| PathBuf::from("/var/empty"))
}

/// Returns the folder for sockets, `/tmp/sealedoff-<uid>`, and makes it if needed. Fails if someone
/// else owns it or can write to it or list it.
pub fn run_dir() -> std::io::Result<PathBuf> {
    let uid = uid();
    let dir = PathBuf::from(format!("/tmp/sealedoff-{uid}"));
    // The folder is made with its permissions in one step, so that nobody can open it before they
    // are set. When the engine runs as root, the Spaces' accounts must reach their own sockets, so
    // they may pass through the folder but not list it.
    let mode = if uid == 0 { 0o711 } else { 0o700 };
    match fs::DirBuilder::new().mode(mode).create(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let meta = fs::symlink_metadata(&dir)?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o066 != 0 {
        return Err(std::io::Error::other(format!(
            "{} is not a private directory owned by this user",
            dir.display()
        )));
    }
    Ok(dir)
}

/// Returns `b` in lower-case hexadecimal.
pub(crate) fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Reads a SHA-256 from its hexadecimal form. Returns `None` if `s` is not one.
pub(crate) fn sha256_of_hex(s: &str) -> Option<[u8; 32]> {
    let mut sha = [0u8; 32];
    for (i, b) in sha.iter_mut().enumerate() {
        *b = u8::from_str_radix(s.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(sha)
}

/// Makes the folder `dir` if it is missing, and lets only its owner use it (0700).
pub(crate) fn private_dir(dir: &Path) -> std::io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
}

/// Opens the file at `path` to read and write. With `truncate`, the file is made if it is missing,
/// and emptied.
pub(crate) fn file_rw(path: &Path, truncate: bool) -> std::io::Result<File> {
    fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(truncate)
        .truncate(truncate)
        .open(path)
}

/// Gives the disk blocks of a range of `f` that holds zeros back to the file system. This may be
/// refused, by a file system without holes or for a range that does not cover whole blocks. The
/// zeros then stay, and the file reads the same either way.
#[cfg(target_os = "macos")]
pub(crate) fn punch_hole(f: &File, offset: u64, len: u64) {
    use std::os::fd::AsRawFd;
    let hole = libc::fpunchhole_t {
        fp_flags: 0,
        reserved: 0,
        fp_offset: offset as libc::off_t,
        fp_length: len as libc::off_t,
    };
    // SAFETY: `f` is open, and F_PUNCHHOLE reads one `fpunchhole_t`, which outlives the call.
    unsafe { libc::fcntl(f.as_raw_fd(), libc::F_PUNCHHOLE, &hole) };
}

/// Gives the blocks back as on the Mac, with Linux's own call.
#[cfg(target_os = "linux")]
pub(crate) fn punch_hole(f: &File, offset: u64, len: u64) {
    use std::os::fd::AsRawFd;
    let mode = libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE;
    // SAFETY: `f` is open, and the call takes numbers only.
    unsafe { libc::fallocate(f.as_raw_fd(), mode, offset as i64, len as i64) };
}

/// Does nothing on other systems: the zeros stay in the file.
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) fn punch_hole(_: &File, _: u64, _: u64) {}
