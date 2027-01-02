// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Serves the agent's connections to the Mac, and carries out the messages that arrive on them.
//!
//! The host, which is SealedOff's app on the Mac, is trusted: this Space belongs to it, and only
//! the Mac can reach the port. The things a message is about are not trusted. So a message names an
//! app by its id, never by a command; a path that belongs to an app, or lies in the home, is
//! touched with the user's rights ([`as_user`]; the few exceptions are listed in `main.rs`); and a
//! message that this Space must not act on, such as a kit's file outside a builder, is refused by
//! the module that would carry it out.
//!
//! How it works:
//! 1. [`main`] prepares the VM, starts the compositor and the sockets for the Space's apps, and
//!    listens on the vsock port.
//! 2. [`serve`] runs on a thread for each connection. It says hello, then decodes one message after
//!    the other.
//! 3. [`handle`] lists every message, and calls the one function that does the work. The answer
//!    goes back on the connection the message came on.
//! 4. A message that this agent cannot decode ends the connection, so the host never sends an older
//!    agent a message that is newer than it.
//!
//! Where it fits:
//! - Called by `main.rs`. The messages are defined in `crates/protocol`.
//! - On the Mac, `crates/engine/src/session.rs` holds the control connection, and
//!   `crates/desktop-macos` opens a second one for files and links that leave the Space.
//! - The work is done by the other modules: `launch.rs`, `packages.rs`, `files.rs`, `appliance.rs`
//!   and so on.

use crate::sys::{locked, Done, VsockListener};
use crate::user::{as_user, HOME};
use crate::{
    appliance, catalog, files, home, init, kits, launch, memory, opener, packages, project, sends,
};
use sealedoff_protocol::{
    encode, Decoder, GuestMsg, HostMsg, ProjectEnd, StartupWhat, MAX_BATCH, MAX_FILE_CHUNK,
};
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The vsock port the agent listens on. The Mac's side uses the same number.
const PORT: u32 = 1024;
/// What this agent can do that not every agent can, for `Abilities`.
const ABILITIES: &[&str] = &[
    sealedoff_protocol::ABILITY_PROJECT,
    sealedoff_protocol::ABILITY_SERVICES,
    sealedoff_protocol::ABILITY_PAUSE,
    sealedoff_protocol::ABILITY_STARTUP,
    sealedoff_protocol::ABILITY_STARTUP_PACKED,
];
/// What the agent calls itself in its hello.
const VERSION: &str = concat!("sealedoff-agent ", env!("CARGO_PKG_VERSION"));

/// Runs the agent: prepares the VM, then serves each connection the host opens on a thread of its
/// own.
pub fn main() {
    init::boot();
    if std::process::id() == 1 {
        crate::children::collect();
    }
    init::start_compositor();
    if crate::user::has_home() {
        crate::sound::start();
    }
    opener::serve_opener();
    sends::serve_files();
    if crate::user::has_home() {
        crate::disk::give_back(HOME);
        memory::protect();
        memory::watch(opener::say_memory, opener::say_closed);
    }
    let listener = match VsockListener::bind(PORT) {
        Ok(l) => l,
        // Without the port nobody could ever reach this VM, so it is better off than running
        // unreachable.
        Err(e) => {
            eprintln!("sealedoff-agent: cannot listen for the Mac: {e}");
            return crate::sys::power_off();
        }
    };
    println!("SEALEDOFF AGENT READY");
    // One thread per connection: the host holds its control session open and opens a second
    // one to watch for "In a throwaway".
    let mut id = 0u64;
    loop {
        let conn = listener.accept();
        id += 1;
        // When no thread can be started the connection is dropped, and the Mac connects again.
        let started = std::thread::Builder::new().spawn(move || serve(conn, id));
        if let Err(e) = started {
            eprintln!("sealedoff-agent: a connection was not served: {e}");
        }
    }
}

