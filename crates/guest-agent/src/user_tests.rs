// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests that an app cannot turn the agent, which is root, against the system.
//!
//! Each test does what a hostile app could try, on the real thing: the agent serves its connection
//! to the Mac and its two sockets for apps, and the app is a process of the Space's user.
//!
//! How it works:
//! - [`Space`] prepares the home and some files that belong to root, for one test at a time.
//! - [`app`] runs a shell script as an app, and [`Mac`] plays the Mac's end of a connection.
//!
//! Where it fits:
//! - These tests run only in the VM of `scripts/guest-tests.sh`. They need root, mount the home
//!   from `/dev/vdb` as the start of a Space does, and write to the system around them.
//! - What they test is mostly `as_user` in `user.rs`, and its use in `opener.rs`, `sends.rs` and
//!   `files.rs`.

use crate::agent;
use crate::elsewhere::{DOWNLOADS, OPEN_SOCKET};
use crate::files::{self, Ask, FILES_SOCKET};
use crate::sys::locked;
use crate::user::{self, as_user, HOME, UID};
use sealedoff_protocol::{encode, Decoder, Elsewhere, GuestMsg, HostMsg, SendMode, INCOMING};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::{symlink, FileExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Mutex, MutexGuard, Once};
use std::time::{Duration, Instant};

/// The text in the files that no app may read.
const SECRET: &str = "only root may read this";
/// A folder of root's that everyone may read, with one file that only root may read.
const ROOTS: &str = "/srv/roots";
/// A folder that only root may enter. The files in it have ordinary permissions, so the folder
/// alone protects them.
const CLOSED: &str = "/srv/closed";

