// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Opens files and links of this Space in a throwaway, and saves the files the Mac gives to this
//! Space.
//!
//! An app of the Space that opens something "In a throwaway" runs the opener, which is this same
//! program with the argument `open`. The opener asks the running agent, and the agent asks the Mac.
//! The path comes from an app, so the file is opened with the user's rights, never with root's.
//!
//! How it works:
//! 1. [`open_command`] is the opener. It sends the path or link to the agent's socket, and waits
//!    for one byte: opened or not.
//! 2. [`opener_request`] checks the request in the agent and sends it to the Mac, on the connection
//!    that asked for such requests with `Watch`.
//! 3. The Mac fetches the file ([`send_requested`]) and says how it went ([`answer`]), and the
//!    opener gets its byte.
//! 4. In the throwaway, [`put_file`] saves the file as it arrives.
//!
//! Where it fits:
//! - `agent.rs` calls this for `Watch`, `FileRequest`, `OpenAnswer`, `LinkRule` and `PutFile`. The
//!   Mac's side is `crates/desktop-macos/src/elsewhere.rs`.
//! - `sends.rs` serves the app Files over a second socket, with [`serve_apps`] from here. The rules
//!   for paths, types and handlers are in `elsewhere.rs`.
//! - The reports of `memory.rs` also go to the Mac over the connection that is kept here.

use crate::agent::{send, Out, Session};
use crate::children::Start;
use crate::elsewhere::{self, Target};
use crate::sends::{absolute, sends};
use crate::sys::{locked, Done};
use crate::user::as_user;
use sealedoff_protocol::{Elsewhere, GuestMsg, MAX_FILE_CHUNK, MAX_PUT_FILE};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::Command;
use std::sync::atomic::Ordering;
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// A request that the host has not answered yet.
pub(crate) struct Opening {
    /// The connection the request was sent to the Mac on.
    watcher: u64,
    /// The file, opened when the user asked, and its size at that time. `None` for a link.
    file: Option<(File, u64)>,
    /// The opener's socket, on which it waits for the answer.
    opener: UnixStream,
    since: Instant,
}

/// The connection that receives this Space's requests, and the requests that wait for an answer.
#[derive(Default)]
pub(crate) struct Openings {
    /// The connection that sent `Watch`, with its number.
    pub(crate) watcher: Option<(u64, Out)>,
    /// The number of the last request.
    next: u32,
    pending: HashMap<u32, Opening>,
    /// Whether links go to a throwaway, which the host sets with `LinkRule`.
    pub(crate) links: bool,
}

/// The agent's one list of requests.
static OPENINGS: LazyLock<Mutex<Openings>> = LazyLock::new(Default::default);

/// Locks the list of requests and returns it.
pub(crate) fn openings() -> MutexGuard<'static, Openings> {
    locked(&OPENINGS)
}

/// Tells the Mac how much memory the Space's programs have left.
pub(crate) fn say_memory(l: &crate::memory::Look) {
    let mb = |kb: u64| (kb / 1024).min(sealedoff_protocol::MAX_MEMORY_MB as u64) as u32;
    to_watcher(&GuestMsg::Memory {
        total_mb: mb(l.total),
        available_mb: mb(l.available).min(mb(l.total)),
    });
}

/// Tells the Mac that a program was closed for lack of memory. `name` is empty when the kernel
/// closed it.
pub(crate) fn say_closed(name: String) {
    eprintln!("sealedoff-agent: out of memory: closed a program");
    to_watcher(&GuestMsg::MemoryClosed { name });
}

/// Sends `msg` on the connection that asked for this Space's requests, if there is one.
pub(crate) fn to_watcher(msg: &GuestMsg) {
    let out = openings().watcher.as_ref().map(|(_, o)| o.clone());
    if let Some(mut out) = out {
        send(&mut out, msg);
    }
}

/// How many requests may wait for the host at once. More are refused.
const MAX_OPENINGS: usize = 32;
/// The longest path or link the opener may send, in bytes. It is the kernel's own limit for a path.
const MAX_OPENER_ARG: u64 = 4096;

/// Writes the desktop entry "In a throwaway" into the root filesystem of this start.
pub(crate) fn install_throwaway_entry() {
    let path = format!(
        "{}/{}.desktop",
        crate::apps::APPLICATIONS,
        crate::apps::THROWAWAY_ID
    );
    let _ = fs::create_dir_all(crate::apps::APPLICATIONS);
    if let Err(e) = fs::write(&path, elsewhere::desktop_entry()) {
        eprintln!("sealedoff-agent: cannot write the throwaway entry: {e}");
        return;
    }
    // Some toolkits find the apps for a type in a cache, so the cache is made again.
    if fs::metadata("/usr/bin/update-desktop-database").is_ok() {
        let _ = Command::new("/usr/bin/update-desktop-database")
            .arg(crate::apps::APPLICATIONS)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .run();
    }
}

