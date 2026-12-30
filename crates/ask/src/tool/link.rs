// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Connects to the SealedOff app and carries requests to it, one at a time.
//!
//! Any program of the same Mac user can put a socket of its own where SealedOff's should be. So the
//! program at the other end is checked when the connection opens and again after every message, and
//! no request is sent until the app has answered once and passed that check.
//!
//! How it works:
//! 1. [`Link::open`] connects, checks the other end and sends the first message, a [`Hello`].
//! 2. The app asks the user for Touch ID. Its first answer says that it is waiting, or refuses.
//! 3. [`Link::ask`] sends a request, with an open file beside it if a Space file is offered, and
//!    reads until the answer comes.
//!
//! Where it fits:
//! - Used by `mod.rs`, which keeps the connection for as long as it lasts, and by `mcp.rs`, which
//!   can end it from another thread.
//! - The app's end is `crates/host/src/control/serve.rs`. The messages are in `crates/control`;
//!   the check of the other program is in `crates/peer-macos`.

use sealedoff_control::wire::{self, Hello, Request};
use sealedoff_control::{frame, table, Code, Refusal};
use serde_json::Value;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

/// The bundle identifier with which SealedOff's engine is signed, as in `crates/api`.
const ENGINE: &str = "com.defoai.sealedoff.engine";

/// Returns the folder in which the app keeps its sockets, one for each Mac user.
fn dir() -> PathBuf {
    // SAFETY: `getuid` takes no arguments and cannot fail.
    let me = unsafe { libc::getuid() };
    PathBuf::from(format!("/tmp/sealedoff-{me}"))
}

/// Returns the path of the socket on which SealedOff listens.
///
/// A development build uses a socket of its own, as the development build of the app does. Only a
/// development build lets the environment change the path.
pub fn socket() -> PathBuf {
    #[cfg(debug_assertions)]
    if let Some(p) = std::env::var_os("SEALEDOFF_ASK_SOCK") {
        return PathBuf::from(p);
    }
    dir().join(if cfg!(debug_assertions) {
        "ask-dev.sock"
    } else {
        "ask.sock"
    })
}

/// Reads the word that the app leaves in a file beside its socket: `on`, or why nobody answers
/// there.
///
/// Any program of the user could write this file, so the word only helps to choose a sentence. A
/// word that is not on the fixed list counts as none.
pub fn word() -> Option<&'static str> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(socket().with_extension("state"))
        .ok()?;
    let mut s = String::new();
    f.take(16).read_to_string(&mut s).ok()?;
    ["on", "off", "terms", "first-run", "no-touch-id"]
        .into_iter()
        .find(|w| *w == s.trim())
}

/// Returns the refusal for a socket on which nobody answers, with the reason the app left behind.
fn not_there() -> Refusal {
    match word() {
        Some("off") => Code::Off,
        Some("terms") => Code::Terms,
        Some("first-run") => Code::FirstRun,
        Some("no-touch-id") => Code::NoTouchId,
        _ => Code::NotOpen,
    }
    .into()
}

/// A connection to SealedOff, and whether the app has answered on it yet. Dropping it closes the
/// connection.
pub struct Link(UnixStream, bool);

/// Returns whether the program at the other end of `s` is SealedOff's app.
///
/// A signed build checks the other program's signature. An unsigned build can only compare that
/// program with the app bundle this tool lies in. An unsigned build outside any bundle has nothing
/// to compare with and accepts every program, so it never refuses with AS-112.
fn genuine(s: &UnixStream) -> bool {
    // The tool lies in `SealedOff.app/Contents/Resources/`, so the bundle is three folders up.
    let app = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .ok()
        .and_then(|e| e.ancestors().nth(3).map(PathBuf::from))
        .filter(|a| a.extension().is_some_and(|e| e == "app"));
    match app {
        Some(app) => sealedoff_peer_macos::is(s.as_raw_fd(), ENGINE, &app).is_some(),
        None if sealedoff_peer_macos::signed() => {
            sealedoff_peer_macos::is(s.as_raw_fd(), ENGINE, &PathBuf::from("/")).is_some()
        }
        None => true,
    }
}

/// Returns whether SealedOff listens now. Nothing is sent, so the user is not asked for anything.
pub fn listening() -> bool {
    UnixStream::connect(socket()).is_ok_and(|s| genuine(&s))
}

impl Link {
    /// Connects to SealedOff, after checking that the program that answers is SealedOff.
    ///
    /// `once` tells the app that the connection ends after one request, as it does for a command in
    /// a shell. Fails with the reason why nobody answers, or with `NotSealedOff`.
    pub fn open(once: bool) -> Result<Link, Refusal> {
        let s = UnixStream::connect(socket()).map_err(|_| not_there())?;
        if !genuine(&s) {
            return Err(Code::NotSealedOff.into());
        }
        let hello = Hello {
            table: table::print(),
            once,
        };
        let v = serde_json::to_vec(&hello).map_err(|_| Refusal::from(Code::NotUnderstood))?;
        let mut link = Link(s, false);
        frame::write(&mut link.0, &v).map_err(|_| Refusal::from(Code::Ended))?;
        Ok(link)
    }

    /// Returns a second handle on the same connection, with which another thread can end it.
    pub fn hand(&self) -> Option<UnixStream> {
        self.0.try_clone().ok()
    }

    /// Returns whether the app has answered on this connection and gone on with it. While it has
    /// not, a refusal is about the connection itself, which is then over whatever the code.
    pub fn heard(&self) -> bool {
        self.1
    }

