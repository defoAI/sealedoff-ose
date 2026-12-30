// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Lets the app in, and answers what it asks.
//!
//! The app is another program, whose source is not public. So it is trusted with little. It is told
//! what the user may see, and passes on what the user pressed. It is given no key, and nothing here
//! takes a path from it.
//!
//! How it works:
//! 1. [`open`] makes the socket and waits for connections on a thread of its own.
//! 2. macOS is asked who is at the other end. Only the app counts: the program with its bundle id,
//!    signed by the same team as this one. Any other gets no answer at all.
//! 3. The app says its version, which must be this program's.
//! 4. Each command runs by itself, so a slow one holds up no other. Before each message the kernel
//!    is asked again whether the same program still holds the other end.
//! 5. One app is connected at a time.
//!
//! Where it fits:
//! - `engine/mod.rs` opens the door with the table of commands. The messages are in `crates/api`.
//! - An assistant has a door of its own, in `control/`.

use crate::call::{Args, Commands, Reply};
use crate::shell::{Handle, Seen};
use sealedoff_api::{
    files, frame, frame::Frame, Handed, Terms, ToApp, ToEngine, APP_ID, MOST_FILES,
};
use sealedoff_peer_macos::{is, Token};
use std::io::{self, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::time::Duration;

/// How long a program has to say its first message.
const FIRST: Duration = Duration::from_secs(5);
/// How long the app may take to read what it is sent. An app that hangs is let go.
const SLOW: Duration = Duration::from_secs(30);

/// Set while an app is connected.
static TAKEN: AtomicBool = AtomicBool::new(false);

/// Opens the door: from now on the app can connect, and call what is in `commands`.
pub fn open(host: Handle, commands: Commands) -> io::Result<()> {
    // The folder is made, and refused if it is anybody else's.
    sealedoff_engine::run_dir()?;
    let at = sealedoff_api::socket();
    let _ = std::fs::remove_file(&at);
    let door = UnixListener::bind(&at)?;
    std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o600))?;
    let commands = Arc::new(commands);
    std::thread::Builder::new()
        .name("so-door".into())
        .spawn(move || {
            for s in door.incoming().flatten() {
                let commands = commands.clone();
                // Without a thread for it, the connection is closed.
                let _ = std::thread::Builder::new()
                    .name("so-app".into())
                    .spawn(move || serve(host, &commands, s));
            }
        })?;
    Ok(())
}

/// Closes the door, because the program ends.
pub fn close() {
    let _ = std::fs::remove_file(sealedoff_api::socket());
}

/// Returns the app's program, for a build without a signature, where only the path tells who is
/// who. In a release it is the app around this program.
fn app_program() -> PathBuf {
    #[cfg(debug_assertions)]
    if let Some(p) = std::env::var_os("SEALEDOFF_APP") {
        return PathBuf::from(p);
    }
    // <app>/Contents/Resources/SealedOff Engine.app/Contents/MacOS/sealedoff-engine
    std::env::current_exe()
        .ok()
        .and_then(|e| Some(e.ancestors().nth(5)?.join("MacOS/sealedoff-app")))
        .unwrap_or_default()
}

/// Sets [`TAKEN`] back when the app has gone, whatever ended its connection.
struct Place(Handle);

impl Drop for Place {
    fn drop(&mut self) {
        self.0.window().gone();
        TAKEN.store(false, Ordering::SeqCst);
    }
}

/// Serves one connection until it ends.
fn serve(host: Handle, commands: &Commands, s: UnixStream) {
    let Some((who, terms)) = let_in(&s) else {
        return;
    };
    if TAKEN.swap(true, Ordering::SeqCst) {
        return;
    }
    let place = Place(host);
    // Before the app can ask for anything.
    if let Some(e) = terms.and_then(|t| crate::terms::given(host.state(), t).err()) {
        eprintln!("SealedOff: the app's terms: {e}");
        return;
    }
    if let Err(e) = answer(host, commands, &s, &who) {
        eprintln!("SealedOff: the app's connection ended: {e}");
    }
    drop(place);
    let _ = s.shutdown(std::net::Shutdown::Both);
}

