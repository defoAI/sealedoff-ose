// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Holds the small functions that the whole agent shares, most of them calls into the kernel.
//!
//! Each system call is wrapped once, so that the reason why it is sound is written in one place.
//!
//! How it works:
//! - [`Done`] is the result of something the host asked for, and [`locked`] takes a lock.
//! - [`sync`], [`rename_new`], [`signal`], [`pipe`] and [`power_off`] wrap one or two system calls
//!   each.
//! - [`VsockListener`] accepts the Mac's connections.
//!
//! Where it fits:
//! - Used by nearly every file of the agent. A call that only one file needs is in that file, such
//!   as `mount` in `init.rs`.

use std::fs::File;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The `PATH` of the programs the agent starts.
pub const PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// The result of something the host asked for: what was done, or why it was not.
///
/// Both are text, because both are sent to the host in words, which its log and *Advanced* show.
/// The host reads the first word: `changed`, `started`, `saved`, `opened`.
pub type Done = Result<String, String>;

/// Locks `m`, also after a thread that held the lock has panicked.
///
/// The agent is PID 1 and has to go on after a panic (`main.rs` says how). That is sound because
/// none of its locks guards two things that must change together.
pub fn locked<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Writes everything that is still in memory to the disks.
pub fn sync() {
    // SAFETY: the call takes nothing and cannot fail.
    unsafe { libc::sync() }
}

/// Moves `from` to `to`, unless something is there already.
///
/// In that case nothing is moved and the error is of the kind `AlreadyExists`. The kernel looks and
/// moves in one step, so nobody can put something there in between.
pub fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
    let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes());
    let (from, to) = (c(from)?, c(to)?);
    #[cfg(target_os = "linux")]
    // SAFETY: both paths end in a NUL and live through the call; the other arguments are numbers.
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    // On the Mac, where the tests also run, the call has another name.
    #[cfg(target_os = "macos")]
    // SAFETY: both paths end in a NUL and live through the call.
    let rc = unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_EXCL) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Sends `signal` to the process `pid`, or to the process group `-pid`. A process that has already
/// gone is not an error.
pub fn signal(pid: i32, signal: i32) {
    // SAFETY: the call takes numbers only.
    unsafe { libc::kill(pid, signal) };
}

/// Returns the seconds since 1970, by this VM's clock.
pub fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Turns the result of a call that makes a file descriptor into an open file, or into the call's
/// error.
fn made(fd: i32) -> std::io::Result<File> {
    use std::os::fd::FromRawFd;
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `fd` comes from a call that has just made it, so nothing else owns it.
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// Makes a pipe, and returns its reading end and its writing end. A program the agent starts
/// inherits neither.
pub fn pipe() -> std::io::Result<(File, File)> {
    let mut fds = [0i32; 2];
    // SAFETY: `fds` has room for the two descriptors the call writes.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let ends = (made(fds[0])?, made(fds[1])?);
    for fd in fds {
        // Not `pipe2`: the Mac, where the tests run, has none.
        // SAFETY: `fd` is an open descriptor; the rest is numbers.
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    Ok(ends)
}

#[cfg(target_os = "linux")]
pub use vsock::VsockListener;

/// The listener for the Mac's connections. It is built for Linux only.
#[cfg(target_os = "linux")]
mod vsock {
    use super::made;
    use std::fs::File;
    use std::os::fd::AsRawFd;
    use std::time::Duration;

    /// Accepts the host's connections on one vsock port.
    pub struct VsockListener(File);

    impl VsockListener {
        /// Listens on the vsock port `port`, for the host.
        pub fn bind(port: u32) -> std::io::Result<Self> {
            // SAFETY: the call takes numbers only.
            let sock = made(unsafe {
                libc::socket(libc::AF_VSOCK, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0)
            })?;
            // SAFETY: `sockaddr_vm` holds plain numbers, for which all zeros is a valid value.
            let mut addr: libc::sockaddr_vm = unsafe { std::mem::zeroed() };
            addr.svm_family = libc::AF_VSOCK as libc::sa_family_t;
            addr.svm_port = port;
            addr.svm_cid = libc::VMADDR_CID_ANY;
            let len = std::mem::size_of_val(&addr) as libc::socklen_t;
            // SAFETY: `sock` is an open socket, and the address is passed with its own length.
            let bound = unsafe {
                libc::bind(sock.as_raw_fd(), (&raw const addr).cast(), len) == 0
                    && libc::listen(sock.as_raw_fd(), 4) == 0
            };
            if !bound {
                return Err(std::io::Error::last_os_error());
            }
            Ok(Self(sock))
        }

        /// Waits for the next connection and returns it.
        ///
        /// After a failure, such as no free file descriptor, it waits a moment before it tries
        /// again. Trying at once would only fail again and keep a processor busy.
        pub fn accept(&self) -> File {
            loop {
                let nobody = std::ptr::null_mut();
                // SAFETY: the socket is open. The peer's address is not asked for, so the call
                // writes nothing.
                match made(unsafe {
                    libc::accept4(
                        self.0.as_raw_fd(),
                        nobody,
                        std::ptr::null_mut(),
                        libc::SOCK_CLOEXEC,
                    )
                }) {
                    Ok(conn) => return conn,
                    Err(e) => {
                        eprintln!("sealedoff-agent: no connection taken: {e}");
                        std::thread::sleep(Duration::from_millis(200));
                    }
                }
            }
        }
    }
}

/// Powers this VM off, after writing everything to its disks.
#[cfg(target_os = "linux")]
pub fn power_off() {
    sync();
    // SAFETY: the call takes a number. The kernel powers the machine off, or refuses with an error.
    unsafe { libc::reboot(libc::RB_POWER_OFF) };
}