/// The writing side of one connection, shared by the threads that answer on it. Each frame is
/// written whole under the lock, so frames from two threads never interleave.
#[derive(Clone)]
pub(crate) struct Out(Arc<Mutex<File>>);

/// Sends `msg` to the host. Returns false when it could not be sent, which mostly means that the
/// host has gone.
pub(crate) fn send(out: &mut Out, msg: &GuestMsg) -> bool {
    match encode(msg) {
        Ok(frame) => locked(&out.0).write_all(&frame).is_ok(),
        Err(e) => {
            eprintln!("sealedoff-agent: a message was not sent: {e}");
            false
        }
    }
}

/// Serves one host connection: says hello, then answers requests until the host goes away.
pub(crate) fn serve(conn: File, id: u64) {
    let Ok(write) = conn.try_clone() else {
        return;
    };
    let mut out = Out(Arc::new(Mutex::new(write)));
    let mut session = Session {
        id,
        put: None,
        receiving: files::Receiving::new(HOME),
        unpacking: None,
        packing: None,
        arriving: None,
    };
    serve_conn(conn, &mut out, &mut session);
    // Delete what was only half received. Anything that cannot be deleted now is cleared at the
    // next start.
    let _ = as_user(|| session.receiving.abort_all());
    opener::connection_gone(id);
}

/// The work one connection has begun and not finished.
pub(crate) struct Session {
    /// The connection's number, which tells its requests and sends from those of others.
    pub(crate) id: u64,
    /// A file being given to this Space with `PutFile`.
    pub(crate) put: Option<opener::Put>,
    /// Files being sent to this Space over this connection.
    receiving: files::Receiving,
    /// The files of a Space file being unpacked into this home.
    unpacking: Option<home::Unpacking>,
    /// This home being packed into a Space file.
    packing: Option<home::Packing>,
    /// A project that is coming in.
    arriving: Option<project::Arriving>,
}

/// Reads messages from `input` and handles them, one after the other, until the connection ends.
fn serve_conn(mut input: File, out: &mut Out, session: &mut Session) {
    let agent = VERSION.into();
    if !send(out, &GuestMsg::Hello { agent }) {
        return;
    }
    let mut decoder = Decoder::<HostMsg>::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = match input.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        decoder.push(&buf[..n]);
        loop {
            match decoder.next_msg() {
                Ok(Some(msg)) => {
                    if !handle(msg, out, session) {
                        return;
                    }
                }
                Ok(None) => break,
                // A malformed host stream: drop the connection; the host reconnects.
                Err(_) => return,
            }
        }
    }
}

/// Answers with a `Notification` titled `title`, as the older messages of the protocol are
/// answered. The host recognises the answer by its title, and reads from the first word of the body
/// how it went.
fn notify(out: &mut Out, title: &str, done: Done) -> bool {
    let (Ok(body) | Err(body)) = done;
    let body: String = body
        .chars()
        .filter(|c| !c.is_control() || *c == '\n')
        .take(1000)
        .collect();
    let title = title.into();
    send(out, &GuestMsg::Notification { title, body })
}

/// Answers `FetchCatalog` with the reason why there is no catalog to send.
pub(crate) fn no_catalog(out: &mut Out, why: &str) -> bool {
    let why = format!("could not fetch the catalog: {why}");
    notify(out, "catalog", Err(why))
}

/// Runs `f`, which may take minutes (a package install), and tells the host "still working" every
/// 15 s meanwhile, so that it can tell a long install from a hung one. The heartbeat has stopped by
/// the time this returns, before the caller sends the answer.
pub(crate) fn with_heartbeat<T>(out: &Out, f: impl FnOnce() -> T) -> T {
    let stop = Arc::new(AtomicBool::new(false));
    let beat = {
        let (mut out, stop) = (out.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut quarters = 0;
            while !stop.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(250));
                quarters += 1;
                if quarters % 60 == 0 && !notify(&mut out, "progress", Ok(String::new())) {
                    return;
                }
            }
        })
    };
    let r = f();
    stop.store(true, Ordering::SeqCst);
    // The thread only sends the heartbeat, so a panic in it changes nothing about `r`.
    let _ = beat.join();
    r
}