/// Listens for the opener at `/run/sealedoff/open.sock`.
///
/// The directory has mode 0711. The socket has mode 0600 and belongs to the Space's user, because
/// the Space's apps connect to it.
pub(crate) fn serve_opener() {
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    let made = fs::DirBuilder::new()
        .recursive(true)
        .mode(0o711)
        .create(elsewhere::OPEN_DIR)
        // The process's umask may have removed some of the permissions.
        .and_then(|()| fs::set_permissions(elsewhere::OPEN_DIR, fs::Permissions::from_mode(0o711)));
    if let Err(e) = made {
        eprintln!("sealedoff-agent: {}: {e}", elsewhere::OPEN_DIR);
    }
    serve_apps(elsewhere::OPEN_SOCKET, opener_request);
}

/// How many requests of apps are served at once at each socket. More are refused. Each one needs a
/// thread and a file descriptor of the agent's, which the Mac's connections need too.
const MAX_REQUESTS: usize = 32;
/// How long an app may take to send its request.
const REQUEST_WITHIN: Duration = Duration::from_secs(5);

/// Serves the requests of this Space's apps at the socket `path`, each on a thread of its own.
///
/// The socket belongs to the user, and only the user and root can connect to it.
pub(crate) fn serve_apps(path: &'static str, request: fn(UnixStream)) {
    use std::os::unix::fs::PermissionsExt;
    let listen = || {
        match fs::remove_file(path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let listener = UnixListener::bind(path)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        Ok(listener)
    };
    let listener = match listen() {
        Ok(l) => l,
        Err(e) => {
            eprintln!("sealedoff-agent: cannot listen at {path}: {e}");
            return;
        }
    };
    if crate::user::has_home() {
        crate::user::give(std::path::Path::new(path));
    }
    std::thread::spawn(move || {
        let served = Arc::new(());
        for s in listener.incoming() {
            let s = match s {
                Ok(s) => s,
                // This happens when the agent has no file descriptor left. Trying again at once
                // would only fail again and keep a processor busy.
                Err(_) => {
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
            };
            // A request above the limit is closed without an answer, which its app takes as a
            // refusal.
            let one = served.clone();
            if Arc::strong_count(&served) - 1 > MAX_REQUESTS {
                continue;
            }
            let started = std::thread::Builder::new().spawn(move || {
                let _one = one;
                request(s)
            });
            if let Err(e) = started {
                eprintln!("sealedoff-agent: a request at {path} was not served: {e}");
            }
        }
    });
}

/// Reads what an app sends at one of the sockets, up to its end or to `most` bytes.
///
/// Fails when that takes longer than [`REQUEST_WITHIN`] in all, so an app cannot hold a place by
/// sending a byte now and then.
pub(crate) fn read_request(s: &UnixStream, most: u64) -> std::io::Result<Vec<u8>> {
    let until = Instant::now() + REQUEST_WITHIN;
    let mut said = Vec::new();
    let mut from = s.take(most);
    let mut part = [0; 16 * 1024];
    loop {
        // Each read may take only what is left of the time for the whole request.
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(std::io::ErrorKind::TimedOut.into());
        }
        s.set_read_timeout(Some(left))?;
        match from.read(&mut part)? {
            0 => return Ok(said),
            n => said.extend_from_slice(&part[..n]),
        }
    }
}

/// Serves one opener: reads its path or link, checks it and asks the host. The opener's socket is
/// kept with the request until the host answers.
fn opener_request(mut s: UnixStream) {
    // Read the request, and open the file it names with the user's rights.
    let Ok(arg) = read_request(&s, MAX_OPENER_ARG) else {
        let _ = s.write_all(b"0");
        return;
    };
    let what = match std::str::from_utf8(&arg).ok().and_then(elsewhere::target) {
        Some(Target::Link(url)) => Ok((Elsewhere::Link { url }, None)),
        Some(Target::File(path)) => {
            as_user(|| file_to_offer(&path)).unwrap_or_else(|e| Err(e.to_string()))
        }
        None => Err("not an absolute path or a web link".to_string()),
    };
    let (what, file) = match what {
        Ok(x) => x,
        Err(e) => {
            // The log never names the path or link, because nothing about a throwaway is recorded.
            eprintln!("sealedoff-agent: open in a throwaway refused: {e}");
            let _ = s.write_all(b"0");
            return;
        }
    };
    // Note the request, unless no Mac is connected or too many are waiting.
    let (request, mut watcher) = {
        let mut o = openings();
        let Some((wid, wout)) = o.watcher.clone() else {
            drop(o);
            let _ = s.write_all(b"0");
            return;
        };
        let wait = Duration::from_secs(elsewhere::OPEN_WAIT_SECS);
        o.pending.retain(|_, p| p.since.elapsed() < wait);
        if o.pending.len() >= MAX_OPENINGS {
            drop(o);
            let _ = s.write_all(b"0");
            return;
        }
        o.next = o.next.wrapping_add(1).max(1);
        let request = o.next;
        o.pending.insert(
            request,
            Opening {
                watcher: wid,
                file,
                opener: s,
                since: Instant::now(),
            },
        );
        (request, wout)
    };
    // Ask the host. If it has gone, the opener is told at once.
    if !send(&mut watcher, &GuestMsg::OpenElsewhere { request, what }) {
        answer(request, false);
    }
}

/// Opens the file the opener named, and describes it for the host.
///
/// It must be a regular file with a plain name and at most `MAX_PUT_FILE` bytes. Because it is
/// opened now, the bytes served later are those of this file, even if the path changes. This is
/// called with the user's rights, so a link on the path leads only where the user could go.
fn file_to_offer(path: &std::path::Path) -> Result<(Elsewhere, Option<(File, u64)>), String> {
    use std::os::unix::fs::OpenOptionsExt;
    let name = path
        .file_name()
        .and_then(|n| sealedoff_protocol::plain_name(&n.to_string_lossy()))
        .ok_or("not a plain file name")?;
    // Opened without blocking, so that a named pipe cannot make the agent hang. It is refused
    // below.
    let f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| e.to_string())?;
    let m = f.metadata().map_err(|e| e.to_string())?;
    if !m.is_file() {
        return Err("not a regular file".into());
    }
    if m.len() > MAX_PUT_FILE {
        return Err("too large".into());
    }
    let mime = elsewhere::mime_for(&name).to_string();
    Ok((
        Elsewhere::File {
            name,
            mime,
            bytes: m.len(),
        },
        Some((f, m.len())),
    ))
}

