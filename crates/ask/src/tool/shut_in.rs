// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Takes away this program's own rights before it reads anything from outside.
//!
//! What the tool reads was written by another program, so it keeps only the rights it needs. It can
//! start or open no program, write no file and send no Apple event, and SealedOff's socket is the
//! only one it can reach. Everything the profile does not name stays allowed: the tool may still
//! read files and use the Mac's own services.
//!
//! How it works:
//! 1. Every file descriptor inherited from the program that started the tool is closed, but for its
//!    standard input, output and errors.
//! 2. If one of those three is a socket that leads to another program, the tool refuses to run.
//! 3. macOS's sandbox is switched on with [`PROFILE`]. It cannot be switched off again.
//!
//! Where it fits:
//! - Called once by `main` in `mod.rs`, before anything else.
//! - The path of the one allowed socket comes from `link.rs`.

use std::ffi::{c_char, CStr, CString};

extern "C" {
    // Puts this process into a sandbox with a profile of its own. Apple documents neither this
    // function nor the language of the profile, but offers no other way for a program to sandbox
    // itself with its own rules. If it ever fails, the tool does nothing and says so.
    fn sandbox_init_with_parameters(
        profile: *const c_char,
        flags: u64,
        parameters: *const *const c_char,
        error: *mut *mut c_char,
    ) -> i32;
}

/// The sandbox's rules. `SOCKET` is filled in with the path of SealedOff's socket.
const PROFILE: &CStr = c"(version 1)
(allow default)
(deny process-exec*)
(deny process-fork)
(deny network*)
(allow network-outbound (literal (param \"SOCKET\")))
(deny file-write*)
(allow file-write* (literal \"/dev/null\"))
(deny appleevent-send)
(deny job-creation)
(deny lsopen)
(deny mach-register)
(deny device-microphone)
(deny device-camera)";

/// Returns whether descriptor `fd` is a socket with an address.
///
/// A program that hands the tool such a socket as its input or output could be mistaken for the
/// tool by whoever is at the other end. The pair of sockets an assistant may use to talk to the
/// tool has no address, and is fine.
pub fn leads_elsewhere(fd: i32) -> bool {
    // Asks for one of the socket's two addresses, and returns whether there is one.
    let named = |f: unsafe extern "C" fn(i32, *mut libc::sockaddr, *mut libc::socklen_t) -> i32| {
        // SAFETY: a `sockaddr_storage` is plain bytes, so all zeroes is a valid value.
        let mut a: libc::sockaddr_storage = unsafe { std::mem::zeroed() };
        let mut n = std::mem::size_of_val(&a) as libc::socklen_t;
        // SAFETY: `f` writes at most `n` bytes to `a`, and `n` is the size of `a`.
        let rc = unsafe { f(fd, (&raw mut a).cast(), &mut n) };
        // The first two bytes are the length and the family. The path or the address follows them.
        let at = (&raw const a).cast::<u8>();
        // SAFETY: these are the first 16 bytes of `a`, which is longer and lives on.
        let start = unsafe { std::slice::from_raw_parts(at, 16) };
        rc == 0 && start.iter().take(n as usize).skip(2).any(|b| *b != 0)
    };
    named(libc::getpeername) || named(libc::getsockname)
}

/// Returns every descriptor this process has open, or `None` if macOS would not say.
///
/// The list comes from the kernel. Counting up to this process's own limit would miss some: a
/// program with a higher limit can hand on a descriptor with a number above it.
fn open_now() -> Option<Vec<i32>> {
    // The size of one entry in the kernel's list.
    const ONE: usize = std::mem::size_of::<libc::proc_fdinfo>();
    let mut room = 256;
    loop {
        // SAFETY: a `proc_fdinfo` is two numbers, so all zeroes is a valid value.
        let mut all: Vec<libc::proc_fdinfo> = vec![unsafe { std::mem::zeroed() }; room];
        let bytes = i32::try_from(room * ONE).ok()?;
        // SAFETY: the kernel writes at most `bytes` bytes, which is the length of `all`.
        let n = unsafe {
            libc::proc_pidinfo(
                libc::getpid(),
                libc::PROC_PIDLISTFDS,
                0,
                all.as_mut_ptr().cast(),
                bytes,
            )
        };
        let n = usize::try_from(n).ok().filter(|n| *n > 0)? / ONE;
        // If the list is full there may be more, so it is read again with more room.
        if n < room {
            return Some(all.iter().take(n).map(|f| f.proc_fd).collect());
        }
        room *= 4;
    }
}

/// Closes every inherited descriptor but input, output and errors, and switches the sandbox on.
/// Returns false if any of it fails; the tool must then do nothing.
pub fn shut_in() -> bool {
    let Some(open) = open_now() else {
        return false;
    };
    for fd in open.into_iter().filter(|fd| *fd > 2) {
        // SAFETY: this program has opened nothing yet, so no part of it uses any of these
        // descriptors.
        unsafe { libc::close(fd) };
    }
    if (0..3).any(leads_elsewhere) {
        return false;
    }
    // The sandbox compares real paths, and `/tmp` is a link to `/private/tmp`. If the folder does
    // not exist yet, the path is put together by hand.
    let at = super::link::socket();
    let real = at
        .parent()
        .and_then(|d| std::fs::canonicalize(d).ok())
        .map(|d| d.join(at.file_name().unwrap_or_default()))
        .unwrap_or_else(|| {
            std::path::Path::new("/private").join(at.strip_prefix("/").unwrap_or(&at))
        });
    let Ok(real) = CString::new(real.as_os_str().as_encoded_bytes()) else {
        return false;
    };
    let with = [c"SOCKET".as_ptr(), real.as_ptr(), std::ptr::null()];
    let mut why = std::ptr::null_mut();
    // SAFETY: the profile, the two strings and the list ended by null all outlive the call, and
    // `why` is a valid place for the error text.
    unsafe { sandbox_init_with_parameters(PROFILE.as_ptr(), 0, with.as_ptr(), &mut why) == 0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::fd::AsRawFd;

    /// A descriptor with a number far above the others is still in the kernel's list.
    #[test]
    fn a_descriptor_with_a_high_number_is_found_too() {
        let f = std::fs::File::open("/dev/null").unwrap();
        // SAFETY: makes a new descriptor for a file that is open. It is closed below.
        let high = unsafe { libc::fcntl(f.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 200) };
        assert!(high >= 200);
        let all = open_now().unwrap();
        assert!(all.contains(&high) && all.contains(&f.as_raw_fd()));
        // SAFETY: the descriptor was made above, and nothing else uses it.
        unsafe { libc::close(high) };
    }
}
