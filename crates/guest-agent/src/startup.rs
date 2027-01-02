// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps a Space's start-up folder, runs its script as root before the apps open, and runs its
//! check as the ordinary user when asked.
//!
//! A start-up script sets a Space up as its administrator: names, certificates, servers. The system
//! is new at every start, so the script runs at every start. It is the one program of a Space that
//! the owner lets run as root; everything it can reach is this Space, because the wall is the VM
//! and not the account.
//!
//! How it works:
//! 1. The Mac sends the folder, file by file ([`file`]). It is written below `/etc/sealedoff`, which
//!    only root can change and which is gone when the VM ends.
//! 2. [`run`] starts the file `run` as root, once for a start and only after the Mac has said which
//!    services run: the kernel takes no more parts from then on, and this module sees to that
//!    again itself. What the script prints is kept up to a limit, and it is ended with all it
//!    started if it takes longer than it was given.
//! 3. No app is started while the script runs ([`wait`]). What the script leaves running goes on, in
//!    a group of its own that counts in the Space's memory, and is ended when the Space closes
//!    ([`end`]).
//! 4. [`check`] runs the file `check` as the Space's ordinary user, as an app is run.
//! 5. [`said`] answers how a run is doing, with a part of what it printed.
//!
//! Where it fits:
//! - Called by `agent.rs` for `StartupFile`, `StartupRun`, `StartupCheck` and `StartupAsk`, by
//!   `launch.rs` before it starts an app, and by the shutdown.
//! - `crates/engine/src/startup.rs` keeps the folder on the Mac and decides whether it may run.

use crate::children::Start;
use crate::sys::{locked, PATH};
use sealedoff_protocol::guest::HOME;
use sealedoff_protocol::{
    startup_mode_ok, startup_path_ok, GuestMsg, StartupState, StartupWhat, MAX_FILE_CHUNK,
    MAX_STARTUP_BYTES, MAX_STARTUP_FILES, MAX_STARTUP_OUTPUT, MAX_STARTUP_WITHIN, STARTUP_CHECK,
    STARTUP_PACKED, STARTUP_RUN,
};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Where the folder is kept. Only root can write below `/etc`, and the system disk is new at every
/// start, so nothing of an earlier start is here.
const DIR: &str = "/etc/sealedoff/startup";

/// The home the script is given. It is in memory and root's own: the Space's home belongs to its
/// user, and a program that ran as root with that home would leave root's files in it.
const ROOTS_HOME: &str = "/run/sealedoff-startup";

/// The name of the cgroup of what the script starts, and of what the check starts, below the
/// services' group.
const SCRIPT_GROUP: &str = "startup";
const CHECK_GROUP: &str = "startup-check";

/// How long what the script left running gets to end when the Space closes.
const END_WITHIN: Duration = Duration::from_secs(3);

/// One run: the script's, or the check's.
struct Run {
    state: StartupState,
    exit: i32,
    began: Option<Instant>,
    seconds: u32,
    /// What it printed, up to [`MAX_STARTUP_OUTPUT`].
    output: Vec<u8>,
    /// Whether it printed more than is kept.
    cut: bool,
}

impl Run {
    const fn new() -> Run {
        Run {
            state: StartupState::NotRun,
            exit: 0,
            began: None,
            seconds: 0,
            output: Vec::new(),
            cut: false,
        }
    }

    /// Adds `bytes` to what is kept, as far as there is room.
    fn printed(&mut self, bytes: &[u8]) {
        let room = MAX_STARTUP_OUTPUT - self.output.len();
        self.output
            .extend_from_slice(&bytes[..bytes.len().min(room)]);
        self.cut |= bytes.len() > room;
    }
}

/// The folder as it arrives, and the two runs.
struct Startup {
    /// How many files came, and how many bytes.
    files: usize,
    bytes: u64,
    /// The file that is being written.
    open: Option<(PathBuf, File, u32)>,
    /// Whether a file could not be kept. The script is then not run.
    broken: Option<String>,
    script: Run,
    check: Run,
}

static STARTUP: Mutex<Startup> = Mutex::new(Startup {
    files: 0,
    bytes: 0,
    open: None,
    broken: None,
    script: Run::new(),
    check: Run::new(),
});

/// Returns the run that `what` names.
fn run_of(s: &mut Startup, what: StartupWhat) -> &mut Run {
    match what {
        StartupWhat::Script => &mut s.script,
        StartupWhat::Check => &mut s.check,
    }
}