/// Tells the opener of `request` whether the host opened it, and forgets the request. An unknown
/// request is ignored.
pub(crate) fn answer(request: u32, opened: bool) {
    let Some(mut p) = openings().pending.remove(&request) else {
        return;
    };
    // This fails when the opener has stopped waiting, and then nobody is left to tell.
    let _ = p.opener.write_all(if opened { b"1" } else { b"0" });
}

/// Cleans up after the connection `id` has ended.
///
/// If it was the one that receives requests, no more can be made. The requests sent on it are
/// answered with "not opened", and its sends are cancelled.
pub(crate) fn connection_gone(id: u64) {
    let gone: Vec<u32> = {
        let mut o = openings();
        if o.watcher.as_ref().is_some_and(|(w, _)| *w == id) {
            o.watcher = None;
        }
        o.pending
            .iter()
            .filter(|(_, p)| p.watcher == id)
            .map(|(r, _)| *r)
            .collect()
    };
    for r in gone {
        answer(r, false);
    }
    // Nobody can pull or finish the sends offered on that connection any more.
    sends().open.retain(|_, s| {
        let keep = s.watcher != id;
        if !keep {
            s.cancel.store(true, Ordering::SeqCst);
        }
        keep
    });
}

/// Sends the file of `request` as `FileData` messages, at most `bytes` bytes, which is its size
/// when it was offered.
///
/// An empty file is one empty last chunk. A read error ends the file early, and the host notices
/// that it got fewer bytes than announced.
fn send_file(out: &mut Out, request: u32, file: &File, bytes: u64) {
    use std::os::unix::fs::FileExt;
    let mut at = 0u64;
    loop {
        let want = (bytes - at).min(MAX_FILE_CHUNK as u64) as usize;
        let mut buf = vec![0u8; want];
        let mut got = 0;
        while got < want {
            match file.read_at(&mut buf[got..], at + got as u64) {
                Ok(0) | Err(_) => break,
                Ok(n) => got += n,
            }
        }
        buf.truncate(got);
        at += got as u64;
        let last = got < want || at >= bytes;
        if !send(
            out,
            &GuestMsg::FileData {
                request,
                data: buf,
                last,
            },
        ) || last
        {
            return;
        }
    }
}

/// Carries out `Watch`: from now on this connection receives what is asked for in this Space.
pub(crate) fn watch(id: u64, out: &Out) {
    openings().watcher = Some((id, out.clone()));
}

/// Carries out `FileRequest`: sends the file of `request`, on a thread of its own.
///
/// A request that no longer waits is not answered; the host stops waiting by itself.
pub(crate) fn send_requested(request: u32, out: &Out) {
    let file = openings()
        .pending
        .get(&request)
        .and_then(|o| o.file.as_ref())
        .and_then(|(f, n)| Some((f.try_clone().ok()?, *n)));
    if let Some((file, bytes)) = file {
        let mut out = out.clone();
        std::thread::spawn(move || send_file(&mut out, request, &file, bytes));
    }
}

