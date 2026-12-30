// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Starts the listener for a Space from SealedOff's app, and makes sure that it ends.
//!
//! The listener is started by macOS as an app, not as a child process. So nothing connects the two
//! at first: the listener calls back on a socket, and must prove that it is the program that was
//! started. When a Space stops listening, the microphone must really be closed. So a thread waits
//! until the process has ended, and kills it if it does not end by itself.
//!
//! How it works:
//! 1. [`Host::listen`] makes a socket in a private folder, and has macOS start the listener with
//!    the socket's path.
//! 2. A thread waits for the call and checks who it comes from ([`call`]).
//! 3. The thread gives the listener the link to the Space, tells it regularly that SealedOff still
//!    runs, and reports what the listener says ([`attend`]).
//! 4. When listening ends, the thread waits for the process to end ([`see_it_end`]).
//!
//! Where it fits:
//! - The engine calls this through the trait `ListenHost`.
//! - The other end of the socket is `listen.rs`; `listen.m` starts the app and lists the
//!   microphones.

use crate::{mac, says, BEAT, MAX_ID};
use sealedoff_hypervisor::process::send_fd;
use sealedoff_hypervisor::{Ear, ListenHost, Listener, PlatformError};
use sealedoff_peer_macos::Watch;
use std::ffi::{CStr, CString};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

/// The listener's bundle id in a release, as `scripts/listen-app.sh` writes it. A development build
/// has another one, and there the listener is known by its place on the disk.
const LISTENER: &str = "com.defoai.sealedoff.microphone";
/// How long the listener has to start and call.
const TIME_TO_START: Duration = Duration::from_secs(5);
/// How long the listener has to end by itself, before it is killed.
const TIME_TO_END: Duration = Duration::from_millis(300);

/// A microphone of the Mac, with the id and the name that macOS has for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Microphone {
    pub id: String,
    pub name: String,
}

/// Returns the Mac's microphones, beginning with the one that the Mac uses. This opens none, and
/// macOS asks the user nothing.
pub fn microphones() -> Vec<Microphone> {
    // SAFETY: the function returns a new C string or null. The string is copied, and then freed
    // once.
    let text = unsafe {
        let p = mac::so_microphones();
        if p.is_null() {
            return Vec::new();
        }
        let s = CStr::from_ptr(p).to_string_lossy().into_owned();
        libc::free(p.cast());
        s
    };
    text.lines()
        .filter_map(|l| l.split_once('\t'))
        .map(|(id, name)| Microphone {
            id: id.into(),
            name: name.into(),
        })
        .collect()
}

/// Starts listeners, and knows those that run.
pub struct Host {
    /// The listener's app bundle.
    pub app: PathBuf,
    /// A folder that only this user can open, for the sockets on which listeners call.
    pub folder: PathBuf,
    /// The listeners that may still run, for [`Self::end_all`].
    running: Mutex<Vec<Weak<State>>>,
}

impl Host {
    /// Makes a host for the listener in the bundle `app`, with its sockets in `folder`.
    pub fn new(app: PathBuf, folder: PathBuf) -> Self {
        Host {
            app,
            folder,
            running: Mutex::default(),
        }
    }
}

/// Called with what the listener reports.
type Say = Arc<dyn Fn(Ear) + Send + Sync>;

/// What the thread of a listener shares with its [`Handle`]: whether the listener is to end, and
/// whether it has.
#[derive(Default)]
struct State {
    end: AtomicBool,
    gone: AtomicBool,
}

/// One listener, as the engine holds it. Dropping it ends the listener.
struct Handle(Arc<State>);

impl Listener for Handle {
    fn end(&mut self) {
        self.0.end.store(true, Ordering::SeqCst);
    }
    fn gone(&mut self) -> bool {
        self.0.gone.load(Ordering::SeqCst)
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.end();
    }
}

/// Returns path `p` as a C string.
fn c_path(p: &Path) -> std::io::Result<CString> {
    CString::new(p.as_os_str().as_bytes()).map_err(Into::into)
}

