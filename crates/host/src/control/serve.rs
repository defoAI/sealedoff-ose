// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs the socket that assistants connect to: checks who connects, asks the user to let them in,
//! and answers their requests.
//!
//! Any program of the same Mac user can open this socket. Only `sealedoff-ask`, as shipped in this
//! app, gets an answer, and the check is repeated for every request. A yes counts only for the
//! process that was there when Touch ID was asked for, which is watched until its connection ends.
//!
//! How it works:
//! 1. [`listen`] accepts connections, each on a thread of its own and only so many at once.
//! 2. [`begin`] checks the program at the other end and reads its first message.
//! 3. [`meet`] takes a turn, asks for Touch ID, and lets the connection in or refuses it.
//! 4. [`requests`] reads one request after another. [`request`] hands each to `views.rs` or
//!    `acts/`.
//! 5. The connection ends when the tool hangs up, its process ends, or its time is over.
//!
//! Where it fits:
//! - `mod.rs` starts and stops the listening thread, and holds the state that is used here.
//! - `acts/` uses [`asking`], [`asked`] and [`stands`] around every question it puts to the user.
//! - Checking the program behind a socket is in `crates/peer-macos`. The frames are in
//!   `crates/control`.

use super::{acts, finger, held, keep_answer, state, views, with_engine, words, Conn};
use super::{FINGER, IDLE_BEFORE_CLOSE, MOST_ASSISTANTS};
use crate::engine::App;
use crate::shell::Handle;
use crate::util::unix_now;
use sealedoff_control::wire::{self, Hello, Request, Verb, Waiting};
use sealedoff_control::{frame, table, Code, Refusal};
use sealedoff_engine::assistants::Said;
use sealedoff_keys_apple::Finger;
use sealedoff_peer_macos::{hung_up, Watch};
use serde_json::Value;
use std::fs::File;
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The most connections that may be open without having sent their first message, so that a program
/// that only opens connections can't use up every thread.
const UNSAID: usize = 16;
/// The most threads for connections of every kind: new ones, those that were let in, and those that
/// only wait for the tool to hang up.
const THREADS: usize = 32;

/// Writes `word` in a file beside the socket, where it tells the tool why nobody answers. `None`
/// removes the file. The word is only information: it grants nothing.
pub(super) fn leave_word(word: Option<&str>) {
    let Ok(at) = super::socket().map(|p| p.with_extension("state")) else {
        return;
    };
    let _ = std::fs::remove_file(&at);
    if let Some(w) = word {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&at);
        if let Ok(mut f) = f {
            let _ = f.write_all(w.as_bytes());
        }
    }
}