/// Carries out `LinkRule`: makes "In a throwaway" the default for web links, and sets `BROWSER` for
/// apps started from now on, or undoes both.
pub(crate) fn link_rule(on: bool) -> Done {
    set_link_rule(on).map_err(|e| format!("could not change the link rule: {e}"))?;
    Ok(if on { "on" } else { "off" }.into())
}

/// Writes the default handler for web links into the system's list, and notes the rule.
fn set_link_rule(on: bool) -> std::io::Result<()> {
    let text = match fs::read_to_string(elsewhere::MIMEAPPS) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e),
    };
    if let Some(dir) = std::path::Path::new(elsewhere::MIMEAPPS).parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(elsewhere::MIMEAPPS, elsewhere::set_link_rule(&text, on))?;
    openings().links = on;
    Ok(())
}

/// A file that is being given to this Space. It is written as it arrives, and made read-only when
/// it is complete.
pub(crate) struct Put {
    name: String,
    file: Option<File>,
    written: u64,
    /// The first failure. The rest of the file is then ignored.
    failed: Option<String>,
}

/// Carries out one `PutFile` message: saves the next chunk of the file `name` in Downloads.
///
/// Returns the answer with the last chunk, and `None` before. This is called with the user's
/// rights, because Downloads is in the home and may be a link the user made.
pub(crate) fn put_file(
    session: &mut Session,
    name: &str,
    data: &[u8],
    first: bool,
    last: bool,
) -> Option<Done> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let path = format!("{}/{name}", elsewhere::DOWNLOADS);
    if first {
        let file = fs::create_dir_all(elsewhere::DOWNLOADS).and_then(|()| {
            // A file given earlier is read-only for the user too, so it is replaced and not written
            // over.
            match fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o644)
                .open(&path)
        });
        let (file, failed) = match file {
            Ok(f) => (Some(f), None),
            Err(e) => (None, Some(e.to_string())),
        };
        session.put = Some(Put {
            name: name.to_string(),
            file,
            written: 0,
            failed,
        });
    }
    let Some(put) = session.put.as_mut().filter(|p| p.name == name) else {
        return last.then(|| Err(format!("could not save {name}: it was never started")));
    };
    // Write this chunk.
    if put.failed.is_none() {
        if put.written + data.len() as u64 > MAX_PUT_FILE {
            put.failed = Some("too large".into());
        } else if let Some(f) = put.file.as_mut() {
            match f.write_all(data) {
                Ok(()) => put.written += data.len() as u64,
                Err(e) => put.failed = Some(e.to_string()),
            }
        }
    }
    if !last {
        return None;
    }
    // After the last chunk, make the file read-only and write it to the disk.
    let put = session.put.take()?;
    let done = match (put.failed, put.file) {
        (None, Some(f)) => f
            .set_permissions(fs::Permissions::from_mode(0o444))
            .and_then(|()| f.sync_all())
            .map_err(|e| e.to_string()),
        (Some(e), _) => Err(e),
        (None, None) => Err("not open".into()),
    };
    match done {
        Ok(()) => {
            crate::sys::sync();
            Some(Ok(format!("saved {name}")))
        }
        Err(e) => {
            let _ = fs::remove_file(&path);
            Some(Err(format!("could not save {name}: {e}")))
        }
    }
}

/// Runs the command `sealedoff-agent open <absolute path, file:// URI or web link>`.
///
/// It asks the agent and waits for the host's answer. Returns the exit code: 0 when it was opened
/// in a throwaway, 1 when not, 2 for a wrong command line.
pub(crate) fn open_command(args: &[String]) -> i32 {
    let [arg] = args else {
        eprintln!("usage: sealedoff-agent open <file or link>");
        return 2;
    };
    let arg = match arg.contains("://") {
        true => arg.clone(),
        false => absolute(arg).to_string_lossy().into_owned(),
    };
    let ask = || -> std::io::Result<bool> {
        let mut s = UnixStream::connect(elsewhere::OPEN_SOCKET)?;
        s.write_all(arg.as_bytes())?;
        s.shutdown(std::net::Shutdown::Write)?;
        s.set_read_timeout(Some(Duration::from_secs(elsewhere::OPEN_WAIT_SECS)))?;
        let mut b = [0u8; 1];
        Ok(s.read(&mut b)? == 1 && b[0] == b'1')
    };
    match ask() {
        Ok(true) => 0,
        Ok(false) => 1,
        Err(e) => {
            eprintln!("sealedoff-agent open: {e}");
            1
        }
    }
}