impl ListenHost for Host {
    /// Starts a listener for the sound card at the other end of `link`. `microphone` is the id of
    /// the one to open, or `None` for the one that the Mac uses.
    ///
    /// Returns before the listener has started. `say` is called from another thread with what
    /// happens.
    fn listen(
        &self,
        link: OwnedFd,
        microphone: Option<&str>,
        say: Say,
    ) -> Result<Box<dyn Listener>, PlatformError> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let failed = |e: std::io::Error| PlatformError::Backend(format!("sealedoff-listen: {e}"));
        // Make the socket. Each listener has one of its own.
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let at = self.folder.join(format!("ear-{}-{n}", std::process::id()));
        let _ = std::fs::remove_file(&at);
        let door = UnixListener::bind(&at).map_err(failed)?;
        door.set_nonblocking(true).map_err(failed)?;
        let app = c_path(&self.app).map_err(failed)?;
        let bundle = self.app.clone();
        let place = c_path(&at).map_err(failed)?;
        // macOS asks for the microphone in the language that SealedOff is set to.
        let language = CString::new(sealedoff_words::Words::load().tag()).unwrap_or_default();
        let microphone = microphone.unwrap_or_default().to_string();
        // Note the listener, and forget those that have ended.
        let state = Arc::new(State::default());
        {
            let mut r = self.running.lock().unwrap_or_else(|e| e.into_inner());
            r.retain(|s| s.strong_count() > 0);
            r.push(Arc::downgrade(&state));
        }
        let s = state.clone();
        // The user may take a while to answer macOS, so a thread does the rest.
        std::thread::spawn(move || {
            // SAFETY: the three C strings outlive the call, which copies them.
            unsafe { mac::so_open_app(app.as_ptr(), place.as_ptr(), language.as_ptr()) };
            let came = call(&door, &bundle, &s);
            let _ = std::fs::remove_file(&at);
            drop(door);
            match came {
                Some((sock, program)) => {
                    if attend(sock, link, &microphone, &say, &s).is_err()
                        && !s.end.load(Ordering::SeqCst)
                    {
                        say(Ear::Failed);
                    }
                    see_it_end(&program);
                }
                None if s.end.load(Ordering::SeqCst) => {}
                None => say(Ear::Failed),
            }
            s.gone.store(true, Ordering::SeqCst);
        });
        Ok(Box::new(Handle(state)))
    }

    /// Tells every listener to end. Their threads notice it within a few milliseconds.
    fn end_all(&self) {
        let r = self.running.lock().unwrap_or_else(|e| e.into_inner());
        for s in r.iter().filter_map(Weak::upgrade) {
            s.end.store(true, Ordering::SeqCst);
        }
    }
}

/// The process of a listener. A process number alone is not enough to kill it later, since macOS
/// could have given the number to another program by then. The watch shows whether it is still the
/// same one.
struct Program {
    pid: i32,
    watch: Watch,
}

impl Program {
    /// Returns the process at the other end of `sock` if it is the listener in the bundle `app`.
    /// The check is made again after the watch has begun, so that the watch surely belongs to that
    /// process.
    fn at(sock: &UnixStream, app: &Path) -> Option<Program> {
        let is = || sealedoff_peer_macos::is(sock.as_raw_fd(), LISTENER, app);
        let pid = is()?;
        let watch = Watch::of(pid)?;
        (is() == Some(pid)).then_some(Program { pid, watch })
    }
}

/// Waits for the listener to call on `door`, and returns the connection. A call from any other
/// program is not answered. Returns `None` if the listener is told to end, or does not call in
/// time.
fn call(door: &UnixListener, app: &Path, state: &State) -> Option<(UnixStream, Program)> {
    let until = Instant::now() + TIME_TO_START;
    while Instant::now() < until && !state.end.load(Ordering::SeqCst) {
        if let Ok((sock, _)) = door.accept() {
            match Program::at(&sock, app) {
                None => eprintln!("SealedOff: a caller that is not the listener, or was gone at once, got no answer"),
                Some(p) => return Some((sock, p)),
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    None
}

/// Serves the listener until it is told to end, which returns `Ok`, or until the connection fails.
fn attend(
    mut sock: UnixStream,
    link: OwnedFd,
    microphone: &str,
    say: &Say,
    state: &State,
) -> std::io::Result<()> {
    if microphone.len() > MAX_ID {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    sock.set_nonblocking(false)?;
    sock.set_write_timeout(Some(BEAT))?;
    // The listener first checks who is at this end, and then says that it is ready. If it never
    // does, it is ended.
    sock.set_read_timeout(Some(TIME_TO_START))?;
    let mut first = [0u8];
    sock.read_exact(&mut first)?;
    if first[0] != says::READY {
        return Err(std::io::ErrorKind::InvalidData.into());
    }
    // Give it the link to the Space, and the id of the microphone.
    send_fd(&sock, link.as_raw_fd()).map_err(std::io::Error::other)?;
    sock.write_all(&(microphone.len() as u16).to_le_bytes())?;
    sock.write_all(microphone.as_bytes())?;
    sock.set_read_timeout(Some(Duration::from_millis(20)))?;
    // Tell it every [`BEAT`] that SealedOff still runs, and pass on what it reports.
    let mut beat = Instant::now();
    loop {
        if state.end.load(Ordering::SeqCst) {
            return Ok(());
        }
        if beat.elapsed() >= BEAT {
            beat = Instant::now();
            sock.write_all(&[1])?;
        }
        let mut b = [0u8];
        match sock.read(&mut b) {
            Ok(0) => return Err(std::io::ErrorKind::UnexpectedEof.into()),
            Ok(_) => match b[0] {
                says::OPEN => say(Ear::Open),
                says::REFUSED => say(Ear::Refused),
                says::GONE => say(Ear::Gone),
                _ => say(Ear::Failed),
            },
            Err(e) if matches!(e.raw_os_error(), Some(libc::EAGAIN | libc::EINTR)) => {}
            Err(e) => return Err(e),
        }
    }
}

/// Waits until the process has ended, and kills it if it does not end by itself. The connection is
/// closed already.
///
/// The last wait has no limit: only when the process has ended is the microphone surely closed.
fn see_it_end(program: &Program) {
    if program.watch.ended(TIME_TO_END) {
        return;
    }
    // SAFETY: this is a plain system call. The watch has not seen the process end, so the number
    // still belongs to it.
    unsafe { libc::kill(program.pid, libc::SIGKILL) };
    while !program.watch.ended(Duration::from_secs(1)) {}
}
