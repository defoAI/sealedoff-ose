// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Sends files from this Space to another Space or to the Mac, when the user asks for it in Files.
//!
//! The agent offers the names, kinds and sizes to the host. It streams the files only when the host
//! pulls them, and deletes them after a move only when the host says that the target has
//! everything. All of it is done with the user's rights.
//!
//! How it works:
//! 1. Files runs `sealedoff-agent send`, and [`send_command`] hands the paths to the running agent
//!    over a socket.
//! 2. [`offer_send`] walks the selection and sends the offer to the Mac, on the connection that
//!    asked for this Space's requests with `Watch`.
//! 3. The Mac asks the user, then pulls the files ([`send_pull`]).
//! 4. The Mac ends the send with [`send_finish`], or cancels it with [`forget_send`].
//!
//! [`open_here_command`] and [`open_here`] do the same round for a file that Files opens with an
//! app of this Space.
//!
//! Where it fits:
//! - Called by `agent.rs` for `SendPull`, `SendCancel`, `SendFinish` and `OpenFiles`, and by
//!   `main.rs` for the two commands. The Mac's side is `crates/desktop-macos/src/sends`.
//! - `files.rs` does the work on the files, and receives those that arrive. `opener.rs` keeps the
//!   connection to the Mac and serves the sockets.

use crate::agent::{send, Out};
use crate::elsewhere;
use crate::files::{self, Ask};
use crate::launch::{run_handler, spawn_app};
use crate::opener::{openings, read_request, serve_apps};
use crate::sys::{locked, Done};
use crate::user::{as_user, HOME};
use sealedoff_protocol::{GuestMsg, SendMode};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// A send that was offered and that the host has not finished.
pub(crate) struct Send {
    /// The connection the send was offered on. Only that one may pull or finish it.
    pub(crate) watcher: u64,
    pub(crate) items: Arc<Vec<files::Item>>,
    /// When it was last offered, pulled or streamed.
    pub(crate) touched: Instant,
    /// Set to stop the thread that streams the files.
    pub(crate) cancel: Arc<AtomicBool>,
    /// Whether the host has begun to pull it. It can do so only once.
    pub(crate) pulled: bool,
}

/// The sends that are open, by their number.
#[derive(Default)]
pub(crate) struct Sends {
    /// The number of the last send.
    pub(crate) next: u32,
    pub(crate) open: HashMap<u32, Send>,
}

/// The agent's one list of sends.
static SENDS: LazyLock<Mutex<Sends>> = LazyLock::new(Default::default);

/// Locks the list of open sends and returns it.
pub(crate) fn sends() -> MutexGuard<'static, Sends> {
    locked(&SENDS)
}

/// How many sends may be open at once. More are refused.
const MAX_SENDS: usize = 16;

/// Forgets sends that nobody has used for [`files::IDLE`]. A stream in progress counts as use.
fn prune_sends(s: &mut Sends) {
    s.open.retain(|_, x| {
        let keep = x.touched.elapsed() < files::IDLE;
        if !keep {
            x.cancel.store(true, Ordering::SeqCst);
        }
        keep
    });
}

/// Listens for Files at [`files::FILES_SOCKET`], which is in the same directory as the opener's
/// socket.
pub(crate) fn serve_files() {
    serve_apps(files::FILES_SOCKET, files_request);
}

/// Serves one request from Files: reads it whole, and answers `1` or `0`, followed by one line
/// about what happened.
fn files_request(mut s: UnixStream) {
    let answer = match read_request(&s, files::MAX_ASK).map(|b| files::parse_ask(&b)) {
        Err(_) => Err("the request did not arrive".to_string()),
        Ok(Some(Ask::Send(mode, paths))) => offer_send(mode, &paths),
        Ok(Some(Ask::OpenHere(path))) => open_here(&path),
        Ok(None) => Err("not a request Files makes".into()),
    };
    let reply = match answer {
        Ok(m) => format!("1{m}"),
        Err(e) => format!("0{e}"),
    };
    let _ = s.write_all(reply.as_bytes());
}

