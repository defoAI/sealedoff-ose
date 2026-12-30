// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs one app's window process: starts it, tells it what to draw, reads what it reports, and
//! handles its end.
//!
//! The process draws what a Space sends, so it is not trusted. An event counts only for a window
//! that SealedOff gave to that process. What it claims about the keyboard, and its pastes, count
//! only while macOS says that it is in front.
//!
//! How it works:
//! 1. [`spawn`] starts the process with one end of a socket pair, and three threads for it.
//! 2. The first thread writes the commands waiting in the [`Outbox`].
//! 3. The second reads the socket ([`read`]). It handles answers and claims about the keyboard at
//!    once, and queues everything the user did in [`Events`].
//! 4. The third works through that queue in order ([`event`]). A paste can hold it up with a
//!    question to the user, whose answer may need the second thread.
//! 5. When the socket closes, [`ended`] looks at how the process ended, and closes its windows or
//!    opens them again ([`after`]).
//!
//! Where it fits:
//! - `mod.rs` decides which process a window belongs to and calls [`spawn`]. The process's own side
//!   is `helper.rs`, and the messages are in `wire.rs`.
//! - Events that count are passed to `windowhost.rs`, as if the window were drawn by SealedOff
//!   itself.

use super::{awake, process, router, Key, Look};
use crate::windowhost::{self, Focus};
use crate::wire::{self, Down, Hello, Up};
use sealedoff_hypervisor::process::{private_command, send_fd};
use sealedoff_window_core::compose::Do;
use sealedoff_window_core::keys::Keyboard;
use std::collections::VecDeque;
use std::io::{BufReader, Write};
use std::os::fd::{AsRawFd, IntoRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::ExitStatusExt;
use std::process::Child;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// How long a process stays after its last window closed. An app often closes a splash window
/// before its main window opens, and its icon should not leave the Dock in between.
pub(crate) const LINGER: Duration = Duration::from_secs(2);

/// How long SealedOff waits for a killed process to be gone.
const KILLED: Duration = Duration::from_secs(2);
/// How often SealedOff checks whether a process that is ending has ended.
const POLL: Duration = Duration::from_millis(5);
/// How long the last events of a process, such as the closes of a Quit, may take to be handled
/// before its remaining windows are dealt with. The limit is needed because a paste's question can
/// hold up the thread that handles them.
const LAST_WORDS: Duration = Duration::from_secs(1);

/// How long a new process may take to launch before SealedOff gives up bringing it to the front.
/// Also how long one write to its socket may take.
pub(crate) const READY_WAIT: Duration = Duration::from_secs(5);

/// How long a process may take to end by itself before it is killed.
pub(crate) const END_WAIT: Duration = Duration::from_millis(300);

/// The most commands that may wait for one process, and the most of its events that may wait to be
/// handled. Frames count little, because a newer one replaces an older one.
pub(crate) const MAX_QUEUE: usize = 4096;

/// How many crashes of one app's process within [`CRASH_WINDOW`] are followed by a new process.
pub(crate) const MAX_CRASHES: usize = 3;

/// The time in which crashes are counted together.
pub(crate) const CRASH_WINDOW: Duration = Duration::from_secs(60);

/// The commands that wait to be sent to a process.
#[derive(Default)]
pub(crate) struct Outbox {
    /// The commands, and whether the outbox was ended.
    pub(crate) queue: Mutex<(VecDeque<Down>, bool)>,
    /// Signals a new command, or the end.
    pub(crate) cv: Condvar,
}

/// Returns the window that a command is about, for the commands whose order in a window matters.
pub(crate) fn window_of(d: &Down) -> Option<u32> {
    match d {
        Down::Open { window, .. }
        | Down::Present { window, .. }
        | Down::Resize { window, .. }
        | Down::Field { window, .. }
        | Down::Close { window } => Some(*window),
        _ => None,
    }
}

impl Outbox {
    /// Adds a command. Returns false when too many wait, which means that the process has stopped
    /// reading.
    ///
    /// A frame replaces the frame that was the window's last command, and so does the place for
    /// composed text. A frame never moves ahead of a resize.
    pub(crate) fn push(&self, d: Down) -> bool {
        let mut q = self.queue.lock().unwrap();
        if matches!(d, Down::Present { .. } | Down::Field { .. }) {
            let w = window_of(&d);
            if let Some(last) = q.0.iter_mut().rev().find(|x| window_of(x) == w) {
                if std::mem::discriminant(last) == std::mem::discriminant(&d) {
                    *last = d;
                    return true;
                }
            }
        }
        if q.0.len() >= MAX_QUEUE {
            return false;
        }
        q.0.push_back(d);
        self.cv.notify_one();
        true
    }

    /// Ends the outbox: nothing more is taken from it.
    pub(crate) fn end(&self) {
        self.queue.lock().unwrap().1 = true;
        self.cv.notify_all();
    }

    /// Waits for the next command and returns it. Returns `None` once the outbox was ended.
    pub(crate) fn next(&self) -> Option<Down> {
        let mut q = self.queue.lock().unwrap();
        loop {
            if q.1 {
                return None;
            }
            if let Some(d) = q.0.pop_front() {
                return Some(d);
            }
            q = self.cv.wait(q).unwrap();
        }
    }
}

/// What a process has answered so far.
#[derive(Default)]
pub(crate) struct Heard {
    /// The process has finished launching.
    pub(crate) ready: bool,
    /// How often it answered that it yields the front.
    pub(crate) yields: u64,
    /// It has ended.
    pub(crate) gone: bool,
}

/// What a process claims about the Mac's keyboard: the last of each kind, kept until the process is
/// in front.
#[derive(Default)]
pub(crate) struct Claims {
    /// Its window that has the keyboard.
    window: Option<u32>,
    /// The keyboard layout's id, and whether the keyboard is an ISO one.
    layout: Option<(String, bool)>,
}

/// The sending end of the queue of what the user did in a process's windows.
#[derive(Clone)]
pub(crate) struct Events {
    to: mpsc::Sender<Up>,
    /// How many events have not been taken out yet.
    waiting: Arc<AtomicUsize>,
}

impl Events {
    /// Makes a queue: its sending end, and the events in their order.
    pub(crate) fn new() -> (Self, impl Iterator<Item = Up>) {
        let (to, from) = mpsc::channel();
        let waiting = Arc::new(AtomicUsize::new(0));
        let left = waiting.clone();
        let taken = from.into_iter().inspect(move |_| {
            left.fetch_sub(1, Ordering::SeqCst);
        });
        (Self { to, waiting }, taken)
    }

    /// Adds an event. Returns false when too many wait.
    ///
    /// A question to the user can hold up the thread that handles events while the pointer moves
    /// on. So once the queue is half full, moves without a button held are left out.
    fn say(&self, up: Up) -> bool {
        let n = self.waiting.load(Ordering::SeqCst);
        if n >= MAX_QUEUE {
            return false;
        }
        if n >= MAX_QUEUE / 2 && matches!(up, Up::Pointer { buttons: 0, .. }) {
            return true;
        }
        self.waiting.fetch_add(1, Ordering::SeqCst);
        let _ = self.to.send(up);
        true
    }
}

/// An app's window process, as SealedOff sees it: its socket, the commands that wait for it, and
/// what it has reported.
pub(crate) struct Process {
    /// The Space and the app it belongs to.
    pub(crate) key: Key,
    pub(crate) pid: i32,
    pub(crate) child: Mutex<Child>,
    /// SealedOff's end of the socket. Shutting it down makes the process end.
    pub(crate) sock: UnixStream,
    pub(crate) out: Outbox,
    pub(crate) heard: Mutex<Heard>,
    /// Signals a change in `heard`.
    pub(crate) cv: Condvar,
    /// Which keys are held in its windows. Each process has its own, since a key held in one app
    /// says nothing about another.
    pub(crate) keyboard: Mutex<Option<Keyboard>>,
    /// SealedOff let the process go, so its end is expected.
    pub(crate) released: AtomicBool,
    /// SealedOff killed the process because it hung. That counts as a crash and not as the user's
    /// Force Quit.
    pub(crate) stuck: AtomicBool,
    /// The process was started for a launch whose window has not come yet, so it stays without one.
    pub(crate) held: AtomicBool,
    /// What it claims about the keyboard, until it is in front.
    pub(crate) claims: Mutex<Claims>,
    /// How many pastes a self-test has typed in it. They count, whichever app is in front.
    #[cfg(feature = "self-test")]
    pub(crate) simulated: Mutex<u32>,
    /// A self-test pressed something in it. From then on its keys and clicks count, whichever app
    /// is in front.
    #[cfg(feature = "self-test")]
    pub(crate) pressed: AtomicBool,
    /// When it was started, for the development log.
    pub(crate) began: std::time::Instant,
}

impl Process {
    /// Queues a command for the process. Kills the process if it has stopped reading.
    pub(crate) fn send(&self, d: Down) {
        if !self.out.push(d) {
            sealedoff_devlog::event!(
                Warn,
                "window",
                "-",
                "process {} stopped reading: ended",
                self.pid
            );
            self.kill_stuck();
        }
    }

    /// Kills a process that hangs, or that sends too much.
    pub(crate) fn kill_stuck(&self) {
        let mut child = self.child.lock().unwrap();
        // A process that has ended already keeps its own reason for ending.
        if matches!(child.try_wait(), Ok(None)) {
            self.stuck.store(true, Ordering::SeqCst);
            let _ = child.kill();
        }
    }

    /// Waits until `until` is true of what the process has answered. Returns false when that took
    /// longer than `limit`.
    pub(crate) fn wait(&self, limit: Duration, until: impl Fn(&Heard) -> bool) -> bool {
        let end = Instant::now() + limit;
        let mut h = self.heard.lock().unwrap();
        while !until(&h) {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            h = self.cv.wait_timeout(h, left).unwrap().0;
        }
        true
    }

    /// Lets the process go: it ends by itself when its socket closes.
    pub(crate) fn release(&self) {
        self.released.store(true, Ordering::SeqCst);
        self.out.end();
        let _ = self.sock.shutdown(std::net::Shutdown::Both);
    }

    /// Lets the process go and waits until it is gone; kills it if it takes too long. Its mapping
    /// of the display memory goes with it.
    pub(crate) fn end(&self) {
        self.release();
        if !self.wait(END_WAIT, |h| h.gone) {
            let _ = self.child.lock().unwrap().kill();
            self.wait(KILLED, |h| h.gone);
        }
    }

    /// Returns whether SealedOff gave `window` to this process.
    pub(crate) fn owns(&self, window: u32) -> bool {
        router()
            .windows
            .get(&window)
            .is_some_and(|w| w.key == self.key)
    }

    /// Returns whether this app is in front. May wait for the main thread.
    fn in_front(&self) -> bool {
        windowhost::front() == self.pid || windowhost::front_now() == self.pid
    }

    /// Returns whether a click or a copy key in this app came from the user: the app is in front,
    /// or a self-test pressed something in it.
    pub(crate) fn is_used(&self) -> bool {
        #[cfg(feature = "self-test")]
        if self.pressed.load(Ordering::SeqCst) {
            return true;
        }
        self.in_front()
    }

    /// Accepts what the process claims about the keyboard, if it is in front. `front` is the
    /// process that is.
    ///
    /// A claim can arrive before macOS reports that the front has changed. It is kept until then.
    pub(crate) fn heed_claims(&self, front: i32) {
        if front != self.pid {
            return;
        }
        // The lock is held to the end, so that a window which loses the keyboard meanwhile does not
        // get it back.
        let mut c = self.claims.lock().unwrap();
        if let Some((id, iso)) = c.layout.take() {
            windowhost::layout_seen(&id, iso);
        }
        if let Some(window) = c.window.take() {
            windowhost::key_moved(window, true);
        }
    }

    /// Returns whether a ⌘V in this app came from the user: the app is in front, or a self-test
    /// typed it.
    pub(crate) fn may_paste(&self) -> bool {
        #[cfg(feature = "self-test")]
        {
            let mut typed = self.simulated.lock().unwrap();
            if *typed > 0 {
                *typed -= 1;
                return true;
            }
        }
        let front = self.in_front();
        if !front {
            sealedoff_devlog::event!(
                Warn,
                "paste",
                "-",
                "from an app that is not in front: refused"
            );
        }
        front
    }
}

/// Starts the window process of `key`, and does not wait for it.
///
/// `hello` is its first message, and `view` the descriptor through which it reads the Space's
/// display memory.
pub(crate) fn spawn(
    program: &std::path::Path,
    key: Key,
    hello: &Hello,
    view: &OwnedFd,
) -> std::io::Result<Arc<Process>> {
    // Start the program with its end of the socket pair, and nothing else of SealedOff's.
    let (ours, theirs) = UnixStream::pair()?;
    ours.set_write_timeout(Some(READY_WAIT))?;
    let view = view.try_clone()?;
    let (sock, mut writer) = (ours.try_clone()?, ours.try_clone()?);
    let theirs = theirs.into_raw_fd();
    #[cfg_attr(not(feature = "self-test"), allow(unused_mut))]
    let mut args = sealedoff_words::Words::load().mac_arguments();
    #[cfg(feature = "self-test")]
    if crate::quiet::on() {
        args.push(crate::quiet::ARGUMENT.into());
    }
    let child = private_command(program, &args, theirs)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .spawn();
    // SAFETY: this end was made above and given up by its owner; the child has a copy of its own.
    unsafe { libc::close(theirs) };
    let child = child?;
    let p = Arc::new(Process {
        key,
        pid: child.id() as i32,
        child: Mutex::new(child),
        sock,
        out: Outbox::default(),
        heard: Mutex::default(),
        cv: Condvar::new(),
        keyboard: Mutex::new(None),
        released: AtomicBool::new(false),
        stuck: AtomicBool::new(false),
        held: AtomicBool::new(false),
        claims: Mutex::default(),
        #[cfg(feature = "self-test")]
        simulated: Mutex::new(0),
        #[cfg(feature = "self-test")]
        pressed: AtomicBool::new(false),
        began: std::time::Instant::now(),
    });
    let (events, inbox) = Events::new();
    let (w, r, i) = (p.clone(), p.clone(), p.clone());
    // The first thread writes: the first message, the display memory, then every command.
    //
    // The first message carries an icon, which is more than the socket holds. So the write waits
    // for the process to start and read, and must not hold up the caller, which is opening a
    // window.
    let hello = wire::line(hello);
    std::thread::spawn(move || {
        let mut said = writer
            .write_all(&hello)
            .and_then(|()| send_fd(&writer, view.as_raw_fd()));
        drop(view);
        while said.is_ok() {
            let Some(d) = w.out.next() else { return };
            said = writer.write_all(&wire::line(&d));
        }
        // The process does not read, or it is gone. In both cases the reading thread then sees the
        // socket close.
        w.kill_stuck();
    });
    // The second and the third thread: one handles what the user did, the other reads. Dropping
    // `hearing` tells the reading thread that all events were handled.
    let (hearing, all_heard) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        for up in inbox {
            event(&i, up);
        }
        drop(hearing);
    });
    std::thread::spawn(move || {
        read(&r, ours, events);
        ended(&r, &all_heard);
    });
    Ok(p)
}