/// Sends `items` in as many messages as they need; `msg` is told which one is the last.
pub(crate) fn send_batches<T>(
    out: &mut Out,
    items: Vec<T>,
    msg: impl Fn(Vec<T>, bool) -> GuestMsg,
) -> bool {
    let mut items = items.into_iter().peekable();
    loop {
        let batch: Vec<T> = items.by_ref().take(MAX_BATCH).collect();
        let last = items.peek().is_none();
        if !send(out, &msg(batch, last)) {
            return false;
        }
        if last {
            return true;
        }
    }
}

/// Does what one message asks. Returning false ends the connection: the host has gone, or the VM is
/// ending.
fn handle(msg: HostMsg, out: &mut Out, session: &mut Session) -> bool {
    match msg {
        HostMsg::HelloAck { .. } => true,
        HostMsg::Ping { seq } => send(out, &GuestMsg::Pong { seq }),
        HostMsg::Shutdown => shut_down(),

        // Starting and opening the programs of this Space.
        HostMsg::Launch { app_id } => notify(out, "launch", launch::app(&app_id)),
        HostMsg::LaunchKit {
            app_id,
            without_asking,
            project,
        } => notify(
            out,
            "launch",
            launch::kit(&app_id, without_asking, project.as_deref()),
        ),
        HostMsg::Install { app_id } => notify(out, "install", launch::install_check(&app_id)),
        HostMsg::OpenFiles { path } => notify(out, "open", sends::open_files(&path)),
        HostMsg::MemorySize { mb } => {
            memory::hold(mb.into());
            true
        }
        HostMsg::Language { tag, locale, zone } => {
            crate::language::tell(&tag, &locale, &zone);
            true
        }

        // Building a system image. These are for a builder VM.
        HostMsg::ListApps => catalog::list_apps(out),
        HostMsg::FetchCatalog => catalog::fetch_catalog(out),
        HostMsg::FetchTools => catalog::fetch_tools(out),
        HostMsg::SystemChange { add, remove } => {
            let done = packages::change(out, &add, &remove);
            notify(out, "system", done)
        }
        HostMsg::SystemUpgrade => system_upgrade(out),
        HostMsg::Translations { languages } => {
            let done = packages::translations(out, &languages);
            notify(out, "system", done)
        }
        HostMsg::KitFiles { write, remove } => notify(out, "system", kits::files(&write, &remove)),
        HostMsg::KitFetch { fetch, remove } => {
            let done = with_heartbeat(out, || kits::fetch(&fetch, &remove));
            notify(out, "system", done)
        }

        // "In a throwaway": files and links that leave this Space for a throwaway, and those that
        // arrive in one.
        HostMsg::Watch => {
            opener::watch(session.id, out);
            crate::services::tell();
            true
        }
        HostMsg::FileRequest { request } => {
            opener::send_requested(request, out);
            true
        }
        HostMsg::OpenAnswer { request, opened } => {
            opener::answer(request, opened);
            true
        }
        HostMsg::LinkRule { on } => notify(out, "links", opener::link_rule(on)),
        HostMsg::PutFile {
            name,
            data,
            first,
            last,
        } => match as_user(|| opener::put_file(session, &name, &data, first, last)) {
            Ok(Some(done)) => notify(out, "file", done),
            Ok(None) => true,
            Err(_) => false,
        },
        HostMsg::OpenFile { name } => notify(out, "open", launch::open_file(&name)),
        HostMsg::OpenLink { url } => notify(out, "open", launch::open_link(&url)),

        // Files sent from this Space.
        HostMsg::SendPull { request } => sends::send_pull(request, out, session.id),
        HostMsg::SendCancel { request } => {
            sends::forget_send(request, session.id);
            true
        }
        HostMsg::SendFinish { request, delete } => {
            sends::send_finish(request, delete, out, session.id)
        }

        // Files sent to this Space. A step that panics ends the connection, and what had arrived is
        // deleted.
        HostMsg::Room => {
            let free = files::room(Path::new(HOME));
            send(out, &GuestMsg::Room { free })
        }
        HostMsg::ReceiveStart { transfer, from } => {
            as_user(|| session.receiving.start(transfer, &from)).is_ok()
        }
        HostMsg::ReceiveEntry {
            transfer,
            path,
            folder,
            modified,
        } => as_user(|| session.receiving.entry(transfer, &path, folder, modified)).is_ok(),
        HostMsg::ReceiveData {
            transfer,
            data,
            last,
        } => as_user(|| session.receiving.data(transfer, &data, last)).is_ok(),
        HostMsg::ReceiveCommit { transfer } => receive_commit(transfer, out, session),
        HostMsg::ReceiveAbort { transfer } => as_user(|| session.receiving.abort(transfer)).is_ok(),

        // The files of a Space file, unpacked into the home or packed from it.
        HostMsg::HomeUnpack {
            size,
            entries,
            bytes,
        } => {
            let owner = (crate::user::UID, crate::user::GID);
            session.unpacking = home::Unpacking::begin(HOME, owner, size, entries, bytes).ok();
            true
        }
        HostMsg::HomeBytes { data, last } => home_bytes(&data, last, out, session),
        HostMsg::HomePack => {
            session.packing = home::Packing::begin(HOME).ok();
            true
        }
        HostMsg::HomePull => home_pull(out, session),

        // A project from the Mac. Its files are written with the user's rights, on a thread that
        // takes them once for the whole of it.
        HostMsg::ProjectStart {
            name,
            entries,
            bytes,
        } => {
            let tag = session.id;
            session.arriving = project::Arriving::begin(move |from, sent| {
                as_user(|| {
                    let home = Path::new(HOME);
                    let most = (entries, bytes);
                    project::receive(from, sent, home, tag, &name, most, files::free_bytes)
                })
                .unwrap_or(ProjectEnd::Failed)
            })
            .ok();
            true
        }
        HostMsg::ProjectBytes { data } => {
            if let Some(a) = session.arriving.as_mut() {
                a.bytes(&data);
            }
            true
        }
        HostMsg::ProjectDone { entries, bytes } => {
            let end = session.arriving.take().map(|a| a.end(entries, bytes));
            let end = end.unwrap_or(ProjectEnd::Failed);
            send(out, &GuestMsg::ProjectEnded(end))
        }
        HostMsg::Abilities => {
            let known = ABILITIES.iter().map(|a| a.to_string()).collect();
            send(out, &GuestMsg::Abilities { known })
        }

        // Programs that run in the background.
        HostMsg::Services { run } => {
            crate::services::run(&run);
            true
        }
        HostMsg::ServiceEmpty { service } => {
            let ok = with_heartbeat(out, || crate::services::empty(service));
            send(out, &GuestMsg::ServiceEmptied { ok })
        }

        // The start-up script. A Space that has no home, such as a builder, runs none.
        HostMsg::StartupFile {
            path,
            mode,
            data,
            first,
            last,
        } => {
            if crate::user::has_home() {
                crate::startup::file(&path, mode, &data, first, last);
            }
            true
        }
        HostMsg::StartupPacked { entries, bytes } => {
            if crate::user::has_home() {
                crate::startup::packed(entries, bytes);
            }
            true
        }
        HostMsg::StartupRun { within } => {
            if crate::user::has_home() {
                crate::startup::run(within, crate::services::told());
            }
            send(out, &crate::startup::said(StartupWhat::Script, 0))
        }
        HostMsg::StartupCheck { within } => {
            if crate::user::has_home() {
                crate::startup::check(within);
            }
            send(out, &crate::startup::said(StartupWhat::Check, 0))
        }
        HostMsg::StartupAsk { what, from } => send(out, &crate::startup::said(what, from)),

        // A USB device that the Space's owner handed to it, arriving and leaving.
        HostMsg::Device { drive } => {
            let (found, readable) = crate::usb::arrived(drive);
            send(out, &GuestMsg::DeviceReady { found, readable })
        }
        HostMsg::DeviceLeaving => {
            let clean = crate::usb::leaving();
            send(out, &GuestMsg::DeviceDone { clean })
        }

        // A Space's network, checked from inside it.
        HostMsg::NetProbe { probe } => {
            let (ok, detail) = crate::probe::run(&probe);
            send(out, &GuestMsg::Probed { ok, detail })
        }

        // Messages for an appliance.
        HostMsg::ApplianceStart {
            role,
            rules,
            keeps,
            last,
            vpn,
        } => {
            let state = appliance::start(role, rules, keeps, last, vpn);
            send(out, &GuestMsg::ApplianceState(state))
        }
        HostMsg::ApplianceStatus => send(out, &GuestMsg::ApplianceState(appliance::state())),
        HostMsg::Hold { hold } => send(out, &GuestMsg::ApplianceState(appliance::hold(hold))),
        HostMsg::ExitCheck => {
            let (is_tor, detail) = with_heartbeat(out, appliance::exit_check);
            send(out, &GuestMsg::ExitChecked { is_tor, detail })
        }
        HostMsg::ApplianceFlows => {
            let (flows, circuits) = appliance::flows();
            send(out, &GuestMsg::ApplianceFlows { flows, circuits })
        }
        HostMsg::ApplianceStopped => send(out, &appliance::stopped()),
        // Before a pause every file is written to the disk, and after it the clock is set.
        HostMsg::WriteOut => {
            crate::sys::sync();
            send(out, &GuestMsg::WrittenOut)
        }
        HostMsg::Clock { ms } => {
            set_clock(ms);
            true
        }
        HostMsg::ApplianceClose { id } => {
            appliance::close(id);
            true
        }
        HostMsg::ApplianceAllow { names } => {
            appliance::allow(names);
            true
        }
        HostMsg::AppliancePause { secs } => {
            appliance::pause(secs);
            true
        }
        HostMsg::ApplianceFirewalls { rules } => {
            appliance::judge_by(&rules);

            true
        }
        HostMsg::ApplianceNewPath => {
            appliance::new_path();
            true
        }

        // Messages for the compositor, which has a connection of its own, and two that no engine sends
        // any more; the agent ignores them.
        HostMsg::ApplianceRules { .. }
        | HostMsg::ApplianceBlock { .. }
        | HostMsg::Key { .. }
        | HostMsg::Pointer { .. }
        | HostMsg::Resize { .. }
        | HostMsg::Close { .. }
        | HostMsg::Scroll { .. }
        | HostMsg::Scale { .. }
        | HostMsg::Pinch { .. }
        | HostMsg::Keymap { .. }
        | HostMsg::KeyTable { .. }
        | HostMsg::Focus { .. }
        | HostMsg::Preedit { .. }
        | HostMsg::Commit { .. }
        | HostMsg::ClipboardRequest { .. }
        | HostMsg::ClipboardSet { .. } => true,
    }
}