/// Opens the socket for this Mac user alone, and serves whoever connects until `stop` is set.
///
/// Each connection gets a thread of its own, up to [`UNSAID`] and [`THREADS`]; more are closed at
/// once.
pub(super) fn listen(handle: &Handle, stop: Arc<AtomicBool>) -> std::io::Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let at = super::socket()?;
    let _ = std::fs::remove_file(&at);
    let door = UnixListener::bind(&at)?;
    std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o600))?;
    door.set_nonblocking(true)?;
    let is = std::fs::symlink_metadata(&at)?;
    state(|s| s.at = Some((is.dev(), is.ino())));
    let h = *handle;
    let unsaid = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let all = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    thread("assistants", move || {
        while !stop.load(Ordering::SeqCst) {
            match door.accept() {
                Ok((s, _)) => {
                    if unsaid.load(Ordering::SeqCst) >= UNSAID
                        || all.load(Ordering::SeqCst) >= THREADS
                    {
                        continue;
                    }
                    unsaid.fetch_add(1, Ordering::SeqCst);
                    all.fetch_add(1, Ordering::SeqCst);
                    let (h, done, gone) = (h, unsaid.clone(), all.clone());
                    let began = thread("assistant", move || {
                        let first = begin(&s);
                        done.fetch_sub(1, Ordering::SeqCst);
                        if let Some((peer, hello)) = first {
                            meet(&h, &s, peer, &hello);
                            linger(&s);
                        }
                        gone.fetch_sub(1, Ordering::SeqCst);
                    });
                    if began.is_err() {
                        unsaid.fetch_sub(1, Ordering::SeqCst);
                        all.fetch_sub(1, Ordering::SeqCst);
                    }
                }
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    })
}

/// Runs `f` on a new thread called `name`. If macOS can't give another thread this returns an
/// error, where `std::thread::spawn` would panic.
pub(super) fn thread(name: &str, f: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(f)
        .map(|_| ())
}

/// Keeps the connection open until the tool hangs up, for five seconds at most. After it has read
/// the answer, the tool checks once more which program is at this end.
fn linger(s: &UnixStream) {
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(5) && !hung_up(s.as_raw_fd()) {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Returns whether the socket file is still the one we made. Any program of the same user can
/// remove it and put its own in its place.
pub(super) fn door_stands() -> bool {
    use std::os::unix::fs::MetadataExt;
    let is = super::socket()
        .and_then(std::fs::symlink_metadata)
        .ok()
        .map(|m| (m.dev(), m.ino()));
    is.is_some() && is == state(|s| s.at)
}

/// The program at the other end of a connection: its process id, and a watch that reports when it
/// ends.
struct Peer {
    pid: i32,
    watch: Watch,
}

/// Returns the process id of the program at the other end, if it is the `sealedoff-ask` that this
/// app ships.
fn is_the_tool(s: &UnixStream) -> Option<i32> {
    let tool = crate::engine::ask_tool().ok()?;
    sealedoff_peer_macos::is(s.as_raw_fd(), "sealedoff-ask", &tool)
}

/// Returns whether the Mac's screen is locked. A journey is never disturbed by that.
fn locked() -> bool {
    !crate::journeys::enabled() && sealedoff_platform_macos::screen_is_locked()
}

/// Checks that the other end is `sealedoff-ask`, and reads its first message. Returns `None` for
/// any other program, which gets no answer at all.
fn begin(s: &UnixStream) -> Option<(Peer, Hello)> {
    s.set_nonblocking(false).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    s.set_write_timeout(Some(Duration::from_secs(10))).ok()?;
    let pid = is_the_tool(s)?;
    let watch = Watch::of(pid)?;
    let b = frame::read(&mut &*s).ok()?;
    let hello: Hello = serde_json::from_slice(&b).ok()?;
    // The process has been watched since before this second check, so the program that sent the
    // message is still the same one.
    (is_the_tool(s) == Some(pid)).then_some((Peer { pid, watch }, hello))
}

/// Sends the answer `v`, or a refusal in its place if it is too big for one frame. Returns whether
/// it was sent.
fn say(s: &UnixStream, v: &Value) -> bool {
    let mut b = serde_json::to_vec(v).unwrap_or_default();
    if b.len() > frame::MAX_FRAME {
        b = serde_json::to_vec(&wire::refused(&[Code::TooMuch.into()])).unwrap_or_default();
    }
    frame::write(&mut &*s, &b).is_ok()
}

/// Sends the refusal `why`.
fn refuse(s: &UnixStream, why: impl Into<Refusal>) {
    say(s, &wire::refused(&[why.into()]));
}

/// Lets a connection in if the user says so with Touch ID, and then answers its requests until it
/// ends.
fn meet(handle: &Handle, s: &UnixStream, peer: Peer, hello: &Hello) {
    let app = handle.state();
    let pid = peer.pid;
    if hello.table != table::print() {
        return refuse(s, Code::OtherBuild);
    }
    if super::rests(app) {
        return refuse(s, Code::Resting);
    }
    // While the Mac is locked nobody is asked and nobody is let in: the touch that unlocks the Mac
    // must not count as a yes to an assistant.
    if locked() {
        return refuse(s, Code::Ended);
    }
    let Ok(hold) = s.try_clone() else {
        return refuse(s, Code::Ended);
    };
    // Only one assistant may ask to connect at a time, so that nobody can slip in on a touch that
    // was meant for another. If a second asks meanwhile, neither is let in.
    let over = Arc::new(AtomicBool::new(false));
    let f = Finger::default();
    let turn = state(|st| {
        if let Some((_, other, _)) = st.connecting.as_ref() {
            other.take_down();
            if let Some(c) = st.connecting.as_mut() {
                c.0 = 0; // marks that a second one asked, which is not a no
            }
            return Err(Code::TwoAtOnce);
        }
        if st.conns.len() >= MOST_ASSISTANTS {
            return Err(Code::TooMany);
        }
        if st.asking.is_some() {
            return Err(Code::OtherQuestion);
        }
        if st.listening.is_none() || super::QUITTING.load(Ordering::SeqCst) {
            return Err(Code::Off);
        }
        st.next += 1;
        st.connecting = Some((st.next, f.clone(), over.clone()));
        Ok(st.next)
    });
    let id = match turn {
        Ok(id) => id,
        Err(c) => return refuse(s, c),
    };
    handle.emit("assistants-changed", ());
    let gone = Arc::new(AtomicBool::new(false));
    let late = Arc::new(AtomicBool::new(false));
    let settled = Arc::new(AtomicBool::new(false));
    // A thread watches the asking program for as long as it is connected. It ends the connection
    // when the program is gone, and takes the dialog down when its time runs out.
    {
        let (over, gone, late, settled) =
            (over.clone(), gone.clone(), late.clone(), settled.clone());
        let (f, fd) = (f.clone(), hold);
        let began = Instant::now();
        let watched = thread("assistant watch", move || {
            while !over.load(Ordering::SeqCst) {
                let waits = !settled.load(Ordering::SeqCst);
                if waits && began.elapsed() > FINGER {
                    late.store(true, Ordering::SeqCst);
                    f.take_down();
                }
                if peer.watch.over(Duration::from_millis(200)) || hung_up(fd.as_raw_fd()) {
                    gone.store(true, Ordering::SeqCst);
                    over.store(true, Ordering::SeqCst);
                    f.take_down();
                    super::end(id);
                    let _ = fd.shutdown(std::net::Shutdown::Both);
                    return;
                }
            }
        });
        if watched.is_err() {
            state(|st| st.connecting = None);
            return refuse(s, Code::Ended);
        }
    }
    // The user is asked. This waits until they answer or the dialog is taken down.
    let t = sealedoff_desktop_macos::Strings::load();
    let by = sealedoff_peer_macos::started_by(pid);
    say(s, &wire::waiting(Waiting::Finger));
    let said = finger(app, &f, &t.t("touch.assistants.connect", &[]));
    settled.store(true, Ordering::SeqCst);
    // The connection is let in only if nothing has changed while the user was asked.
    let let_in = state(|st| {
        let raced = matches!(st.connecting, Some((0, _, _)));
        let mine = matches!(&st.connecting, Some((n, _, _)) if *n == id || *n == 0);
        if mine {
            st.connecting = None;
        }
        if raced {
            return Err(Code::TwoAtOnce);
        }
        if gone.load(Ordering::SeqCst) || over.load(Ordering::SeqCst) || !mine || locked() {
            return Err(Code::Ended);
        }
        match said {
            _ if late.load(Ordering::SeqCst) => Err(Code::NoFinger),
            Said::No => Err(Code::NotConnected),
            Said::Nothing => Err(Code::NoFinger),
            Said::Yes => {
                let stream = s.try_clone().map_err(|_| Code::Ended)?;
                st.conns.insert(
                    id,
                    Conn {
                        since: unix_now(),
                        began: Instant::now(),
                        by: by.clone(),
                        done: 0,
                        stream,
                        over: over.clone(),
                        jobs: Default::default(),
                    },
                );
                Ok(())
            }
        }
    });
    if let Err(c) = let_in {
        over.store(true, Ordering::SeqCst);
        // Every dialog that ended without a yes counts against further questions, even if the
        // asking program left before it was answered. Only a dialog that SealedOff took down itself
        // does not count.
        if c != Code::Ended || gone.load(Ordering::SeqCst) {
            let how = if c == Code::NotConnected {
                Said::No
            } else {
                Said::Nothing
            };
            keep_answer(app, &[], how);
            with_engine(app, |m| m.note_assistant("feed.assistant.refused", None));
        }
        refuse(s, c);
        handle.emit("assistants-changed", ());
        return;
    }
    // From here on the connection counts. The user is told by a notification, unless the tool came
    // for a single command.
    with_engine(app, |m| m.note_assistant("feed.assistant.connected", None));
    if !hello.once {
        words::announce(&t, by.as_deref());
    }
    handle.emit("assistants-changed", ());
    requests(handle, app, s, pid, id, hello.once, &over);
    over.store(true, Ordering::SeqCst);
    state(|st| st.conns.remove(&id));
    with_engine(app, |m| m.note_assistant("feed.assistant.ended", None));
    handle.emit("assistants-changed", ());
}

/// Answers the requests of connection `id` one at a time, until it ends. With `once` it answers a
/// single one.
fn requests(
    handle: &Handle,
    app: &App,
    s: &UnixStream,
    pid: i32,
    id: u64,
    once: bool,
    over: &Arc<AtomicBool>,
) {
    let _ = s.set_read_timeout(Some(IDLE_BEFORE_CLOSE));
    loop {
        let Ok(b) = frame::read(&mut &*s) else { return };
        // Every request must come from the same program, on a connection that is still let in.
        if over.load(Ordering::SeqCst) || is_the_tool(s) != Some(pid) {
            return;
        }
        let out = match serde_json::from_slice::<Request>(&b) {
            Ok(r) => {
                let file = match wire::file_in(&r.with).filter(|_| r.verb != Verb::Show) {
                    Some(_) => match take_file(s) {
                        Some(f) => Some(f),
                        None => return,
                    },
                    None => None,
                };
                request(handle, app, s, id, &r, file)
            }
            Err(_) => wire::refused(&[Code::NotUnderstood.into()]),
        };
        if over.load(Ordering::SeqCst) || !say(s, &out) || once {
            return;
        }
        handle.emit("assistants-changed", ());
    }
}

/// Answers one request. `file` is the open file that came with it, if it offers one.
fn request(
    handle: &Handle,
    app: &App,
    s: &UnixStream,
    id: u64,
    r: &Request,
    file: Option<File>,
) -> Value {
    let out = match r.verb {
        Verb::Show => match sealedoff_control::show(&r.with) {
            Ok(w) => views::show(app, id, &w).map_or_else(|r| wire::refused(&[r]), wire::ok),
            Err(all) => wire::refused(&all),
        },
        verb => match sealedoff_control::changes(&r.with) {
            Ok(all) => {
                let who = acts::Who {
                    handle,
                    app,
                    id,
                    say: &|w| {
                        say(s, &wire::waiting(w));
                    },
                };
                acts::changes(&who, verb, &all, file)
            }
            Err(all) => wire::refused(&all),
        },
    };
    state(|st| {
        if let Some(c) = st.conns.get_mut(&id) {
            c.done = c.done.saturating_add(1);
        }
    });
    out
}

/// The size of the buffer for the file descriptors that come with a message, in `u64`s. macOS
/// passes at most 512 at once, of 4 bytes each, after a header of 12 bytes. The rest is spare.
const FILES_ROOM: usize = 264;

/// Reads the open file that follows a request which offers one. The file comes as a descriptor
/// beside a single byte.
///
/// Returns `None` unless exactly one descriptor came, and it is an ordinary file.
fn take_file(s: &UnixStream) -> Option<File> {
    s.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    let mut byte = [0u8; 1];
    let mut io = libc::iovec {
        iov_base: byte.as_mut_ptr().cast(),
        iov_len: 1,
    };
    // The buffer has room for as many descriptors as can come at once: any that didn't fit would
    // stay open in this process.
    let mut space = [0u64; FILES_ROOM];
    // SAFETY: a `msghdr` is only numbers and pointers that may be null, so all zeroes is a valid
    // value.
    let mut m: libc::msghdr = unsafe { std::mem::zeroed() };
    m.msg_iov = &mut io;
    m.msg_iovlen = 1;
    m.msg_control = space.as_mut_ptr().cast();
    m.msg_controllen = std::mem::size_of_val(&space) as libc::socklen_t;
    // SAFETY: `m` points at `io`, `byte` and `space`, which outlive the call and have the lengths
    // given. `space` is made of `u64`s, so it is aligned for a header. The kernel writes a whole
    // header or none, followed by as many descriptors as the header's length says. Each is new and
    // belongs to this process alone, and each is wrapped in a `File` exactly once.
    let file = unsafe {
        if libc::recvmsg(s.as_raw_fd(), &mut m, 0) != 1 {
            return None;
        }
        let c = libc::CMSG_FIRSTHDR(&m);
        if c.is_null() || (*c).cmsg_level != libc::SOL_SOCKET || (*c).cmsg_type != libc::SCM_RIGHTS
        {
            return None;
        }
        let many = ((*c).cmsg_len as usize).saturating_sub(libc::CMSG_LEN(0) as usize)
            / std::mem::size_of::<RawFd>();
        let from = libc::CMSG_DATA(c).cast::<RawFd>();
        let mut all: Vec<File> = (0..many)
            .map(|i| std::ptr::read_unaligned(from.add(i)))
            .filter(|fd| *fd >= 0)
            .map(|fd| {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                File::from_raw_fd(fd)
            })
            .collect();
        // Exactly one file may be offered. With any other number, all of them are closed.
        match (all.len(), all.pop()) {
            (1, Some(f)) => f,
            _ => return None,
        }
    };
    let _ = s.set_read_timeout(Some(IDLE_BEFORE_CLOSE));
    let ordinary = file.metadata().is_ok_and(|m| m.is_file());
    ordinary.then_some(file)
}

/// Takes the screen for connection `id`'s question, with the Touch ID dialog `f` if there is one,
/// so that whatever ends the connection can take it down.
///
/// Returns false if the connection has ended, the Mac is locked, or another question is on the
/// screen.
pub(super) fn asking(id: u64, f: Option<Finger>) -> bool {
    let mut s = held(&super::STATE);
    let Some(s) = s.as_mut() else { return false };
    let alive = !locked()
        && s.conns
            .get(&id)
            .is_some_and(|c| !c.over.load(Ordering::SeqCst));
    let free = s.asking.as_ref().is_none_or(|(who, _)| *who == id) && s.connecting.is_none();
    if alive && free {
        s.asking = Some((id, f));
    }
    alive && free
}

/// Gives the screen back after connection `id`'s question.
pub(super) fn asked(id: u64) {
    state(|s| {
        if s.asking.as_ref().is_some_and(|(who, _)| *who == id) {
            s.asking = None;
        }
    });
}

/// Returns whether connection `id` is still let in.
pub(super) fn stands(id: u64) -> bool {
    state(|s| {
        s.conns
            .get(&id)
            .is_some_and(|c| !c.over.load(Ordering::SeqCst))
    })
}