/// Offers the selected files to the host, which chooses the target and asks the user. Returns how
/// many things were left out, as text.
fn offer_send(mode: SendMode, paths: &[std::path::PathBuf]) -> Result<String, String> {
    let offer = as_user(|| files::walk(paths)).map_err(|e| e.to_string())??;
    let left_out = offer.left_out;
    let items = Arc::new(offer.items);
    // Note the send, unless no Mac is connected or too many are open.
    let (request, mut out) = {
        let mut s = sends();
        prune_sends(&mut s);
        let Some((wid, wout)) = openings().watcher.clone() else {
            return Err("the Mac is not listening for sends".into());
        };
        if s.open.len() >= MAX_SENDS {
            return Err("too many sends waiting".into());
        }
        s.next = s.next.wrapping_add(1).max(1);
        let request = s.next;
        s.open.insert(
            request,
            Send {
                watcher: wid,
                items: items.clone(),
                touched: Instant::now(),
                cancel: Arc::new(AtomicBool::new(false)),
                pulled: false,
            },
        );
        (request, wout)
    };
    for msg in files::offer_messages(request, mode, &items) {
        if !send(&mut out, &msg) {
            sends().open.remove(&request);
            return Err("the Mac stopped listening".into());
        }
    }
    Ok(left_out.to_string())
}

/// Carries out `SendPull`: streams the files of a send.
///
/// A thread of its own does it, so that this connection goes on reading and a `SendCancel` can stop
/// it. A request that this connection does not hold is answered with `SendFinished { ok: false }`.
pub(crate) fn send_pull(request: u32, out: &mut Out, conn: u64) -> bool {
    let job = {
        let mut s = sends();
        match s.open.get_mut(&request).filter(|x| x.watcher == conn) {
            Some(x) if x.pulled => return true,
            Some(x) => {
                x.pulled = true;
                x.touched = Instant::now();
                Some((x.items.clone(), x.cancel.clone()))
            }
            None => None,
        }
    };
    let Some((items, cancel)) = job else {
        return send(out, &GuestMsg::SendFinished { request, ok: false });
    };
    let mut out = out.clone();
    std::thread::spawn(move || {
        let mut chunks = 0u32;
        let sent = as_user(|| {
            files::stream(request, &items, &cancel, &mut |msg| {
                chunks = chunks.wrapping_add(1);
                // A long stream counts as use, so that the send is not forgotten meanwhile.
                if chunks.is_multiple_of(256) {
                    if let Some(x) = sends().open.get_mut(&request) {
                        x.touched = Instant::now();
                    }
                }
                send(&mut out, &msg)
            })
        });
        // The user's rights could not be taken, so nothing was read. The host is told that the send
        // is over.
        if sent.is_err() {
            forget_send(request, conn);
            send(&mut out, &GuestMsg::SendFinished { request, ok: false });
            return;
        }
        if let Some(x) = sends().open.get_mut(&request) {
            x.touched = Instant::now();
        }
    });
    true
}

/// Stops streaming a send and forgets it. Used for `SendCancel`, and at the end of a send. Returns
/// the send if this connection held it.
pub(crate) fn forget_send(request: u32, conn: u64) -> Option<Send> {
    let mut s = sends();
    if s.open.get(&request).is_some_and(|x| x.watcher == conn) {
        let x = s.open.remove(&request)?;
        x.cancel.store(true, Ordering::SeqCst);
        return Some(x);
    }
    None
}

/// Carries out `SendFinish`: the target has everything.
///
/// After a move (`delete`), exactly what was offered is deleted, on a thread of its own, which then
/// answers. After a copy the send is only forgotten.
pub(crate) fn send_finish(request: u32, delete: bool, out: &mut Out, conn: u64) -> bool {
    let Some(x) = forget_send(request, conn) else {
        return send(out, &GuestMsg::SendFinished { request, ok: false });
    };
    if !delete {
        return send(out, &GuestMsg::SendFinished { request, ok: true });
    }
    let mut out = out.clone();
    std::thread::spawn(move || {
        let ok = as_user(|| files::delete_offered(&x.items)).unwrap_or(false);
        crate::sys::sync();
        send(&mut out, &GuestMsg::SendFinished { request, ok });
    });
    true
}