/// Carries out `SystemUpgrade`: sends the list of packages that changed, then how it went. When the
/// answer is `unchanged`, the host does not save a new version of the image.
fn system_upgrade(out: &mut Out) -> bool {
    let changes = match packages::upgrade(out) {
        Ok(changes) => changes,
        Err(e) => return notify(out, "system", Err(e)),
    };
    let word = match changes.is_empty() {
        true => "unchanged",
        false => "changed",
    };
    send_batches(out, changes, |changes, last| GuestMsg::Updated {
        changes,
        last,
    }) && notify(out, "system", Ok(word.into()))
}

/// Carries out `ReceiveCommit`: every file has arrived, so they are moved to their place in the
/// home, and the host is told the names they got there.
fn receive_commit(transfer: u32, out: &mut Out, session: &mut Session) -> bool {
    let landed =
        as_user(|| session.receiving.commit(transfer)).unwrap_or_else(|e| Err(e.to_string()));
    let ok = landed.is_ok();
    let mut names = landed.unwrap_or_else(|e| {
        // The log gets the reason only, never a file's name.
        eprintln!("sealedoff-agent: a send into this Space failed: {e}");
        Vec::new()
    });
    // The protocol carries at most one batch of names.
    names.truncate(MAX_BATCH);
    send(
        out,
        &GuestMsg::Received {
            transfer,
            ok,
            names,
        },
    )
}