/// Reads the messages of `p` until its socket closes or a message is not valid.
///
/// Answers and claims about the keyboard are handled at once. What the user did goes to `events`,
/// in order.
pub(crate) fn read(p: &Process, sock: UnixStream, events: Events) {
    let mut sock = BufReader::new(sock);
    loop {
        let line = match wire::read_line(&mut sock, wire::MAX_UP) {
            Ok(Some(l)) => l,
            Ok(None) | Err(_) => return,
        };
        let Ok(up) = serde_json::from_slice::<Up>(&line) else {
            sealedoff_devlog::event!(
                Warn,
                "window",
                "-",
                "process {} said something unknown: ended",
                p.pid
            );
            return;
        };
        match up {
            Up::Ready => {
                p.heard.lock().unwrap().ready = true;
                let slow = std::time::Duration::from_millis(500);
                sealedoff_devlog::took("window", "-", p.began, slow, || {
                    format!("window process {} ready", p.pid)
                });
                p.cv.notify_all();
            }
            Up::Yielded => {
                p.heard.lock().unwrap().yields += 1;
                p.cv.notify_all();
            }
            // Not queued behind the keys: whether a new window may take the keyboard depends on it.
            Up::KeyWindow { window, has } => {
                if !p.owns(window) {
                    continue;
                }
                let mut c = p.claims.lock().unwrap();
                if has {
                    c.window = Some(window);
                    drop(c);
                    p.heed_claims(windowhost::front());
                } else {
                    c.window = c.window.filter(|w| *w != window);
                    windowhost::key_moved(window, false);
                }
            }
            Up::Layout { id, iso } => {
                p.claims.lock().unwrap().layout = Some((id, iso));
                p.heed_claims(windowhost::front());
            }
            up => {
                if !events.say(up) {
                    sealedoff_devlog::event!(
                        Warn,
                        "window",
                        "-",
                        "process {} says more than anybody can hear: ended",
                        p.pid
                    );
                    return p.kill_stuck();
                }
            }
        }
    }
}