    /// Sends the request `r` and waits for the answer.
    ///
    /// `file` is the open Space file that goes with the request. `meanwhile` is called every few
    /// seconds while the user is being asked. Returns the app's answer, which may be a refusal;
    /// fails if the connection ends, the request is too long, or another program has taken
    /// SealedOff's place.
    pub fn ask(
        &mut self,
        r: &Request,
        file: Option<&std::fs::File>,
        meanwhile: &mut dyn FnMut(),
    ) -> Result<Value, Refusal> {
        let v = serde_json::to_vec(r).map_err(|_| Refusal::from(Code::NotUnderstood))?;
        if v.len() > frame::MAX_FRAME {
            return Err(Code::TooMuch.into());
        }
        // The request is sent only after the app's first message was read and its sender checked.
        // The check at the start shows who made the socket; this one shows who took the connection.
        if !self.1 {
            let first = self.read(meanwhile)?;
            if wire::is_waiting(&first).is_none() {
                return Ok(first);
            }
            self.1 = true;
        }
        // The result of writing is ignored: the app may have refused and closed already, and its
        // reason can still be read.
        let _ = frame::write(&mut self.0, &v);
        if let Some(f) = file {
            let _ = send_file(self.0.as_raw_fd(), f.as_raw_fd());
        }
        // The app may say several times that it is waiting before it answers.
        loop {
            let v = self.read(meanwhile)?;
            if wire::is_waiting(&v).is_none() {
                return Ok(v);
            }
            meanwhile();
        }
    }

    /// Reads the app's next message, and calls `meanwhile` every five seconds until one comes. The
    /// message counts only if the other end is still SealedOff once it has been read.
    fn read(&mut self, meanwhile: &mut dyn FnMut()) -> Result<Value, Refusal> {
        while !readable(self.0.as_raw_fd(), Duration::from_secs(5)) {
            meanwhile();
        }
        let ended = || Refusal::from(Code::Ended);
        let b = frame::read(&mut self.0).map_err(|_| ended())?;
        if !genuine(&self.0) {
            // If the other end has closed by now, macOS can't name its program. That is an ended
            // connection, not a false SealedOff.
            return Err(match sealedoff_peer_macos::hung_up(self.0.as_raw_fd()) {
                true => ended(),
                false => Code::NotSealedOff.into(),
            });
        }
        serde_json::from_slice(&b).map_err(|_| ended())
    }
}

/// Waits up to `wait` until `fd` has something to read or has been closed. Returns false only if
/// the time ran out: after an error it returns true, and the read that follows reports it.
fn readable(fd: RawFd, wait: Duration) -> bool {
    let mut p = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: `p` is one valid `pollfd`, and it outlives the call.
    let n = unsafe { libc::poll(&mut p, 1, wait.as_millis() as i32) };
    n != 0
}

/// Sends the open descriptor `file` over the socket `to`, beside a single byte, because a message
/// must hold at least one. Returns whether it was sent.
fn send_file(to: RawFd, file: RawFd) -> bool {
    let mut byte = *b"F";
    let mut io = libc::iovec {
        iov_base: byte.as_mut_ptr().cast(),
        iov_len: 1,
    };
    /// The size of what is handed over: one descriptor.
    const ONE: u32 = std::mem::size_of::<RawFd>() as u32;
    // Room for the message's header and one descriptor. macOS needs 16 bytes, and this is twice
    // that; the size is checked again below.
    let mut space = [0u64; 4];
    // SAFETY: a `msghdr` is only numbers and pointers that may be null, so all zeroes is a valid
    // value.
    let mut m: libc::msghdr = unsafe { std::mem::zeroed() };
    m.msg_iov = &mut io;
    m.msg_iovlen = 1;
    m.msg_control = space.as_mut_ptr().cast();
    // SAFETY: `m` points at `io`, `byte` and `space`, which outlive the call. `space` is checked to
    // hold the header and one descriptor before either is written, and is aligned for a header
    // because it is made of `u64`s.
    unsafe {
        m.msg_controllen = libc::CMSG_SPACE(ONE);
        let c = libc::CMSG_FIRSTHDR(&m);
        if c.is_null() || m.msg_controllen as usize > std::mem::size_of_val(&space) {
            return false;
        }
        (*c).cmsg_level = libc::SOL_SOCKET;
        (*c).cmsg_type = libc::SCM_RIGHTS;
        (*c).cmsg_len = libc::CMSG_LEN(ONE);
        std::ptr::write_unaligned(libc::CMSG_DATA(c).cast::<RawFd>(), file);
        libc::sendmsg(to, &m, 0) == 1
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sealedoff_control::wire::Verb;

    /// A refusal that comes before the app has answered means the connection was never let in. The
    /// same refusal on a connection that was let in does not end it.
    #[test]
    fn one_refused_at_the_door_was_never_let_in_whatever_the_code() {
        if sealedoff_peer_macos::signed() {
            return; // The check of the other end would fail: it is this test, not SealedOff.
        }
        // Writes a message as the app would.
        let say = |s: &mut UnixStream, v: &Value| {
            frame::write(s, &serde_json::to_vec(v).unwrap()).unwrap();
        };
        let r = Request {
            verb: Verb::Show,
            with: serde_json::json!({"what": "spaces"}),
        };
        let refused = wire::refused(&[Code::OtherQuestion.into()]);

        // The app refuses at once.
        let (mut app, tool) = UnixStream::pair().unwrap();
        say(&mut app, &refused);
        let mut l = Link(tool, false);
        assert_eq!(l.ask(&r, None, &mut || ()).unwrap(), refused);
        assert!(!l.heard());

        // The app first asks for Touch ID, and refuses only then.
        let (mut app, tool) = UnixStream::pair().unwrap();
        say(&mut app, &wire::waiting(wire::Waiting::Finger));
        say(&mut app, &refused);
        let mut l = Link(tool, false);
        assert_eq!(l.ask(&r, None, &mut || ()).unwrap(), refused);
        assert!(l.heard());
    }
}
