// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Finds out which program is at the other end of a local socket, and notices when that program
//! ends.
//!
//! Any program of the user's can connect to a socket. So before SealedOff trusts one, macOS is
//! asked who it is. The answer names the program that used the other end last. That can change: a
//! program could hand the socket to another one that it starts. So a caller asks again before it
//! reads each request, and watches the program from the first time on. A program that has started
//! another one, or has ended, is not trusted any more.
//!
//! How it works:
//! - [`is`] checks the program at the other end against a bundle id and this program's own
//!   signature.
//! - [`Watch`] tells when a program ends, starts another one or turns into another one.
//! - [`started_by`] names the app that a program was started from, as a hint for the user.
//!
//! Where it fits:
//! - The app uses this for assistants (`crates/host/src/control/serve.rs`), and `sealedoff-ask`
//!   for the app (`crates/ask/src/tool/link.rs`).
//! - In `crates/listen-macos` both sides use it to make sure of each other.
//! - `peer.m` is the other half: it asks macOS for the program and checks its signature.
#![cfg(target_os = "macos")]

use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::Path;
use std::time::{Duration, Instant};

// The functions of `peer.m`.
extern "C" {
    fn so_peer_is(
        fd: i32,
        identifier: *const std::ffi::c_char,
        path: *const std::ffi::c_char,
    ) -> i32;
    fn so_peer_has_team() -> i32;
    fn so_peer_token(fd: i32, out: *mut u32) -> i32;
}

/// Returns the process number of the program at the other end of socket `fd`, if it is the right
/// one.
///
/// That is the program with the bundle id `identifier`, signed by the same team as this program. In
/// a build without a signature it is the program at `path`. `identifier` becomes part of a rule for
/// macOS as it is, so it must be an id written in the code and never text from outside.
pub fn is(fd: RawFd, identifier: &str, path: &Path) -> Option<i32> {
    let id = CString::new(identifier).ok()?;
    let path = CString::new(path.as_os_str().as_encoded_bytes()).ok()?;
    // SAFETY: the two C strings outlive the call, and `fd` may be any number, since it is only
    // asked about.
    match unsafe { so_peer_is(fd, id.as_ptr(), path.as_ptr()) } {
        0 => None,
        pid => Some(pid),
    }
}

/// Returns whether this program is signed by a team. Only then can it tell a genuine program from
/// an imitation.
pub fn signed() -> bool {
    // SAFETY: this takes no argument, and may be called on any thread.
    unsafe { so_peer_has_team() != 0 }
}

/// What the kernel knows a running program by. It is another one as soon as another program runs,
/// even in the same process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Token([u32; 8]);

impl Token {
    /// Returns the token of the program that used the other end of socket `fd` last. Asking is
    /// cheap, so it can be done for every message, where checking a signature again could not.
    pub fn of(fd: RawFd) -> Option<Token> {
        let mut t = [0u32; 8];
        // SAFETY: an audit token is eight numbers of 32 bits, which is the room that is given.
        (unsafe { so_peer_token(fd, t.as_mut_ptr()) } != 0).then_some(Token(t))
    }
}

/// Watches a program, and notices when it ends, starts another one, or turns into another one. It
/// is a kernel event queue.
pub struct Watch(OwnedFd);