/// Handles something the user did in one of `p`'s windows. It is ignored for a window that is not
/// `p`'s, because it has just closed or never was.
pub(crate) fn event(p: &Arc<Process>, up: Up) {
    match up {
        Up::Key { window, kind, code } if p.owns(window) => {
            let iso = windowhost::layout().iso;
            p.keyboard
                .lock()
                .unwrap()
                .get_or_insert_with(Keyboard::new)
                .set_iso(iso);
            match windowhost::key_event(&p.keyboard, window, kind, code, &|| p.may_paste()) {
                1 => p.send(Down::Hide),
                2 => p.send(Down::Minimize { window }),
                _ => {}
            }
        }
        Up::Pointer {
            window,
            kind,
            x,
            y,
            buttons,
        } if p.owns(window) => windowhost::on_pointer(window, kind, x, y, buttons),
        Up::Resized {
            window,
            width,
            height,
        } if p.owns(window) => {
            if let Some(w) = router().windows.get_mut(&window) {
                if let Down::Open {
                    width: w0,
                    height: h0,
                    ..
                } = &mut w.open
                {
                    (*w0, *h0) = (width, height);
                }
            }
            windowhost::on_resize(window, width, height)
        }
        // Composed text stays in order with the keys, and goes to the window it was typed in. The
        // Space's own checks limit its length.
        Up::Preedit {
            window,
            text,
            from,
            to,
        } if p.owns(window) => windowhost::text(
            window,
            Do::Preedit {
                text: text.0,
                from,
                to,
            },
        ),
        Up::Commit {
            window,
            text,
            replace,
        } if p.owns(window) => windowhost::text(
            window,
            Do::Commit {
                text: text.0,
                replace,
            },
        ),
        Up::Closed { window } if p.owns(window) => gone(p, window),
        Up::Chip { window, key } if p.owns(window) => windowhost::chip_pressed(window, &key),
        _ => {}
    }
}