/// Takes the next part of a file of the folder. A part that does not fit the rules breaks the
/// folder, and the script is not run.
pub fn file(path: &str, mode: u32, data: &[u8], first: bool, last: bool) {
    let mut s = locked(&STARTUP);
    // Once the script has been asked for, the folder is what it is: nothing is added to what runs.
    if s.script.state != StartupState::NotRun || s.broken.is_some() {
        return;
    }
    if let Err(e) = keep(&mut s, path, mode, data, first, last) {
        s.open = None;
        s.broken = Some(format!("the start-up folder did not arrive: {path}: {e}"));
    }
}

/// Writes one part of a file, and sets the file's mode with its last part.
fn keep(
    s: &mut Startup,
    path: &str,
    mode: u32,
    data: &[u8],
    first: bool,
    last: bool,
) -> Result<(), String> {
    if !startup_path_ok(path) || !startup_mode_ok(mode) || data.len() > MAX_FILE_CHUNK {
        return Err("not a file of a start-up folder".into());
    }
    s.bytes += data.len() as u64;
    if s.bytes > MAX_STARTUP_BYTES {
        return Err("the folder is too large".into());
    }
    let to = Path::new(DIR).join(path);
    if first {
        s.files += 1;
        if s.files > MAX_STARTUP_FILES {
            return Err("the folder has too many files".into());
        }
        let parent = to.parent().unwrap_or(Path::new(DIR));
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o755)
            .create(parent)
            .map_err(|e| e.to_string())?;
        let file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .custom_flags(libc::O_NOFOLLOW)
            .mode(0o600)
            .open(&to)
            .map_err(|e| e.to_string())?;
        s.open = Some((to.clone(), file, mode));
    }
    let Some((open, file, _)) = s.open.as_mut().filter(|(p, _, _)| *p == to) else {
        return Err("a part came without its beginning".into());
    };
    file.write_all(data).map_err(|e| e.to_string())?;
    if last {
        fs::set_permissions(open, fs::Permissions::from_mode(mode)).map_err(|e| e.to_string())?;
        s.open = None;
    }
    Ok(())
}

/// Unpacks the folder that came as one packed file, as a Space file brought it. The Mac never opened
/// it: here, in the Space it is for, is the first place where it is. One that breaks a rule of the
/// format breaks the folder, and the script is not run.
pub fn packed(entries: u64, bytes: u64) {
    let mut s = locked(&STARTUP);
    if s.script.state != StartupState::NotRun || s.broken.is_some() {
        return;
    }
    if let Err(why) = unpack(Path::new(DIR), entries, bytes) {
        s.broken = Some(format!("the start-up script can't be unpacked: {why}"));
    }
}

/// Unpacks the file [`STARTUP_PACKED`] of the folder `dir` into that folder, and takes it away.
fn unpack(dir: &Path, entries: u64, bytes: u64) -> Result<(), String> {
    use sealedoff_spacefile::archive::{self, Unpack};
    use sealedoff_spacefile::card::{Part, PartKind};
    let at = dir.join(STARTUP_PACKED);
    let from = File::open(&at).map_err(|e| e.to_string())?;
    // It is open, and its place is free for a file of that name inside it.
    fs::remove_file(&at).map_err(|e| e.to_string())?;
    let part = Part {
        kind: PartKind::Startup,
        size: from.metadata().map_err(|e| e.to_string())?.len(),
        sha256: String::new(),
        entries,
        bytes,
    };
    let into = Unpack {
        owner: None,
        over: false,
    };
    archive::unpack_into(from, &part, dir, into)
        .map(|_| ())
        .map_err(|r| r.code.as_str().to_string())
}

/// Starts the script as root, and ends it after `within` seconds if it is still going. Only the
/// first call of a start does anything. `told` says whether the Mac has said which services run:
/// before that the script is refused, because the kernel could still take parts.
pub fn run(within: u32, told: bool) {
    let mut s = locked(&STARTUP);
    if s.script.state != StartupState::NotRun {
        return;
    }
    let refused = if !told {
        Some("the Space was not told what it runs yet".to_string())
    } else if s.open.is_some() {
        Some("the start-up folder did not arrive whole".to_string())
    } else {
        s.broken.clone()
    };
    if let Some(why) = refused {
        s.script.state = StartupState::NotStarted;
        s.script.printed(format!("sealedoff: {why}\n").as_bytes());
        return;
    }
    // The Mac's word on services has fixed the kernel already. It is fixed here once more, so that
    // no order of messages lets a program that is root add to it or replace it.
    for lock in ["modules_disabled", "kexec_load_disabled"] {
        let _ = fs::write(Path::new("/proc/sys/kernel").join(lock), "1");
    }
    let _ = fs::DirBuilder::new().mode(0o700).create(ROOTS_HOME);
    // The folder has to be root's own and nobody else's to write: `/run` is open to every program.
    let ours = fs::symlink_metadata(ROOTS_HOME).is_ok_and(|m| {
        use std::os::unix::fs::MetadataExt;
        m.is_dir() && m.uid() == 0 && m.mode() & 0o022 == 0
    });
    let mut cmd = Command::new(Path::new(DIR).join(STARTUP_RUN));
    cmd.env_clear()
        .env("PATH", PATH)
        .env("USER", "root")
        .env("LOGNAME", "root")
        .env("HOME", if ours { ROOTS_HOME } else { DIR })
        .env("SEALEDOFF_USER", crate::user::NAME)
        .env("SEALEDOFF_HOME", HOME)
        .current_dir(DIR);
    crate::user::run_as_root(&mut cmd, &group(SCRIPT_GROUP).join("cgroup.procs"));
    begin(&mut s, StartupWhat::Script, cmd, within);
}