/// The Space, with an empty home. Only one test holds it at a time.
struct Space(#[allow(dead_code, reason = "held until the test ends")] MutexGuard<'static, ()>);

impl Space {
    /// Empties the home and makes root's files again. The first call also mounts the home and opens
    /// the agent's sockets.
    fn new() -> Self {
        static ONE: Mutex<()> = Mutex::new(());
        static START: Once = Once::new();
        assert!(
            std::env::var_os("SEALEDOFF_GUEST_TESTS").is_some(),
            "this changes the system it runs on: use scripts/guest-tests.sh"
        );
        let one = locked(&ONE);
        START.call_once(|| {
            // When the disk is missing, opening the home fails and nothing is put in its place.
            fs::rename("/dev/vdb", "/dev/vdb.away").unwrap();
            assert!(!crate::init::open_home());
            fs::rename("/dev/vdb.away", "/dev/vdb").unwrap();
            assert!(crate::init::open_home());
            crate::opener::serve_opener();
            crate::sends::serve_files();
        });
        for e in fs::read_dir(HOME).unwrap().flatten() {
            let _ = fs::remove_dir_all(e.path()).or_else(|_| fs::remove_file(e.path()));
        }
        let _ = fs::remove_dir_all(ROOTS);
        let _ = fs::remove_dir_all(CLOSED);
        fs::create_dir_all(ROOTS).unwrap();
        fs::write(format!("{ROOTS}/kept.txt"), "root's own").unwrap();
        fs::write(format!("{ROOTS}/secret.txt"), SECRET).unwrap();
        fs::set_permissions(
            format!("{ROOTS}/secret.txt"),
            fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        fs::create_dir_all(format!("{CLOSED}/open")).unwrap();
        fs::write(format!("{CLOSED}/open/inner.txt"), SECRET).unwrap();
        fs::write(format!("{CLOSED}/file.txt"), SECRET).unwrap();
        fs::set_permissions(CLOSED, fs::Permissions::from_mode(0o700)).unwrap();
        Space(one)
    }

    /// Checks that root's folder is exactly as it was made.
    fn roots_is_untouched(&self) {
        let mut names: Vec<_> = fs::read_dir(ROOTS)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, ["kept.txt", "secret.txt"]);
        assert_eq!(
            fs::read(format!("{ROOTS}/kept.txt")).unwrap(),
            b"root's own"
        );
        let m = fs::metadata(ROOTS).unwrap();
        assert_eq!((m.uid(), m.mode() & 0o777), (0, 0o755));
    }
}

/// Runs `script` in the home as an app: a process of the user's, started as every app is. Returns
/// what it printed, or its errors when it failed.
fn app(script: &str) -> Result<String, String> {
    let mut sh = Command::new("/bin/sh");
    sh.args(["-e", "-c", script]).current_dir(HOME);
    user::run_as_user(&mut sh);
    let out = sh.output().unwrap();
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    match out.status.success() {
        true => Ok(text(&out.stdout)),
        false => Err(text(&out.stderr)),
    }
}

fn home(path: &str) -> PathBuf {
    Path::new(HOME).join(path)
}

/// The home is at a path of the user's own, with the folders a home has, and the path it had before
/// leads to the same files.
#[test]
fn the_home_has_its_folders_and_its_old_path_leads_to_it() {
    use sealedoff_protocol::guest::{furnish, HOME_FOLDERS, OLD_HOME, USER_DIRS};
    let _space = Space::new();
    // The home was emptied for this test. The start of a Space's first app furnishes it like this.
    as_user(|| furnish(Path::new(HOME))).unwrap();
    for f in HOME_FOLDERS.iter().chain([&USER_DIRS]) {
        let m = fs::symlink_metadata(home(f)).unwrap();
        assert_eq!((m.uid(), m.gid()), (UID, user::GID), "{f}");
    }
    assert_eq!(fs::read_link(OLD_HOME).unwrap(), Path::new(HOME));
    let account = fs::read_to_string("/etc/passwd").unwrap();
    assert!(account.contains(&format!("user:x:1000:1000:user:{HOME}:")));
    let said = app(&format!(
        "pwd; echo $HOME; echo kept > Documents/a.txt; cat {OLD_HOME}/Documents/a.txt"
    ));
    assert_eq!(said.unwrap(), format!("{HOME}\n{HOME}\nkept\n"));
}

/// The test's home is a file system of 2 GB on a disk of 4 GB. Opening it makes it as large as the disk,
/// and it can say afterwards what is free.
#[test]
fn a_home_grows_to_the_size_of_its_disk() {
    let _space = Space::new();
    let size = Path::new("/sys/class/block/vdb/size");
    let units: u64 = fs::read_to_string(size).unwrap().trim().parse().unwrap();
    assert_eq!(units * 512, 4 << 30);
    // Its own tables take some of the disk.
    let free = files::free_bytes(Path::new(HOME)).unwrap();
    assert!(free > 3 << 30, "{free}");
    fs::write(home("kept"), "before").unwrap();
    crate::disk::grow(Path::new(HOME), size).expect("a second time does nothing");
    fs::write(home("large"), vec![7u8; 64 << 20]).unwrap();
    crate::sys::sync();
    let less = crate::disk::trim(Path::new(HOME)).unwrap();
    fs::remove_file(home("large")).unwrap();
    crate::sys::sync();
    let more = crate::disk::trim(Path::new(HOME)).unwrap();
    // The kernel only names what became free since it was asked last.
    assert!(less > 3 << 30 && more >= 64 << 20, "{less} then {more}");
    assert_eq!(fs::read_to_string(home("kept")).unwrap(), "before");
    // A disk that can't be asked leaves the home as it is.
    assert!(crate::disk::grow(Path::new(HOME), Path::new("/none")).is_err());
}

/// Sends `bytes` to one of the agent's sockets for apps. The answer can be read from the result.
fn say(socket: &str, bytes: &[u8]) -> UnixStream {
    let mut s = UnixStream::connect(socket).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s.write_all(bytes).unwrap();
    s.shutdown(std::net::Shutdown::Write).unwrap();
    s
}

fn answer(mut s: UnixStream) -> String {
    let mut text = String::new();
    s.read_to_string(&mut text).unwrap();
    text
}

/// The Mac's end of a connection to the agent, on which it receives what apps ask for.
struct Mac {
    to: UnixStream,
    said: mpsc::Receiver<GuestMsg>,
}

impl Mac {
    fn new() -> Self {
        static ID: AtomicU64 = AtomicU64::new(1000);
        let (to, theirs) = UnixStream::pair().unwrap();
        let id = ID.fetch_add(1, Ordering::SeqCst);
        std::thread::spawn(move || agent::serve(File::from(OwnedFd::from(theirs)), id));
        let mut from = to.try_clone().unwrap();
        let (tell, said) = mpsc::channel();
        std::thread::spawn(move || {
            let mut decoder = Decoder::<GuestMsg>::new();
            let mut buf = vec![0; 1 << 16];
            while let Ok(n @ 1..) = from.read(&mut buf) {
                decoder.push(&buf[..n]);
                while let Ok(Some(m)) = decoder.next_msg() {
                    let _ = tell.send(m);
                }
            }
        });
        let mut mac = Mac { to, said };
        assert!(matches!(mac.next(), GuestMsg::Hello { .. }));
        mac.tell(HostMsg::Watch);
        mac.in_step();
        mac
    }

    fn tell(&mut self, msg: HostMsg) {
        self.to.write_all(&encode(&msg).unwrap()).unwrap();
    }

    fn next(&mut self) -> GuestMsg {
        self.said
            .recv_timeout(Duration::from_secs(10))
            .expect("the agent answers")
    }

    /// Waits until the agent has handled every message so far, and checks that it answered none of
    /// them.
    fn in_step(&mut self) {
        self.tell(HostMsg::Ping { seq: 7 });
        assert_eq!(self.next(), GuestMsg::Pong { seq: 7 });
    }

    /// Asks the agent to send `paths`, as Files does. Returns the number of the send and the names
    /// offered to the Mac, or the refusal.
    fn offered(&mut self, mode: SendMode, paths: &[PathBuf]) -> Result<(u32, Vec<String>), String> {
        let ask = files::ask_bytes(&Ask::Send(mode, paths.to_vec()));
        let said = answer(say(FILES_SOCKET, &ask));
        if let Some(no) = said.strip_prefix('0') {
            // The Mac was told nothing of it.
            self.in_step();
            return Err(no.to_string());
        }
        let mut names = Vec::new();
        loop {
            match self.next() {
                GuestMsg::SendOffer {
                    request,
                    entries,
                    last,
                    ..
                } => {
                    names.extend(entries.iter().map(|e| e.path.join("/")));
                    if last {
                        return Ok((request, names));
                    }
                }
                m => panic!("{m:?}"),
            }
        }
    }

    /// Pulls a send as the Mac does. Returns the bytes of each file with its place in the offer.
    /// `files` is how many files the offer holds.
    fn pulled(&mut self, request: u32, files: usize) -> Vec<(u32, Vec<u8>)> {
        self.tell(HostMsg::SendPull { request });
        let mut got: Vec<(u32, Vec<u8>)> = Vec::new();
        let mut ended = 0;
        while ended < files {
            match self.next() {
                GuestMsg::SendData {
                    index, data, last, ..
                } => {
                    match got.last_mut().filter(|(i, _)| *i == index) {
                        Some((_, d)) => d.extend(data),
                        None => got.push((index, data)),
                    }
                    ended += usize::from(last);
                }
                m => panic!("{m:?}"),
            }
        }
        got
    }

    /// Ends a move as the Mac does. Returns whether the agent says that everything was deleted.
    fn finished(&mut self, request: u32) -> bool {
        self.tell(HostMsg::SendFinish {
            request,
            delete: true,
        });
        match self.next() {
            GuestMsg::SendFinished { ok, .. } => ok,
            m => panic!("{m:?}"),
        }
    }

    /// Opens `path` in a throwaway as an app does. Returns the bytes the Mac was given, or `None`
    /// when the agent refused.
    fn opened(&mut self, path: &Path) -> Option<Vec<u8>> {
        let mut s = say(OPEN_SOCKET, path.to_str().unwrap().as_bytes());
        // A refusal is answered at once, while an offer waits for the Mac.
        s.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
        let mut no = [0u8; 1];
        let request = loop {
            if let Ok(m) = self.said.try_recv() {
                match m {
                    GuestMsg::OpenElsewhere {
                        request,
                        what: Elsewhere::File { .. },
                    } => break request,
                    m => panic!("{m:?}"),
                }
            }
            if s.read(&mut no).is_ok_and(|n| n == 1) {
                assert_eq!(&no, b"0");
                return None;
            }
        };
        self.tell(HostMsg::FileRequest { request });
        let mut got = Vec::new();
        loop {
            match self.next() {
                GuestMsg::FileData { data, last, .. } => {
                    got.extend(data);
                    if last {
                        break;
                    }
                }
                m => panic!("{m:?}"),
            }
        }
        self.tell(HostMsg::OpenAnswer {
            request,
            opened: true,
        });
        Some(got)
    }

    /// Gives the Space a file as the Mac does. Returns what the agent answers.
    fn put(&mut self, name: &str, data: &[u8]) -> String {
        self.tell(HostMsg::PutFile {
            name: name.into(),
            data: data.to_vec(),
            first: true,
            last: true,
        });
        match self.next() {
            GuestMsg::Notification { body, .. } => body,
            m => panic!("{m:?}"),
        }
    }

    fn receive_start(&mut self, transfer: u32) {
        self.tell(HostMsg::ReceiveStart {
            transfer,
            from: "Work".into(),
        });
        self.in_step();
    }

    fn receive_entry(&mut self, transfer: u32, path: &[&str], folder: bool) {
        self.tell(HostMsg::ReceiveEntry {
            transfer,
            path: path.iter().map(|p| p.to_string()).collect(),
            folder,
            modified: 1_700_000_000,
        });
        if !folder {
            self.tell(HostMsg::ReceiveData {
                transfer,
                data: b"from Work".to_vec(),
                last: true,
            });
        }
        self.in_step();
    }

    /// Ends a transfer into the Space. Returns the names its files got, or `None` when it failed.
    fn receive_commit(&mut self, transfer: u32) -> Option<Vec<String>> {
        self.tell(HostMsg::ReceiveCommit { transfer });
        match self.next() {
            GuestMsg::Received { ok, names, .. } => ok.then_some(names),
            m => panic!("{m:?}"),
        }
    }
}

/// The rights of a thread, as the kernel reports them: its ids, its groups and its capabilities.
#[derive(Debug, PartialEq, Eq, Clone)]
struct Rights {
    /// The real, effective and saved id, and the one that access to files is judged by.
    uids: Vec<u32>,
    gids: Vec<u32>,
    groups: Vec<u32>,
    effective: u64,
    permitted: u64,
}

impl Rights {
    /// Opens the file in which the kernel reports the calling thread's rights. It has to be opened
    /// before the work with the user's rights, which cannot see `/proc`, and can then be read
    /// during it.
    fn of_this_thread() -> File {
        File::open("/proc/thread-self/status").unwrap()
    }

    fn now(at: &File) -> Self {
        let mut buf = [0; 8192];
        let n = at.read_at(&mut buf, 0).unwrap();
        let status = std::str::from_utf8(&buf[..n]).unwrap();
        let field = |k: &str| status.lines().find_map(|l| l.strip_prefix(k)).unwrap();
        let ids = |k: &str| -> Vec<u32> {
            let numbers = field(k).split_whitespace();
            numbers.map(|n| n.parse().unwrap()).collect()
        };
        let caps = |k: &str| u64::from_str_radix(field(k).trim(), 16).unwrap();
        Rights {
            uids: ids("Uid:"),
            gids: ids("Gid:"),
            groups: ids("Groups:"),
            effective: caps("CapEff:"),
            permitted: caps("CapPrm:"),
        }
    }

    fn are_the_users(&self) {
        assert_eq!(self.uids, [0, 0, 0, UID], "only files are judged by it");
        assert_eq!(self.gids, [0, 0, 0, user::GID]);
        let groups = fs::read_to_string("/etc/group").unwrap();
        let mut own = user::group_ids(&groups);
        own.sort();
        assert_eq!(self.groups, own);
        assert_eq!(own.len(), 3, "its own, sound and video");
        assert_eq!(self.effective, 0);
    }
}

/// Returns whether this thread can read what only root may read.
fn reads_roots() -> bool {
    fs::read_to_string(format!("{ROOTS}/secret.txt")).is_ok_and(|s| s == SECRET)
}

#[test]
fn this_is_a_space_and_not_the_way_out_for_builders() {
    let _space = Space::new();
    // SAFETY: takes nothing and cannot fail.
    assert_eq!(unsafe { libc::geteuid() }, 0, "the agent is root");
    assert!(user::has_home());
    let disk = fs::metadata("/dev/vdb").unwrap();
    assert!(disk.file_type().is_block_device());
    let mounts = fs::read_to_string("/proc/mounts").unwrap();
    let line = mounts.lines().find(|l| l.starts_with("/dev/vdb ")).unwrap();
    assert!(
        line.starts_with(&format!("/dev/vdb {HOME} ext4 ")),
        "{line}"
    );
    assert!(line.contains("nosuid") && line.contains("nodev"), "{line}");
    // In a builder `as_user` changes nothing, so make sure that this VM does not count as one.
    assert!(reads_roots() && !as_user(reads_roots).unwrap());
}

/// A program with setuid, as an app's package may bring one, gives an app nothing.
///
/// The program is a copy of these tests, which then runs only this one, and looks whether it is root.
/// BusyBox won't do for it, because it gives such rights up by itself.
#[test]
fn a_setuid_program_runs_as_the_user() {
    const NAME: &str = "user_tests::a_setuid_program_runs_as_the_user";
    if std::env::var_os("SEALEDOFF_IS_ROOT").is_some() {
        // SAFETY: takes nothing and cannot fail.
        assert_eq!(unsafe { libc::geteuid() }, 0);
        return;
    }
    let _space = Space::new();
    let bin = Path::new("/srv/with-setuid");
    fs::copy(std::env::current_exe().unwrap(), bin).unwrap();
    fs::set_permissions(bin, fs::Permissions::from_mode(0o4755)).unwrap();
    let is_root = |may_gain| {
        let mut cmd = Command::new(bin);
        cmd.args(["--exact", NAME]).env("SEALEDOFF_IS_ROOT", "1");
        user::run_in_group(&mut cmd, Path::new(crate::memory::JOIN), may_gain);
        cmd.output().unwrap().status.success()
    };
    assert!(is_root(true), "it does get root where nothing forbids it");
    assert!(!is_root(false), "an app gets nothing from it");
    fs::remove_file(bin).unwrap();
}

/// What a service leaves running is found in its group, counts as no app, and can all be ended at once.
#[test]
fn a_services_processes_are_apart_from_the_apps() {
    let _space = Space::new();
    let group = Path::new(crate::memory::SERVICES).join("test");
    fs::create_dir_all(&group).unwrap();
    let mut sleeper = Command::new("/bin/sh");
    sleeper.args(["-c", "sleep 60 & sleep 60 & wait"]);
    user::run_in_group(&mut sleeper, &group.join("cgroup.procs"), false);
    let mut child = sleeper.spawn().unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    while crate::memory::services().len() < 3 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(crate::memory::services().len(), 3);
    user::end_apps();
    assert_eq!(
        crate::memory::services().len(),
        3,
        "apps end, services do not"
    );
    fs::write(group.join("cgroup.kill"), "1").unwrap();
    child.wait().unwrap();
}

#[test]
fn an_app_is_the_user_and_nothing_more() {
    let _space = Space::new();
    let status = app("cat /proc/self/status").unwrap();
    assert!(
        status.contains("Uid:\t1000\t1000\t1000\t1000\n"),
        "{status}"
    );
    assert!(
        status.contains("Gid:\t1000\t1000\t1000\t1000\n"),
        "{status}"
    );
    for set in ["CapPrm", "CapEff", "CapInh", "CapAmb"] {
        assert!(
            status.contains(&format!("{set}:\t0000000000000000\n")),
            "{status}"
        );
    }
    assert!(app(&format!("cat {ROOTS}/secret.txt")).is_err());
    assert!(app(&format!("cat {CLOSED}/file.txt")).is_err());
}

#[test]
fn the_rights_are_the_users_during_the_work_and_the_agents_after() {
    let _space = Space::new();
    std::thread::spawn(|| {
        // The thread gets groups of its own, so that the test sees whether they are given back.
        let mine: [libc::gid_t; 2] = [4, 10];
        // SAFETY: the kernel reads two ids from a list of two, and only this thread changes.
        let set = unsafe { libc::syscall(libc::SYS_setgroups, mine.len(), mine.as_ptr()) };
        assert_eq!(set, 0);
        let me = Rights::of_this_thread();
        let before = Rights::now(&me);
        assert_eq!(before.uids, [0; 4]);
        assert_eq!(before.groups, mine);
        assert_ne!(before.effective, 0);

        let during = as_user(|| Rights::now(&me)).unwrap();
        during.are_the_users();
        assert_eq!(during.permitted, before.permitted, "to take them back with");
        assert_eq!(Rights::now(&me), before);
        assert!(reads_roots());

        // When the work panics, the agent goes on with its own rights.
        let panicked = std::panic::catch_unwind(|| {
            as_user(|| {
                assert!(!reads_roots());
                panic!("on purpose: the work panics");
            })
        });
        assert!(panicked.is_err());
        assert_eq!(Rights::now(&me), before);
        assert!(reads_roots());
    })
    .join()
    .unwrap();
}

/// A call of `as_user` inside another is refused, and the outer work keeps the user's rights.
#[test]
fn work_within_work_never_gives_the_outer_one_roots_rights() {
    let _space = Space::new();
    let me = Rights::of_this_thread();
    let before = Rights::now(&me);
    let (inner, after) =
        as_user(|| (as_user(reads_roots), (Rights::now(&me), reads_roots()))).unwrap();
    assert!(inner.is_err(), "{inner:?}");
    after.0.are_the_users();
    assert!(!after.1);
    assert_eq!(Rights::now(&me), before);
}

#[test]
fn only_the_thread_that_works_changes_and_no_app_reaches_it() {
    let _space = Space::new();
    let me = Rights::of_this_thread();
    let before = Rights::now(&me);
    let (started, start) = mpsc::channel();
    let (end, ending) = mpsc::channel::<()>();
    let work = std::thread::spawn(move || {
        let me = Rights::of_this_thread();
        as_user(|| {
            // SAFETY: takes nothing and cannot fail.
            started.send(unsafe { libc::gettid() }).unwrap();
            ending.recv().unwrap();
            (Rights::now(&me), reads_roots())
        })
        .unwrap()
    });
    let thread = start.recv().unwrap();
    assert_eq!(Rights::now(&me), before);
    assert!(reads_roots(), "root's work goes on beside it");
    let fresh = std::thread::spawn(|| (Rights::now(&Rights::of_this_thread()).uids, reads_roots()));
    assert_eq!(fresh.join().unwrap(), (vec![0; 4], true));

    let agent = std::process::id();
    app("kill -0 $$").unwrap();
    for p in [agent.to_string(), thread.to_string()] {
        assert!(app(&format!("kill -0 {p}")).is_err());
    }
    for file in ["environ", "maps", "mem", "fd/0", "cwd"] {
        let p = format!("/proc/{agent}/task/{thread}/{file}");
        assert!(app(&format!("head -c 1 {p}")).is_err(), "{p}");
        let link = app(&format!("readlink {p}"));
        assert!(link.is_err(), "{link:?}");
    }
    end.send(()).unwrap();
    let (during, read) = work.join().unwrap();
    during.are_the_users();
    assert!(!read);
}

#[test]
fn what_only_root_may_read_is_neither_offered_nor_opened() {
    let _space = Space::new();
    let mut mac = Mac::new();
    app(&format!(
        "mkdir f; echo mine > f/mine.txt; ln -s /etc/shadow f/link; ln -s /etc etc;
         ln -s {ROOTS}/secret.txt secret-link.txt; ln -s f/link twice.txt"
    ))
    .unwrap();
    // A file of root's in the user's own folder too, as in a home from the time when apps ran as
    // root.
    fs::write(home("f/roots.txt"), SECRET).unwrap();
    fs::set_permissions(home("f/roots.txt"), fs::Permissions::from_mode(0o600)).unwrap();

    let named = [
        PathBuf::from("/etc/shadow"),
        format!("{ROOTS}/secret.txt").into(),
        format!("{CLOSED}/file.txt").into(),
        home("f/roots.txt"),
        home("f/link"),
        home("etc/shadow"),
        home("secret-link.txt"),
        home("twice.txt"),
        home("../../etc/shadow"),
        // By the path the home had before, which still leads to it.
        Path::new(sealedoff_protocol::guest::OLD_HOME).join("f/roots.txt"),
        "/proc/1/root/etc/shadow".into(),
    ];
    for p in &named {
        assert!(fs::read(p).is_ok(), "there, for root: {p:?}");
        let r = mac.offered(SendMode::Copy, std::slice::from_ref(p));
        assert!(r.is_err(), "{p:?}: {r:?}");
        assert_eq!(mac.opened(p), None, "{p:?}");
    }
    let (request, names) = mac.offered(SendMode::Copy, &[home("f")]).unwrap();
    assert_eq!(names, ["f", "f/mine.txt"]);
    assert_eq!(mac.pulled(request, 1), [(1, b"mine\n".to_vec())]);
    // Of a folder that belongs to root, only what everyone may read is offered.
    let (_, names) = mac.offered(SendMode::Copy, &[ROOTS.into()]).unwrap();
    assert_eq!(names, ["roots", "roots/kept.txt"]);
    let (_, names) = mac.offered(SendMode::Copy, &[CLOSED.into()]).unwrap();
    assert_eq!(names, ["closed"]);
}

#[test]
fn what_is_swapped_after_the_offer_sends_nothing() {
    let space = Space::new();
    let mut mac = Mac::new();
    let made = "mkdir d; echo mine > d/secret.txt; echo mine > file.txt";
    app(made).unwrap();
    let paths = [home("file.txt"), home("d")];
    let (request, names) = mac.offered(SendMode::Move, &paths).unwrap();
    assert_eq!(names, ["file.txt", "d", "d/secret.txt"]);
    app(&format!(
        "rm file.txt; ln -s {ROOTS}/secret.txt file.txt; mv d gone; ln -s {ROOTS} d"
    ))
    .unwrap();
    assert_eq!(mac.pulled(request, 2), [(0, vec![]), (2, vec![])]);
    // The move does not delete what is in their place now.
    assert!(!mac.finished(request));
    space.roots_is_untouched();

    // The file is refused for its permissions too, and not only because it is another one: even if
    // this very file had been offered, it would not be read.
    let path = PathBuf::from(format!("{ROOTS}/secret.txt"));
    let offer = files::walk(std::slice::from_ref(&path)).unwrap();
    let sent = || {
        let mut got = Vec::new();
        files::stream(1, &offer.items, &AtomicBool::new(false), &mut |m| {
            if let GuestMsg::SendData { data, .. } = m {
                got.extend(data);
            }
            true
        });
        got
    };
    assert_eq!(sent(), SECRET.as_bytes(), "root would");
    assert_eq!(as_user(sent).unwrap(), b"");
}

/// A process that is killed when its test ends, however that happens.
struct Ends(std::process::Child);

impl Drop for Ends {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// An app swaps a file for a link and back as fast as it can, while the agent opens it.
#[test]
fn a_link_swapped_in_at_any_moment_leads_nowhere() {
    let _space = Space::new();
    let mut mac = Mac::new();
    app("echo mine > real; ln real file.txt").unwrap();
    let mut sh = Command::new("/bin/sh");
    sh.current_dir(HOME).args([
        "-c",
        &format!("while :; do ln -s {ROOTS}/secret.txt l; mv -f l file.txt; ln real r; mv -f r file.txt; done"),
    ]);
    sh.stderr(std::process::Stdio::null());
    user::run_as_user(&mut sh);
    let swapping = Ends(sh.spawn().unwrap());
    let (mut mine, mut nothing) = (0, 0);
    for _ in 0..300 {
        let mut check = |got: Option<Vec<u8>>| match got.as_deref() {
            Some(b"mine\n") => mine += 1,
            None | Some(b"") => nothing += 1,
            Some(other) => panic!("{:?}", String::from_utf8_lossy(other)),
        };
        check(mac.opened(&home("file.txt")));
        let got = mac.offered(SendMode::Copy, &[home("file.txt")]);
        check(got.ok().map(|(request, _)| {
            let got = mac.pulled(request, 1).remove(0).1;
            mac.tell(HostMsg::SendCancel { request });
            got
        }));
    }
    drop(swapping);
    assert!(mine > 0 && nothing > 0, "both were met: {mine}, {nothing}");
}

#[test]
fn a_move_deletes_nothing_the_user_could_not() {
    let space = Space::new();
    let mut mac = Mac::new();
    // A file that everyone may read, but only root may delete.
    let kept = PathBuf::from(format!("{ROOTS}/kept.txt"));
    let (request, _) = mac
        .offered(SendMode::Move, std::slice::from_ref(&kept))
        .unwrap();
    assert_eq!(mac.pulled(request, 1), [(0, b"root's own".to_vec())]);
    assert!(!mac.finished(request), "and the Mac is told");
    space.roots_is_untouched();

    // The same through a link that the user made.
    app(&format!("ln -s {ROOTS} way")).unwrap();
    let (request, _) = mac
        .offered(SendMode::Move, &[home("way/kept.txt")])
        .unwrap();
    assert!(!mac.finished(request));
    space.roots_is_untouched();
}

#[test]
fn a_link_for_a_folder_of_the_homes_takes_no_file_elsewhere() {
    let space = Space::new();
    let mut mac = Mac::new();
    // The link replaces the folder for received files, or the one for the Space they come from.
    for links in [
        format!("ln -s {ROOTS} '{INCOMING}'"),
        format!("mkdir '{INCOMING}'; ln -s {ROOTS} '{INCOMING}/Work'"),
    ] {
        app(&format!("rm -rf '{INCOMING}'; {links}")).unwrap();
        mac.receive_start(1);
        mac.receive_entry(1, &["note.txt"], false);
        assert_eq!(mac.receive_commit(1), None, "{links}");
        space.roots_is_untouched();
    }

    // The link is swapped in while the files arrive: for the hidden folder, for a folder in it, and
    // for the folder they end up in.
    let staging = format!("{INCOMING}/Work/{}2", files::STAGING);
    for swap in [
        format!("mv '{staging}' a; ln -s {ROOTS} '{staging}'"),
        format!("mv '{staging}/d' b; ln -s {ROOTS} '{staging}/d'"),
        format!("mv '{INCOMING}/Work' c; ln -s {ROOTS} '{INCOMING}/Work'"),
    ] {
        app(&format!("rm -rf '{INCOMING}' a b c")).unwrap();
        mac.receive_start(2);
        mac.receive_entry(2, &["d"], true);
        app(&swap).unwrap();
        mac.receive_entry(2, &["d", "note.txt"], false);
        assert_eq!(mac.receive_commit(2), None, "{swap}");
        space.roots_is_untouched();
        // After an aborted transfer, clearing up does not delete root's files either.
        app(&format!("rm -rf '{INCOMING}' a b c")).unwrap();
        mac.receive_start(2);
        mac.receive_entry(2, &["d"], true);
        app(&swap).unwrap();
        mac.tell(HostMsg::ReceiveAbort { transfer: 2 });
        mac.in_step();
        space.roots_is_untouched();
    }

    app(&format!("ln -s {ROOTS} Downloads")).unwrap();
    for name in ["new.txt", "kept.txt"] {
        let said = mac.put(name, b"from the Mac");
        assert!(said.starts_with("could not save"), "{said}");
        space.roots_is_untouched();
    }
    // A link in the file's place is replaced, never written through.
    app(&format!(
        "rm Downloads; mkdir Downloads; ln -s {ROOTS}/kept.txt Downloads/new.txt"
    ))
    .unwrap();
    assert_eq!(mac.put("new.txt", b"from the Mac"), "saved new.txt");
    space.roots_is_untouched();
    let saved = fs::symlink_metadata(home("Downloads/new.txt")).unwrap();
    assert!(saved.is_file() && saved.uid() == UID);
}

#[test]
fn what_a_crash_left_is_cleared_without_following_a_link() {
    let space = Space::new();
    let staging = files::STAGING;
    app(&format!(
        "mkdir -p '{INCOMING}/Work/{staging}1'; ln -s {ROOTS} '{INCOMING}/Work/{staging}1/in';
         ln -s {ROOTS} '{INCOMING}/Work/{staging}2'; ln -s {ROOTS} '{INCOMING}/Money'"
    ))
    .unwrap();
    assert_eq!(files::clean_leftovers(Path::new(HOME)), 1);
    space.roots_is_untouched();
    app(&format!("rm -rf '{INCOMING}'; ln -s {ROOTS} '{INCOMING}'")).unwrap();
    assert_eq!(files::clean_leftovers(Path::new(HOME)), 0);
    user::take_home(Path::new(HOME));
    space.roots_is_untouched();
}

/// The kernel shows a process's own secrets in `/proc` to each of its threads, whatever rights the
/// thread has. The agent must not read them for an app.
#[test]
fn nothing_of_the_agents_is_read_through_proc() {
    let _space = Space::new();
    let mut mac = Mac::new();
    let agent = std::process::id();
    // Files that the agent has open: a secret, one in a closed folder, and a folder inside that.
    let held = [
        File::open(format!("{ROOTS}/secret.txt")).unwrap(),
        File::open(format!("{CLOSED}/file.txt")).unwrap(),
        File::open(format!("{CLOSED}/open")).unwrap(),
    ];
    let mut paths = Vec::new();
    for p in ["self".to_string(), "thread-self".into(), agent.to_string()] {
        for (n, f) in held.iter().enumerate() {
            let inner = if n == 2 { "/inner.txt" } else { "" };
            paths.push(format!("/proc/{p}/fd/{}{inner}", f.as_raw_fd()));
        }
        for f in [
            "environ", "mem", "maps", "smaps", "auxv", "stack", "pagemap",
        ] {
            paths.push(format!("/proc/{p}/{f}"));
        }
    }
    for f in ["environ", "mem", "maps", "root/etc/shadow", "fd/0"] {
        paths.push(format!("/proc/1/{f}"));
    }
    paths.push("/proc/kcore".into());
    let mut got = Vec::new();
    for p in &paths {
        // The agent refuses what the user could not read, whether it is named directly or through a
        // link.
        app(&format!("rm -f file.txt; ln -s {p} file.txt")).unwrap();
        for named in [PathBuf::from(p), home("file.txt")] {
            if let Some(b) = mac.opened(&named).filter(|b| !b.is_empty()) {
                got.push(format!("opened {}: {} bytes", named.display(), b.len()));
            }
            if let Ok((request, _)) = mac.offered(SendMode::Copy, std::slice::from_ref(&named)) {
                let bytes: usize = mac.pulled(request, 1).iter().map(|(_, b)| b.len()).sum();
                mac.tell(HostMsg::SendCancel { request });
                if bytes > 0 {
                    got.push(format!("sent {}: {bytes} bytes", named.display()));
                }
            }
        }
    }
    assert!(got.is_empty(), "{got:#?}");
    // The names in a folder that the agent has open are not given away either.
    let folder = PathBuf::from(format!("/proc/{agent}/fd/{}/.", held[2].as_raw_fd()));
    let offer = as_user(|| files::walk(&[folder])).unwrap();
    assert!(offer.is_err(), "{offer:?}");
}

#[test]
fn what_the_agent_makes_in_the_home_is_the_users() {
    let _space = Space::new();
    let mut mac = Mac::new();
    assert_eq!(mac.put("bill.pdf", b"%PDF"), "saved bill.pdf");
    mac.receive_start(3);
    mac.receive_entry(3, &["Trip"], true);
    mac.receive_entry(3, &["Trip", "a.txt"], false);
    mac.receive_entry(3, &["b.txt"], false);
    assert_eq!(
        mac.receive_commit(3).as_deref(),
        Some(&["Trip".to_string(), "b.txt".into()][..])
    );
    let mut seen = 0;
    let mut look = vec![PathBuf::from(DOWNLOADS), home(INCOMING)];
    while let Some(p) = look.pop() {
        let m = fs::symlink_metadata(&p).unwrap();
        assert_eq!((m.uid(), m.gid()), (UID, user::GID), "{p:?}");
        seen += 1;
        if m.is_dir() {
            look.extend(fs::read_dir(&p).unwrap().flatten().map(|e| e.path()));
        }
    }
    assert_eq!(seen, 7);
    // The user can also change and delete these files.
    app(&format!(
        "rm Downloads/bill.pdf; echo more >> '{INCOMING}/Work/Trip/a.txt'; rm -r '{INCOMING}'"
    ))
    .unwrap();
}

#[test]
fn the_ordinary_cases_work() {
    let _space = Space::new();
    let mut mac = Mac::new();
    app("mkdir -p Trip/day; echo one > Trip/day/one.txt; echo two > Trip/two.txt; chmod 600 Trip/two.txt; ln -s Trip/two.txt two").unwrap();
    // A copied folder arrives whole, and the original stays.
    let (request, names) = mac.offered(SendMode::Copy, &[home("Trip")]).unwrap();
    assert_eq!(
        names,
        ["Trip", "Trip/day", "Trip/day/one.txt", "Trip/two.txt"]
    );
    let whole = [(2, b"one\n".to_vec()), (3, b"two\n".to_vec())];
    assert_eq!(mac.pulled(request, 2), whole);
    assert!(home("Trip/day/one.txt").exists());
    // A file is opened in a throwaway by its name, and by a link the user made.
    assert_eq!(mac.opened(&home("Trip/two.txt")).unwrap(), b"two\n");
    assert_eq!(mac.opened(&home("two")).unwrap(), b"two\n");
    // A file that the user may read only as a member of the group `audio`.
    let groups = fs::read_to_string("/etc/group").unwrap();
    let audio = user::group_ids(&groups)[1];
    let shared = "/srv/roots/shared.txt";
    fs::write(shared, "for the group").unwrap();
    fs::set_permissions(shared, fs::Permissions::from_mode(0o640)).unwrap();
    assert_eq!(mac.opened(Path::new(shared)), None);
    std::os::unix::fs::chown(shared, Some(0), Some(audio)).unwrap();
    assert_eq!(app(&format!("cat {shared}")).unwrap(), "for the group");
    assert_eq!(mac.opened(Path::new(shared)).unwrap(), b"for the group");
    // A moved folder is deleted once the Mac has it.
    let (request, _) = mac.offered(SendMode::Move, &[home("Trip")]).unwrap();
    assert_eq!(mac.pulled(request, 2), whole);
    assert!(mac.finished(request));
    assert!(!home("Trip").exists());
    // A file that is given twice is replaced, although it is read-only.
    for text in [&b"first"[..], b"second"] {
        assert_eq!(mac.put("same.txt", text), "saved same.txt");
        assert_eq!(app("cat Downloads/same.txt").unwrap().as_bytes(), text);
    }
    // Links that the user made in the home still work: here Downloads is another folder in it.
    app("rm -rf Downloads; mkdir Elsewhere; ln -s Elsewhere Downloads").unwrap();
    assert_eq!(mac.put("there.txt", b"x"), "saved there.txt");
    assert!(home("Elsewhere/there.txt").is_file());
    symlink(ROOTS, home("roots")).unwrap();
    assert_eq!(mac.opened(&home("roots/kept.txt")).unwrap(), b"root's own");
}

/// A drive that the user hands over is mounted in the home while the agent runs. Work with the
/// user's rights sees it come and go, and does not keep it from being unmounted.
#[test]
fn a_drive_opened_later_is_there_for_the_users_work_too() {
    let _space = Space::new();
    let mut mac = Mac::new();
    // Such work has its own view of the mounts, which has been made by now.
    as_user(|| ()).unwrap();
    app("mkdir 'USB drive'").unwrap();
    let on = Command::new("mount")
        .args(["-t", "tmpfs", "-o", "uid=1000,gid=1000", "drive"])
        .arg(home("USB drive"))
        .status();
    assert!(on.unwrap().success());
    app("echo on it > 'USB drive/a.txt'").unwrap();
    assert_eq!(mac.opened(&home("USB drive/a.txt")).unwrap(), b"on it\n");
    let off = Command::new("umount").arg(home("USB drive")).status();
    assert!(off.unwrap().success());
    assert_eq!(mac.opened(&home("USB drive/a.txt")), None);
    assert!(
        fs::remove_dir(home("USB drive")).is_ok(),
        "nothing holds it"
    );
}

/// An app that takes every place at a socket and sends a little at a time makes the others wait for
/// one deadline and no longer. The agent goes on accepting connections.
#[test]
fn an_app_cannot_hold_the_sockets_for_good() {
    let _space = Space::new();
    let began = Instant::now();
    let slow: Vec<UnixStream> = (0..40)
        .map(|_| UnixStream::connect(FILES_SOCKET).unwrap())
        .collect();
    let mut refused = 0;
    for s in &slow {
        s.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
        // A connection that is closed at once did not get a place.
        refused += usize::from(matches!((&mut &*s).read(&mut [0]), Ok(0)));
    }
    // There may be a few more when a request of the test before has not quite ended.
    assert!((8..12).contains(&refused), "{refused} refused");
    // A byte is sent each second, which a timeout for a single read would never end.
    let mut open: Vec<UnixStream> = slow;
    while !open.is_empty() {
        assert!(
            began.elapsed() < Duration::from_secs(30),
            "{} held",
            open.len()
        );
        std::thread::sleep(Duration::from_secs(1));
        open.retain_mut(|s| s.write_all(b"x").is_ok());
    }
    // A place is free again a moment after its app was refused.
    while answer(say(FILES_SOCKET, b"nothing Files says")) != "0not a request Files makes" {
        assert!(began.elapsed() < Duration::from_secs(40), "no place again");
        std::thread::sleep(Duration::from_millis(50));
    }
}