/// Carries out `HomeBytes`: takes the next bytes of a Space file's files. After the last ones it
/// answers with the code of the rule the files broke, or with an empty code.
fn home_bytes(data: &[u8], last: bool, out: &mut Out, session: &mut Session) -> bool {
    if let Some(u) = session.unpacking.as_mut() {
        u.bytes(data);
    }
    if !last {
        return true;
    }
    let code = match session.unpacking.take() {
        Some(u) => u.end(),
        None => home::not_read(),
    };
    send(out, &GuestMsg::HomeUnpacked { code })
}

/// Carries out `HomePull`: sends the next piece of the packed home, and after the last one what was
/// packed.
fn home_pull(out: &mut Out, session: &mut Session) -> bool {
    let data = match session.packing.as_mut() {
        Some(p) => p.pull(MAX_FILE_CHUNK),
        None => Vec::new(),
    };
    let last = data.is_empty();
    if !send(out, &GuestMsg::HomeData { data, last }) {
        return false;
    }
    if !last {
        return true;
    }
    let (code, entries, bytes, left_out) = match session.packing.take() {
        Some(mut p) => p.end(),
        None => (home::not_read(), 0, 0, 0),
    };
    send(
        out,
        &GuestMsg::HomePacked {
            code,
            entries,
            bytes,
            left_out,
        },
    )
}