impl Watch {
    /// Starts to watch process `pid`. Returns `None` if it has ended already.
    pub fn of(pid: i32) -> Option<Watch> {
        // SAFETY: this takes no argument and returns a new file descriptor.
        let q = unsafe { libc::kqueue() };
        if q < 0 {
            return None;
        }
        // SAFETY: the descriptor was just made, and nothing else owns it.
        let q = unsafe { OwnedFd::from_raw_fd(q) };
        let ask = libc::kevent {
            ident: pid as usize,
            filter: libc::EVFILT_PROC,
            flags: libc::EV_ADD | libc::EV_CLEAR,
            fflags: libc::NOTE_EXIT | libc::NOTE_FORK | libc::NOTE_EXEC,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        // SAFETY: this reads the one event it is told of, and writes none.
        let rc = unsafe {
            libc::kevent(
                q.as_raw_fd(),
                &ask,
                1,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
            )
        };
        (rc == 0).then_some(Watch(q))
    }

    /// Returns whether the program ended, started another one or turned into another one within
    /// `wait`. If the watch itself fails, that counts too, since nothing more would be noticed.
    pub fn over(&self, wait: Duration) -> bool {
        !matches!(self.heard(wait), Ok(None))
    }

    /// Returns whether the program ended within `wait`, whatever else it did before.
    pub fn ended(&self, wait: Duration) -> bool {
        let until = Instant::now() + wait;
        while let Ok(Some(what)) = self.heard(until.saturating_duration_since(Instant::now())) {
            if what & libc::NOTE_EXIT != 0 {
                return true;
            }
        }
        false
    }

    /// Waits up to `wait` for the next event, and returns its flags, or `None` if nothing happened.
    fn heard(&self, wait: Duration) -> std::io::Result<Option<u32>> {
        // SAFETY: a `kevent` consists of numbers and a pointer that may be null, so all zeros is a
        // valid value.
        let mut got: libc::kevent = unsafe { std::mem::zeroed() };
        let wait = libc::timespec {
            tv_sec: wait.as_secs() as i64,
            tv_nsec: i64::from(wait.subsec_nanos()),
        };
        // SAFETY: this writes at most the one event that there is room for.
        let n =
            unsafe { libc::kevent(self.0.as_raw_fd(), std::ptr::null(), 0, &mut got, 1, &wait) };
        match n {
            0 => Ok(None),
            1.. => Ok(Some(got.fflags)),
            _ => match std::io::Error::last_os_error() {
                // A signal ended the wait early. That counts as nothing having happened.
                e if e.kind() == std::io::ErrorKind::Interrupted => Ok(None),
                e => Err(e),
            },
        }
    }
}

/// Returns whether the other end of socket `fd` is closed, also if something in the socket is still
/// unread.
pub fn hung_up(fd: RawFd) -> bool {
    let mut p = libc::pollfd {
        fd,
        // macOS reports this only if it is asked for.
        events: libc::POLLHUP,
        revents: 0,
    };
    // SAFETY: this is given one `pollfd`, which lives for the whole call, and does not wait.
    let said = unsafe { libc::poll(&mut p, 1, 0) };
    said > 0 && p.revents & (libc::POLLHUP | libc::POLLERR) != 0
}

/// Returns the name of the app that program `pid` was started from, or else the name of the program
/// that started it.
///
/// This is only a hint for the user, since a program can choose what it is called.
pub fn started_by(pid: i32) -> Option<String> {
    let mut at = parent(pid)?;
    let mut nearest = None;
    // Go from each program to the one that started it, until one of them lies in an app.
    for _ in 0..32 {
        let path = path_of(at)?;
        if let Some(app) = path
            .split('/')
            .find_map(|p| p.strip_suffix(".app"))
            .filter(|a| !a.is_empty())
        {
            return Some(tidy(app));
        }
        nearest = nearest.or_else(|| path.rsplit('/').next().map(tidy));
        match parent(at) {
            Some(p) if p > 1 => at = p,
            _ => break,
        }
    }
    nearest
}

/// Returns `s` with only letters, digits and a few signs, and at most 40 characters, so that a name
/// can't disturb the text it stands in.
fn tidy(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric() || " -_.".contains(*c))
        .take(40)
        .collect()
}

/// Returns the number of the process that started `pid`.
fn parent(pid: i32) -> Option<i32> {
    // SAFETY: this consists of plain numbers and characters, so all zeros is a valid value.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of_val(&info) as i32;
    // SAFETY: this writes at most `size` bytes, which is the size of `info`.
    let n = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            std::ptr::addr_of_mut!(info).cast(),
            size,
        )
    };
    (n == size).then_some(info.pbi_ppid as i32)
}

/// Returns the path of the program that process `pid` runs.
fn path_of(pid: i32) -> Option<String> {
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: this writes to `buf` at most as many bytes as `buf` has.
    let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    (n > 0).then(|| String::from_utf8_lossy(buf.get(..n as usize).unwrap_or_default()).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;
    use std::sync::Mutex;

    /// A program that is started while a pair of sockets is made can inherit a copy of one end,
    /// which then stays open as long as the program runs. So the tests that do either take turns.
    static TURNS: Mutex<()> = Mutex::new(());

    #[test]
    fn this_program_is_itself_and_no_other() {
        let (a, _b) = UnixStream::pair().unwrap();
        let me = std::env::current_exe().unwrap();
        assert_eq!(
            is(a.as_raw_fd(), "anything", &me),
            Some(std::process::id() as i32)
        );
        assert_eq!(is(a.as_raw_fd(), "anything", Path::new("/bin/ls")), None);
        assert_eq!(is(a.as_raw_fd(), "anything", Path::new("/nowhere")), None);
    }

    #[test]
    fn an_end_let_go_of_is_told_also_with_something_unread() {
        use std::io::Write;
        let _turn = TURNS.lock().unwrap();
        let (a, mut b) = UnixStream::pair().unwrap();
        assert!(!hung_up(a.as_raw_fd()));
        b.write_all(b"unread").unwrap();
        assert!(!hung_up(a.as_raw_fd()));
        drop(b);
        assert!(hung_up(a.as_raw_fd()));
    }

    #[test]
    fn a_program_that_ends_or_starts_another_is_over() {
        let _turn = TURNS.lock().unwrap();
        let mut quiet = std::process::Command::new("/bin/sleep")
            .arg("5")
            .spawn()
            .unwrap();
        let w = Watch::of(quiet.id() as i32).unwrap();
        assert!(!w.over(Duration::from_millis(100)));
        quiet.kill().unwrap();
        assert!(w.over(Duration::from_secs(3)));
        let _ = quiet.wait();

        let mut sh = std::process::Command::new("/bin/sh")
            .args(["-c", "sleep 0.3; /bin/sleep 1; true"])
            .spawn()
            .unwrap();
        let w = Watch::of(sh.id() as i32).unwrap();
        assert!(w.over(Duration::from_secs(3)), "it started another");
        let w = Watch::of(sh.id() as i32).unwrap();
        assert!(!w.ended(Duration::from_millis(100)), "it still runs");
        let _ = sh.kill();
        assert!(w.ended(Duration::from_secs(3)));
        let _ = sh.wait();
        assert!(Watch::of(i32::MAX - 1).is_none());
        assert!(started_by(std::process::id() as i32).is_some());
    }
}