/// Opens the file at `path` with this Space's app for its type. Used for the command `open-here`.
fn open_here(path: &std::path::Path) -> Done {
    let is_file = || fs::symlink_metadata(path).is_ok_and(|m| m.is_file());
    if !as_user(is_file).unwrap_or(false) {
        return Err("not a file".into());
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("not a plain file name")?;
    let mime = elsewhere::mime_for(name);
    let entries = elsewhere::read_entries(crate::apps::APPLICATIONS);
    let (id, exec) =
        elsewhere::handler_for_type(&entries, mime).ok_or(format!("no app for {mime}"))?;
    run_handler(&id, &exec, &path.to_string_lossy())
}

/// Carries out `OpenFiles`: opens Files at a folder of the home, or at a file in its folder.
pub(crate) fn open_files(path: &[String]) -> Done {
    let id = crate::apps::FILES_ID;
    as_user(|| files::files_argv(std::path::Path::new(HOME), path))
        .unwrap_or_else(|e| Err(e.to_string()))
        .and_then(|argv| spawn_app(&argv))
        .map(|()| format!("opened {id}"))
        .map_err(|e| format!("could not open {id}: {e}"))
}

/// Hands a request to the running agent and waits for the answer. Returns `Ok(line)` when the agent
/// accepted it, and otherwise its reason.
fn ask_agent(ask: &Ask, wait: Duration) -> std::io::Result<Result<String, String>> {
    let mut s = UnixStream::connect(files::FILES_SOCKET)?;
    s.write_all(&files::ask_bytes(ask))?;
    s.shutdown(std::net::Shutdown::Write)?;
    s.set_read_timeout(Some(wait))?;
    let mut reply = Vec::new();
    (&s).take(4096).read_to_end(&mut reply)?;
    let text = String::from_utf8_lossy(reply.get(1..).unwrap_or_default()).into_owned();
    Ok(match reply.first() {
        Some(b'1') => Ok(text),
        _ if text.is_empty() => Err("no answer".into()),
        _ => Err(text),
    })
}

/// Returns `arg` as an absolute path. A relative one starts at the folder the command was run in.
pub(crate) fn absolute(arg: &str) -> std::path::PathBuf {
    let p = std::path::PathBuf::from(arg);
    if p.is_absolute() {
        return p;
    }
    std::env::current_dir().map(|d| d.join(&p)).unwrap_or(p)
}

/// Prints how a command went, and returns the exit code for it.
pub(crate) fn report(what: &str, r: std::io::Result<Result<String, String>>) -> i32 {
    match r {
        Ok(Ok(line)) => {
            println!("{line}");
            0
        }
        Ok(Err(e)) => {
            println!("{e}");
            eprintln!("sealedoff-agent {what}: {e}");
            1
        }
        Err(e) => {
            eprintln!("sealedoff-agent {what}: {e}");
            1
        }
    }
}

/// Runs the command `sealedoff-agent send --copy|--move <paths…>`.
///
/// Returns the exit code: 0 once the host has the offer, 1 when it was refused, 2 for a wrong
/// command line. Files reads what it prints (`sealedoff_protocol::guest`).
pub(crate) fn send_command(args: &[String]) -> i32 {
    let usage = || {
        eprintln!("usage: sealedoff-agent send --copy|--move <file or folder>…");
        2
    };
    let mode = match args.first().map(String::as_str) {
        Some("--copy") => Some(SendMode::Copy),
        Some("--move") => Some(SendMode::Move),
        _ => None,
    };
    let (Some(mode), [_, paths @ ..]) = (mode, args) else {
        return usage();
    };
    if paths.is_empty() {
        return usage();
    }
    let paths = paths.iter().map(|a| absolute(a)).collect();
    // The wait is long because a large folder takes a while to walk.
    report(
        "send",
        ask_agent(&Ask::Send(mode, paths), Duration::from_secs(120)),
    )
}

/// Runs the command `sealedoff-agent open-here <path>`. Returns the exit code: 0 when an app of
/// this Space opened the file, 1 when none did, 2 for a wrong command line.
pub(crate) fn open_here_command(args: &[String]) -> i32 {
    let [arg] = args else {
        eprintln!("usage: sealedoff-agent open-here <file>");
        return 2;
    };
    report(
        "open-here",
        ask_agent(&Ask::OpenHere(absolute(arg)), Duration::from_secs(10)),
    )
}