/// Sets the clock to `ms` milliseconds after 1970, after a pause, during which the Space's clock
/// stood still.
fn set_clock(ms: u64) {
    let was = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64);
    let now = libc::timespec {
        tv_sec: (ms / 1000) as _,
        tv_nsec: (ms % 1000 * 1_000_000) as libc::c_long,
    };
    // SAFETY: `now` is one whole `timespec`, and the call only reads it.
    if unsafe { libc::clock_settime(libc::CLOCK_REALTIME, &now) } != 0 {
        eprintln!(
            "sealedoff-agent: the clock was not set: {}",
            std::io::Error::last_os_error()
        );
    } else {
        println!("sealedoff-agent: the clock went on {} ms", ms as i64 - was);
    }
}

/// Carries out `Shutdown`: ends the VM.
///
/// The Space's apps are closed first, so that they can save what they hold. What is already written
/// is synced to the disk before that, in case an app takes longer to close than the host waits.
/// Containers and databases are asked at the same time as the apps, and may take a little longer.
fn shut_down() -> bool {
    appliance::stop();
    if crate::user::has_home() {
        crate::sys::sync();
        crate::sound::stop();
        let since = std::time::Instant::now();
        let asked = crate::services::ask_to_end();
        crate::user::end_apps();
        crate::startup::end();
        crate::sys::sync();
        if !crate::services::wait_for_end(since, asked) {
            // Something was cut off. The Mac learns that from a Space that does not switch itself off in
            // time: all is written, and the Mac stops it a moment later.
            crate::sys::sync();
            return false;
        }
    }
    crate::sys::power_off();
    false
}