/// Handles `window` having been closed by the user.
pub(crate) fn gone(p: &Arc<Process>, window: u32) {
    router().windows.remove(&window);
    windowhost::key_moved(window, false);
    windowhost::closed_cb(window);
    linger(p);
}

/// Lets `p` go after [`LINGER`], if it still has no window then.
pub(crate) fn linger(p: &Arc<Process>) {
    let p = p.clone();
    // If no thread can be started the process stays, which is no reason to end SealedOff.
    let _ = std::thread::Builder::new().spawn(move || {
        std::thread::sleep(LINGER);
        {
            let mut r = router();
            let busy = p.held.load(Ordering::SeqCst) || r.windows.values().any(|w| w.key == p.key);
            let current = r.processes.get(&p.key).is_some_and(|x| Arc::ptr_eq(x, &p));
            if busy || !current {
                return;
            }
            r.processes.remove(&p.key);
            // Done while the router is locked, so that no window can be given to the process any
            // more.
            p.release();
        }
        awake();
    });
}

/// What to do with the windows of a process that ended.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum After {
    /// Count them as closed: the user ended the process, or it has crashed too often.
    Closed,
    /// Open them again in a new process: it crashed, or it ended without reporting its windows
    /// closed.
    Again,
    /// Draw them in SealedOff: the process keeps ending before it has launched, for example because
    /// it cannot enter its sandbox.
    Host,
}