/// Checks who is at the other end and what version it has. Returns the token by which the kernel
/// knows it, or `None` if it is not let in.
fn let_in(s: &UnixStream) -> Option<(Token, Option<Terms>)> {
    s.set_read_timeout(Some(FIRST)).ok()?;
    s.set_write_timeout(Some(SLOW)).ok()?;
    let who = Token::of(s.as_raw_fd())?;
    is(s.as_raw_fd(), APP_ID, &app_program())?;
    let Ok(Some(Frame::Message(ToEngine::Hello { version, terms }))) =
        frame::read_up_to(&mut &*s, frame::MAX_CALL)
    else {
        return None;
    };
    // The signature was checked for the program that sent this, and not for one before it.
    if Token::of(s.as_raw_fd())? != who {
        return None;
    }
    if version != sealedoff_api::VERSION {
        let version = sealedoff_api::VERSION.into();
        let _ = frame::write(&mut &*s, &ToApp::OtherVersion { version });
        return None;
    }
    s.set_read_timeout(None).ok()?;
    Some((who, terms))
}

/// Welcomes the app and answers its messages until it leaves.
fn answer(host: Handle, commands: &Commands, s: &UnixStream, who: &Token) -> io::Result<()> {
    let words = sealedoff_words::Words::load().for_the_screen();
    let welcome = ToApp::Welcome {
        version: sealedoff_api::VERSION.into(),
        words: serde_json::from_str(&words).unwrap_or_default(),
    };
    frame::write(&mut &*s, &welcome)?;
    let out = writer(s.try_clone()?)?;
    {
        let out = out.clone();
        host.window().connected(move |m| say(&out, &m));
    }
    let running = Arc::new(AtomicUsize::new(0));
    loop {
        let m = match frame::read_up_to(&mut &*s, frame::MAX_CALL)? {
            None => return Ok(()),
            Some(Frame::Message(m)) => m,
            Some(Frame::Bytes { .. }) => return Err(io::Error::other("bytes from the app")),
        };
        if Token::of(s.as_raw_fd()).as_ref() != Some(who) {
            return Err(io::Error::other("another program at the other end"));
        }
        match m {
            ToEngine::Hello { .. } => return Err(io::Error::other("a second first message")),
            ToEngine::Window { visible, focused } => {
                host.window().is(Seen { visible, focused });
            }
            ToEngine::Files { how, many } => {
                if many > MOST_FILES {
                    return Err(io::Error::other("too many files"));
                }
                handed(host, how, files::receive(s, many)?);
            }
            ToEngine::Call { id, name, args } => {
                let out = out.clone();
                if !commands.has(&name) {
                    let why = format!("there is no command {name}");
                    say(&out, &ToApp::Refused { id, why });
                    continue;
                }
                // Each may hold a thread while the user reads a question.
                let Some(place) = InFlight::take(&running) else {
                    let why = "too many commands at once".into();
                    say(&out, &ToApp::Refused { id, why });
                    continue;
                };
                let commands = commands.clone();
                crate::shell::spawn(async move {
                    let _place = place;
                    match asked(host, &commands, name, args).await {
                        Ok(Reply::Json(ok)) => say(&out, &ToApp::Answer { id, ok }),
                        Ok(Reply::Bytes(b)) => put(&out, id, frame::bytes(id, &b)),
                        Err(why) => say(&out, &ToApp::Refused { id, why }),
                    }
                });
            }
        }
    }
}

/// The most commands of the app that run at the same time.
const MOST_AT_ONCE: usize = 256;

/// A command that is running. The count goes down when it ends, however it ends.
struct InFlight(Arc<AtomicUsize>);