/// Starts the check as the Space's ordinary user, with what an app is given, and ends it after
/// `within` seconds if it is still going. While one runs, another is not started.
pub fn check(within: u32) {
    let mut s = locked(&STARTUP);
    if s.check.state == StartupState::Running {
        return;
    }
    s.check = Run::new();
    let mut cmd = Command::new(Path::new(DIR).join(STARTUP_CHECK));
    cmd.env_clear().env("PATH", PATH).current_dir(HOME);
    // What an app is given, so that the check sees the Space as an app does. Apps are started on
    // Linux only, where the agent runs; the tests of this file run on the Mac too.
    #[cfg(target_os = "linux")]
    cmd.envs(crate::launch::APP_ENV.iter().copied())
        .envs(crate::language::env());
    crate::user::run_in_group(&mut cmd, &group(CHECK_GROUP).join("cgroup.procs"), false);
    begin(&mut s, StartupWhat::Check, cmd, within);
}

/// Returns the cgroup called `name` below that of the services.
fn group(name: &str) -> PathBuf {
    Path::new(crate::memory::SERVICES).join(name)
}

/// Starts `cmd` as the run `what`, with what it prints going to the run, and leaves a thread to
/// wait for it.
fn begin(s: &mut Startup, what: StartupWhat, mut cmd: Command, within: u32) {
    let name = match what {
        StartupWhat::Script => SCRIPT_GROUP,
        StartupWhat::Check => CHECK_GROUP,
    };
    let _ = fs::create_dir_all(group(name));
    let started = crate::sys::pipe().and_then(|(read, write)| {
        let child = cmd
            .stdin(Stdio::null())
            .stdout(write.try_clone()?)
            .stderr(write)
            .start()?;
        Ok((read, child))
    });
    // `cmd` holds the writing end until it is dropped, and the reader below would wait for it.
    drop(cmd);
    let run = run_of(s, what);
    let (read, child) = match started {
        Ok(both) => both,
        Err(e) => {
            run.state = StartupState::NotStarted;
            run.printed(format!("sealedoff: it could not be started: {e}\n").as_bytes());
            return;
        }
    };
    run.state = StartupState::Running;
    run.began = Some(Instant::now());
    let within = Duration::from_secs(within.clamp(1, MAX_STARTUP_WITHIN).into());
    std::thread::spawn(move || read_all(read, what));
    std::thread::spawn(move || wait_for(child, what, name, within));
}

/// Keeps what comes out of `from` for the run `what`, until everything that could print has gone.
/// A server the script left running can still print, so this may go on for as long as the Space is
/// open; beyond the limit it is read and dropped, so that the server never waits for a reader.
fn read_all(mut from: File, what: StartupWhat) {
    let mut buf = [0u8; 8192];
    loop {
        match from.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => run_of(&mut locked(&STARTUP), what).printed(&buf[..n]),
        }
    }
}

/// Waits for `child` to end, or ends it and all it started after `within`, and writes down how it
/// went.
fn wait_for(mut child: crate::children::Held, what: StartupWhat, name: &str, within: Duration) {
    let began = Instant::now();
    let (state, exit) = loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                use std::os::unix::process::ExitStatusExt;
                let exit = status.code().or(status.signal().map(|s| 128 + s));
                break (StartupState::Ended, exit.unwrap_or(-1));
            }
            Ok(None) if began.elapsed() < within => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                // Everything it started goes with it: a set-up that was cut off half way is not
                // left running as root beside the apps.
                kill(name);
                let _ = child.wait();
                break (StartupState::TimedOut, -1);
            }
        }
    };
    let mut s = locked(&STARTUP);
    let run = run_of(&mut s, what);
    run.state = state;
    run.exit = exit;
    run.seconds = began.elapsed().as_secs().try_into().unwrap_or(u32::MAX);
}