/// Decides what to do with the windows of a process that ended.
///
/// `signal` is the signal that ended it, or `None` when it exited by itself or SealedOff killed it
/// because it hung. `ran` says whether it had finished launching, so that it may have drawn what
/// its Space sent. `crashes` counts the recent ones, this one included.
pub(crate) fn after(signal: Option<i32>, ran: bool, crashes: usize) -> After {
    match signal {
        Some(libc::SIGKILL | libc::SIGTERM | libc::SIGINT | libc::SIGHUP) => After::Closed,
        _ if crashes <= MAX_CRASHES => After::Again,
        None if !ran => After::Host,
        // A Space may have found a way to end the process again and again. Its windows must not be
        // drawn in SealedOff then, which has no sandbox and would be ended with them.
        _ => After::Closed,
    }
}

/// Handles the end of `p`, once its socket has closed. `all_heard` closes when all its events were
/// handled.
pub(crate) fn ended(p: &Arc<Process>, all_heard: &mpsc::Receiver<()>) {
    p.out.end();
    // Wait for the process to end, and kill it if it takes too long.
    let since = Instant::now();
    let status = loop {
        let mut child = p.child.lock().unwrap();
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Err(_) => break None,
            Ok(None) if since.elapsed() > END_WAIT => {
                p.stuck.store(true, Ordering::SeqCst);
                let _ = child.kill();
                break child.wait().ok();
            }
            Ok(None) => {}
        }
        drop(child);
        std::thread::sleep(POLL);
    };
    p.heard.lock().unwrap().gone = true;
    p.cv.notify_all();
    if p.released.load(Ordering::SeqCst) {
        return;
    }
    // Let its last events be handled first. Nothing is ever sent on this channel: the wait ends
    // when its other end is dropped.
    let _ = all_heard.recv_timeout(LAST_WORDS);
    // Find the windows it still has, count the crash, and decide.
    let (mine, what) = {
        let mut r = router();
        if r.processes.get(&p.key).is_some_and(|x| Arc::ptr_eq(x, p)) {
            r.processes.remove(&p.key);
        }
        let mut mine: Vec<u32> = r
            .windows
            .iter()
            .filter(|(_, w)| w.key == p.key)
            .map(|(id, _)| *id)
            .collect();
        mine.sort_unstable();
        let now = Instant::now();
        let crashes = r.crashes.entry(p.key.clone()).or_default();
        crashes.retain(|t| now.duration_since(*t) < CRASH_WINDOW);
        if !mine.is_empty() {
            crashes.push(now);
        }
        let n = crashes.len();
        let signal = status
            .and_then(|s| s.signal())
            .filter(|_| !p.stuck.load(Ordering::SeqCst));
        let ran = p.heard.lock().unwrap().ready;
        (mine, after(signal, ran, n))
    };
    for w in &mine {
        windowhost::key_moved(*w, false);
    }
    // Close the windows, or open them again.
    match what {
        _ if mine.is_empty() => {}
        After::Closed => {
            for w in mine {
                router().windows.remove(&w);
                windowhost::closed_cb(w);
            }
        }
        After::Again | After::Host => {
            sealedoff_devlog::event!(
                Error,
                "window",
                "-",
                "process {} ended ({status:?}): its windows open again",
                p.pid
            );
            again(p, &mine, what == After::Host);
        }
    }
    awake();
}