impl InFlight {
    /// Counts one more. Returns `None` if there are too many.
    fn take(count: &Arc<AtomicUsize>) -> Option<InFlight> {
        // Only the thread that reads the socket adds, so the count can't be passed in between.
        if count.load(Ordering::SeqCst) >= MOST_AT_ONCE {
            return None;
        }
        count.fetch_add(1, Ordering::SeqCst);
        Some(InFlight(count.clone()))
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Runs the command `name`, after the user said yes where that is needed.
async fn asked(
    host: Handle,
    commands: &Commands,
    name: String,
    args: Args,
) -> Result<Reply, String> {
    let (n, a) = (name.clone(), args.clone());
    // The question waits for the user, so it has a thread of its own.
    crate::shell::spawn_blocking(move || crate::control::sure::first(host.state(), &n, &a))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;
    match commands.call(host, &name, args) {
        Some(running) => running.await,
        None => Err(format!("there is no command {name}")),
    }
}

/// Starts the thread that writes to the app. What is sent goes out in order, and nobody who sends
/// waits for the app to read.
fn writer(mut to: UnixStream) -> io::Result<Sender<Vec<u8>>> {
    let (out, waiting) = channel::<Vec<u8>>();
    std::thread::Builder::new()
        .name("so-app-out".into())
        .spawn(move || {
            let mut there = true;
            for b in waiting {
                if there && to.write_all(&b).is_err() {
                    // The app is gone or hangs. The reading end learns it too.
                    let _ = to.shutdown(std::net::Shutdown::Both);
                    there = false;
                }
                // What can't be sent any more is counted off too.
                UNSENT.fetch_sub(1, Ordering::SeqCst);
            }
        })?;
    Ok(out)
}

/// How many messages wait to be written to the app.
static UNSENT: AtomicUsize = AtomicUsize::new(0);

/// Waits until everything that was said has been written to the app, but no longer than `most`.
pub fn all_sent(most: Duration) {
    let until = std::time::Instant::now() + most;
    while UNSENT.load(Ordering::SeqCst) > 0 && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Hands `b` to the thread that writes.
fn send(out: &Sender<Vec<u8>>, b: Vec<u8>) {
    UNSENT.fetch_add(1, Ordering::SeqCst);
    if out.send(b).is_err() {
        UNSENT.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Sends a message to the app, if it is still there.
fn say(out: &Sender<Vec<u8>>, m: &ToApp) {
    if let Ok(b) = frame::message(m) {
        send(out, b);
    } else if let ToApp::Answer { id, .. } = m {
        put(out, *id, Err(io::Error::other("the answer is too long")));
    }
}

/// Sends the frame that answers call `id`, or says that there is none.
fn put(out: &Sender<Vec<u8>>, id: u64, b: io::Result<Vec<u8>>) {
    match b {
        Ok(b) => send(out, b),
        Err(e) => say(
            out,
            &ToApp::Refused {
                id,
                why: e.to_string(),
            },
        ),
    }
}

/// Takes the files that the user handed to the app.
///
/// The path of each is asked of the kernel, from the open file. So it is one that the app could
/// open, and not one that it made up.
fn handed(host: Handle, how: Handed, all: Vec<OwnedFd>) {
    let paths: Vec<PathBuf> = all.iter().filter_map(path_of).collect();
    match how {
        Handed::Opened => crate::spacefile::handed(&host, paths.into_iter()),
        Handed::Sent => {
            let d = host.state().desktop.clone();
            std::thread::spawn(move || d.offered_by_finder(paths));
        }
    }
}

/// Returns the path of an open file.
fn path_of(f: &OwnedFd) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut buf = [0u8; libc::PATH_MAX as usize];
    // SAFETY: `F_GETPATH` writes a path of at most `PATH_MAX` bytes, with its zero, into `buf`.
    if unsafe { libc::fcntl(f.as_raw_fd(), libc::F_GETPATH, buf.as_mut_ptr()) } != 0 {
        return None;
    }
    let len = buf.iter().position(|b| *b == 0)?;
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(&buf[..len])))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_was_handed_over_has_the_path_it_really_has() {
        let dir = std::fs::canonicalize(tempfile::tempdir().unwrap().keep()).unwrap();
        let (real, link) = (dir.join("a.sealedoff"), dir.join("link"));
        std::fs::write(&real, "x").unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let f: OwnedFd = std::fs::File::open(&link).unwrap().into();
        assert_eq!(path_of(&f), Some(real));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A program that is not the app hears nothing, not even that it was refused.
    #[test]
    fn another_program_is_not_let_in() {
        let (a, b) = UnixStream::pair().unwrap();
        let hello = ToEngine::Hello {
            version: sealedoff_api::VERSION.into(),
            terms: None,
        };
        frame::write(&mut &a, &hello).unwrap();
        assert!(let_in(&b).is_none(), "this test is not the app");
        drop(b);
        assert!(matches!(frame::read::<ToApp>(&mut &a), Ok(None)));
    }
}