/// Ends every process of the group `name` at once.
fn kill(name: &str) {
    let _ = fs::write(group(name).join("cgroup.kill"), "1");
}

/// Returns the answer to a question about the run `what`: how it is doing, and what it printed from
/// the place `from` on, as much as fits one message.
pub fn said(what: StartupWhat, from: u32) -> GuestMsg {
    let mut s = locked(&STARTUP);
    let run = run_of(&mut s, what);
    let from = (from as usize).min(run.output.len());
    let to = run.output.len().min(from + MAX_FILE_CHUNK);
    let seconds = match (run.state, run.began) {
        (StartupState::Running, Some(began)) => began.elapsed().as_secs().try_into().unwrap_or(0),
        _ => run.seconds,
    };
    GuestMsg::Startup {
        what,
        state: run.state,
        exit: run.exit,
        seconds,
        from: from as u32,
        output: run.output[from..to].to_vec(),
        more: to < run.output.len(),
        cut: run.cut,
    }
}

/// Waits until the script is no longer running. An app is started only after this, so that what the
/// script sets up is there when the app looks for it.
pub fn wait() {
    while locked(&STARTUP).script.state == StartupState::Running {
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Ends what the script and the check left running, as the Space closes: they are asked first, and
/// what is still there a little later is ended.
pub fn end() {
    let groups = [group(SCRIPT_GROUP), group(CHECK_GROUP)];
    let left = || -> Vec<libc::pid_t> {
        groups
            .iter()
            .flat_map(|g| crate::memory::members(g))
            .collect()
    };
    for pid in left() {
        crate::sys::signal(pid, libc::SIGTERM);
    }
    let until = Instant::now() + END_WITHIN;
    while !left().is_empty() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    kill(SCRIPT_GROUP);
    kill(CHECK_GROUP);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a run prints is kept up to the limit and no further, and the run says that it was cut.
    #[test]
    fn what_is_printed_is_kept_up_to_the_limit() {
        let mut run = Run::new();
        run.printed(b"ready\n");
        assert_eq!((run.output.as_slice(), run.cut), (&b"ready\n"[..], false));
        run.printed(&vec![b'x'; MAX_STARTUP_OUTPUT]);
        assert_eq!((run.output.len(), run.cut), (MAX_STARTUP_OUTPUT, true));
        run.printed(b"more");
        assert_eq!(run.output.len(), MAX_STARTUP_OUTPUT);
    }

    /// A file of the folder is refused when its path leaves the folder, when its mode is not one of
    /// the two, and when no beginning came before a part.
    #[test]
    fn a_file_that_does_not_fit_is_refused() {
        let new = || Startup {
            files: 0,
            bytes: 0,
            open: None,
            broken: None,
            script: Run::new(),
            check: Run::new(),
        };
        for (path, mode, first) in [
            ("../run", 0o755, true),
            ("/etc/passwd", 0o644, true),
            ("run", 0o4755, true),
            ("run", 0o755, false),
        ] {
            assert!(
                keep(&mut new(), path, mode, b"x", first, true).is_err(),
                "{path} {mode:o}"
            );
        }
    }

    /// A packed folder is unpacked where it lies, with what can be run; one with a link in it, which a
    /// start-up folder can't have, is refused by its code.
    #[test]
    fn a_packed_folder_is_unpacked_in_its_place() {
        use sealedoff_spacefile::archive::{self, Times};
        use sealedoff_spacefile::card::PartKind;
        let from = tempfile::tempdir().unwrap();
        fs::write(from.path().join("run"), "#!/bin/sh\n").unwrap();
        fs::set_permissions(from.path().join("run"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(from.path().join("packed"), "x").unwrap();
        let put = |kind| {
            let to = tempfile::tempdir().unwrap();
            let out = File::create(to.path().join(STARTUP_PACKED)).unwrap();
            let (_, p) =
                archive::pack_dir(from.path(), out, kind, Times::Reproducible, &[]).unwrap();
            (to, p.entries, p.bytes)
        };
        let (to, entries, bytes) = put(PartKind::Startup);
        unpack(to.path(), entries, bytes).unwrap();
        let mode = |n: &str| {
            fs::metadata(to.path().join(n))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!((mode("run"), mode("packed")), (0o555, 0o444));
        std::os::unix::fs::symlink("/bin/sh", from.path().join("link")).unwrap();
        let (to, entries, bytes) = put(PartKind::Files);
        let refused = unpack(to.path(), entries, bytes).unwrap_err();
        assert!(refused.starts_with("SF-4"), "{refused}");
    }
}