/// Opens `windows` of the ended process `p` again, each with its last frame: in a new process, or
/// in SealedOff when `host` is true or no process can be started.
pub(crate) fn again(p: &Arc<Process>, windows: &[u32], host: bool) {
    let mut r = router();
    let who = r
        .faces
        .get(&p.key)
        .map(|w| (w.face.clone(), w.look.clone(), w.space.clone()));
    let next = match (host, who) {
        (false, Some((face, look, space))) => {
            let l = Look::from(&look);
            process(&mut r, p.key.0, &face, l, &space)
        }
        _ => None,
    };
    for id in windows {
        let Some(w) = r.windows.get(id) else { continue };
        let (open, frame, field) = (w.open.clone(), w.frame.clone(), w.field.clone());
        match &next {
            Some(n) => {
                n.send(open);
                for d in frame.into_iter().chain(field) {
                    n.send(d);
                }
            }
            None => {
                r.windows.remove(id);
                draw_here(&open, frame.as_ref());
                if let Some(Down::Field { window, field }) = field {
                    windowhost::field(window, field);
                }
            }
        }
    }
}

/// Opens a window in SealedOff itself, from the command that opened it in a process, and shows its
/// last frame.
pub(crate) fn draw_here(open: &Down, frame: Option<&Down>) {
    if let Down::Open {
        window,
        width,
        height,
        look,
        tag,
        title,
        ..
    } = open
    {
        let l = Look::from(look);
        windowhost::open(*window, *width, *height, l, tag, title, Focus::Behind);
    }
    if let Some(Down::Present {
        window,
        offset,
        width,
        height,
        stride,
    }) = frame
    {
        windowhost::present(*window, *offset, *width, *height, *stride);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sealedoff_window_core::TextField;

    /// Returns the command that shows a tiny frame of `window` at `offset`.
    fn frame(window: u32, offset: u64) -> Down {
        Down::Present {
            window,
            offset,
            width: 1,
            height: 1,
            stride: 4,
        }
    }

    /// Makes a process that only has to exist, with `window` as its own. Also returns the process's
    /// end of the socket.
    fn made_up(slot: u8, window: u32) -> (Arc<Process>, UnixStream) {
        let child = std::process::Command::new("/bin/sleep").arg("60").spawn();
        let (sock, theirs) = UnixStream::pair().unwrap();
        let child = child.unwrap();
        let key: Key = (slot, "made.up".into());
        let p = Arc::new(Process {
            key: key.clone(),
            pid: child.id() as i32,
            child: Mutex::new(child),
            sock,
            out: Outbox::default(),
            heard: Mutex::default(),
            cv: Condvar::new(),
            keyboard: Mutex::new(None),
            released: AtomicBool::new(false),
            stuck: AtomicBool::new(false),
            held: AtomicBool::new(false),
            claims: Mutex::default(),
            #[cfg(feature = "self-test")]
            simulated: Mutex::new(0),
            #[cfg(feature = "self-test")]
            pressed: AtomicBool::new(false),
            began: Instant::now(),
        });
        let mut r = router();
        r.processes.insert(key.clone(), p.clone());
        r.windows.insert(
            window,
            super::super::Window {
                key,
                open: Down::Hide,
                frame: None,
                field: None,
            },
        );
        (p, theirs)
    }

    /// Has `p` report all of `said` and close its socket. Returns the events that were queued to be
    /// handled.
    fn heard(p: &Process, mut theirs: UnixStream, said: &[Up]) -> impl Iterator<Item = Up> {
        let lines: Vec<u8> = said.iter().flat_map(wire::line).collect();
        let ours = p.sock.try_clone().unwrap();
        // macOS does not wake a writer whose reader has gone. Outside a test SealedOff ends the
        // process instead.
        let limit = Some(Duration::from_secs(2));
        theirs.set_write_timeout(limit).unwrap();
        let writer = std::thread::spawn(move || {
            let _ = theirs.write_all(&lines);
            // Shut down and not only dropped: a program that another test starts at this moment may
            // hold a copy of the socket.
            let _ = theirs.shutdown(std::net::Shutdown::Both);
        });
        let (events, inbox) = Events::new();
        read(p, ours, events);
        let _ = p.sock.shutdown(std::net::Shutdown::Both);
        writer.join().unwrap();
        inbox
    }

    /// Ends a process made by [`made_up`] and forgets it.
    fn let_go(p: &Process, window: u32) {
        let mut r = router();
        r.windows.remove(&window);
        r.processes.remove(&p.key);
        drop(r);
        let mut child = p.child.lock().unwrap();
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn what_an_app_behind_says_of_the_keyboard_waits_until_it_is_in_front() {
        let window = windowhost::in_slot(201, 1);
        let (p, theirs) = made_up(201, window);
        let takes = |has| Up::KeyWindow { window, has };
        let layout = Up::Layout {
            id: "com.apple.keylayout.MadeUp".into(),
            iso: true,
        };
        heard(&p, theirs, &[layout, takes(true)]).for_each(drop);
        assert_ne!(windowhost::key_window(), Some(window), "it is behind");
        assert!(p.claims.lock().unwrap().layout.is_some(), "and kept");
        p.heed_claims(p.pid + 1);
        assert_ne!(windowhost::key_window(), Some(window), "another came");
        p.heed_claims(p.pid);
        assert_eq!(windowhost::key_window(), Some(window));
        assert!(p.claims.lock().unwrap().layout.is_none());
        windowhost::key_moved(window, false);

        // A window that takes the keyboard and loses it before the app comes to the front leaves no
        // claim.
        let (a, mut b) = UnixStream::pair().unwrap();
        for has in [true, false] {
            b.write_all(&wire::line(&takes(has))).unwrap();
        }
        b.shutdown(std::net::Shutdown::Both).unwrap();
        read(&p, a, Events::new().0);
        p.heed_claims(p.pid);
        assert_ne!(windowhost::key_window(), Some(window));
        assert!(!p.is_used(), "nor is a copy key in it the user's");
        let_go(&p, window);
    }

    #[test]
    fn a_process_that_says_more_than_anybody_hears_is_ended() {
        let window = windowhost::in_slot(202, 1);
        let pointer = |buttons| Up::Pointer {
            window,
            kind: 0,
            x: 1,
            y: 1,
            buttons,
        };
        // A pointer that moves on while a question is shown does not end the process.
        let (p, theirs) = made_up(202, window);
        let left = heard(&p, theirs, &vec![pointer(0); MAX_QUEUE * 3]).count();
        assert_eq!(left, MAX_QUEUE / 2);
        assert!(!p.stuck.load(Ordering::SeqCst));
        let_go(&p, window);

        // With a button held no move is left out, so the process is ended.
        let (p, theirs) = made_up(202, window);
        let left = heard(&p, theirs, &vec![pointer(1); MAX_QUEUE * 3]).count();
        assert_eq!(left, MAX_QUEUE);
        assert!(p.stuck.load(Ordering::SeqCst), "and is not the user's Quit");
        let_go(&p, window);
    }

    #[test]
    fn frames_waiting_for_a_slow_process_are_replaced_not_piled_up() {
        let o = Outbox::default();
        for i in 0..10_000 {
            assert!(o.push(frame(1, i)));
            assert!(o.push(frame(2, i)));
        }
        assert_eq!(o.next(), Some(frame(1, 9_999)));
        assert_eq!(o.next(), Some(frame(2, 9_999)));
        // A frame never overtakes the resize before it.
        let resize = Down::Resize {
            window: 1,
            width: 2,
            height: 2,
        };
        let field = |field| Down::Field { window: 1, field };
        o.push(field(TextField::Keys));
        o.push(field(TextField::None));
        assert_eq!(o.next(), Some(field(TextField::None)));
        o.push(frame(1, 1));
        o.push(resize.clone());
        o.push(frame(1, 2));
        assert_eq!(o.next(), Some(frame(1, 1)));
        assert_eq!(o.next(), Some(resize));
        assert_eq!(o.next(), Some(frame(1, 2)));
        o.end();
        assert_eq!(o.next(), None);
    }

    #[test]
    fn a_process_that_stops_reading_is_noticed() {
        let o = Outbox::default();
        for w in 0..MAX_QUEUE as u32 {
            assert!(o.push(Down::Close { window: w }));
        }
        assert!(!o.push(Down::Activate));
    }

    #[test]
    fn force_quit_closes_and_a_crash_opens_again() {
        for ran in [true, false] {
            assert_eq!(after(Some(libc::SIGKILL), ran, 1), After::Closed);
            assert_eq!(after(Some(libc::SIGTERM), ran, 1), After::Closed);
            assert_eq!(after(Some(libc::SIGSEGV), ran, 1), After::Again);
            assert_eq!(after(None, ran, 1), After::Again);
            let often = MAX_CRASHES + 1;
            assert_eq!(after(Some(libc::SIGSEGV), ran, often), After::Closed);
        }
    }

    /// A Space may find a way to hang or end its window process. That must never get its pictures
    /// drawn in SealedOff itself.
    #[test]
    fn only_a_process_that_never_ran_hands_its_windows_to_the_host() {
        assert_eq!(after(None, false, MAX_CRASHES + 1), After::Host);
        assert_eq!(after(None, true, MAX_CRASHES + 1), After::Closed);
    }
}
