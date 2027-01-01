// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Offers, streams and receives the files that are sent between Spaces.
//!
//! The host decides everything. This side only offers what the user chose in Files, serves what the
//! host pulls, and writes what the host gives it, without ever overwriting a file.
//!
//! The agent is root, while the paths come from the Space's apps, which can rearrange the home at
//! any moment. So the agent calls all of this with the user's rights ([`crate::user::as_user`]). No
//! path is checked for where it leads, because nothing here can read, write or delete what the user
//! could not. [`clean_leftovers`] alone runs as root: once at the start, before any program of the
//! user's.
//!
//! How it works:
//! 1. Sending: [`walk`] makes the offer from what was selected, [`offer_messages`] puts it into
//!    messages, and [`stream`] sends the contents of the files. After a move, [`delete_offered`]
//!    deletes the originals.
//! 2. Receiving: [`Receiving`] writes the files under a hidden folder in `From other Spaces`, and
//!    renames them into place when all have come.
//! 3. [`room`] tells the host how much fits, and [`files_argv`] is the command that opens Files.
//! 4. [`ask_bytes`] and [`parse_ask`] are the request that Files makes to the agent.
//!
//! Where it fits:
//! - `sends.rs` uses the sending half and talks to Files; `agent.rs` calls the receiving half;
//!   `init.rs` calls [`clean_leftovers`].
//! - These are plain functions on paths, so they are tested on any Unix.

pub use sealedoff_protocol::INCOMING;
use sealedoff_protocol::{
    file_name_ok, guest, numbered, one_spelling, plain_name, send_path_ok, GuestMsg, SendEntry,
    SendMode, Siblings, MAX_BATCH, MAX_FILE_CHUNK, MAX_FILE_TIME, MAX_FRAME, MAX_SEND_DEPTH,
    MAX_SEND_ENTRIES,
};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How the name of the hidden folder begins that a transfer is written under until it is complete.
pub const STAGING: &str = ".sealedoff-incoming-";
/// The path of Files, which is in the base image of every Space.
pub const FILES: &str = "/usr/libexec/sealedoff/files";
/// The socket that takes Files' requests (`sealedoff-agent send` / `open-here`). It has mode 0600
/// and belongs to the user, and is in the same 0711 directory as the opener's socket.
pub const FILES_SOCKET: &str = "/run/sealedoff/files.sock";
/// The free space of the home that a receive leaves alone. The Mac uses the same number when it
/// checks the room before a send.
pub use sealedoff_protocol::SEND_RESERVE as RESERVE;
/// How long a send is kept when the host does not ask for any of it.
pub const IDLE: Duration = Duration::from_secs(600);
/// The longest request Files may hand the agent, in bytes. It holds paths separated by NUL.
pub const MAX_ASK: u64 = 4 << 20;

/// One file or folder of a send: where it is, what the host was told about it, and its device and
/// inode numbers. The numbers make sure that the file streamed, and the file deleted after a move,
/// is the one that was offered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub path: PathBuf,
    pub entry: SendEntry,
    /// Its device and inode numbers.
    pub id: (u64, u64),
}

/// What a send offers, and how many things under the selection were left out: links, devices,
/// pipes, sockets, hidden files, files that cannot be read, and what lies too deep.
#[derive(Debug)]
pub struct Offer {
    pub items: Vec<Item>,
    pub left_out: usize,
}

/// Makes the offer for what was selected in Files. Each selected path is a top-level entry under
/// its own name; folders come before their contents, and contents are in order of name. Every name
/// is brought to one spelling and loses its invisible characters ([`plain_name`]); names that are
/// the same after that are numbered.
///
/// Refused are: a relative path, a selected hidden file, two selected things with one name, more
/// than [`MAX_SEND_ENTRIES`], and a selection that leaves nothing to send.
pub fn walk(selected: &[PathBuf]) -> Result<Offer, String> {
    if selected.is_empty() {
        return Err("nothing selected".into());
    }
    let mut offer = Offer {
        items: Vec::new(),
        left_out: 0,
    };
    let mut paths = HashSet::new();
    let mut names = HashSet::new();
    let mut top = Siblings::default();
    for p in selected {
        if !p.is_absolute() {
            return Err(format!("not an absolute path: {}", p.display()));
        }
        if !paths.insert(p.clone()) {
            continue;
        }
        let raw = p
            .file_name()
            .ok_or_else(|| format!("not a plain name: {}", p.display()))?;
        let name = plain_name(&raw.to_string_lossy())
            .ok_or_else(|| format!("not a plain name: {}", p.display()))?;
        if !names.insert(raw) {
            return Err(format!("two selected have the same name: {name}"));
        }
        let name = top.give(name, p.is_dir());
        visit(p, vec![name], &mut offer)?;
    }
    if offer.items.is_empty() {
        return Err(guest::NOTHING_TO_SEND.into());
    }
    Ok(offer)
}

/// Adds `path` to the offer under the name `rel`, and everything below it when it is a folder.
///
/// What cannot be sent is counted in `left_out`. Fails only when the offer grows past
/// [`MAX_SEND_ENTRIES`].
fn visit(path: &Path, rel: Vec<String>, offer: &mut Offer) -> Result<(), String> {
    let Ok(m) = fs::symlink_metadata(path) else {
        offer.left_out += 1;
        return Ok(());
    };
    let kind = m.file_type();
    if !(kind.is_file() || kind.is_dir()) || rel.len() > MAX_SEND_DEPTH {
        offer.left_out += 1;
        return Ok(());
    }
    let folder = kind.is_dir();
    // A file that cannot be read cannot be sent. It is better to find that out now than halfway
    // through the send.
    if !folder && open_unfollowed(path).is_none() {
        offer.left_out += 1;
        return Ok(());
    }
    if offer.items.len() >= MAX_SEND_ENTRIES {
        return Err(guest::TOO_MANY.into());
    }
    offer.items.push(Item {
        path: path.to_path_buf(),
        entry: SendEntry {
            path: rel.clone(),
            folder,
            bytes: if folder { 0 } else { m.len() },
            modified: secs(m.modified().ok()),
        },
        id: (m.dev(), m.ino()),
    });
    if !folder {
        return Ok(());
    }
    let Ok(dir) = fs::read_dir(path) else {
        offer.left_out += 1;
        return Ok(());
    };
    let mut children: Vec<_> = dir.flatten().map(|e| e.file_name()).collect();
    children.sort();
    let mut names = Siblings::default();
    for child in children {
        // Bytes that are not text are offered as U+FFFD; the file itself is read under its own
        // name.
        match plain_name(&child.to_string_lossy()) {
            Some(n) => {
                let at = path.join(&child);
                let mut r = rel.clone();
                r.push(names.give(n, at.is_dir()));
                visit(&at, r, offer)?;
            }
            None => offer.left_out += 1,
        }
    }
    Ok(())
}

/// Returns a modification time in seconds since 1970, at most the largest the protocol allows. 0
/// when it is unknown.
fn secs(t: Option<SystemTime>) -> u64 {
    t.and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs().min(MAX_FILE_TIME))
}

/// Returns the most bytes an entry can take in a frame: in postcard's encoding each name has a
/// length prefix, and numbers vary in length.
fn entry_cost(e: &SendEntry) -> usize {
    16 + e.path.iter().map(|n| n.len() + 3).sum::<usize>()
}

/// Returns the offer as `SendOffer` messages, with `last` set on the final one. Each holds at most
/// [`MAX_BATCH`] entries, or fewer when long names would make it larger than one frame.
pub fn offer_messages(request: u32, mode: SendMode, items: &[Item]) -> Vec<GuestMsg> {
    let budget = MAX_FRAME - 1024;
    let mut out = Vec::new();
    let mut batch: Vec<SendEntry> = Vec::new();
    let mut size = 0;
    for item in items {
        let cost = entry_cost(&item.entry);
        if batch.len() == MAX_BATCH || (size + cost > budget && !batch.is_empty()) {
            out.push(std::mem::take(&mut batch));
            size = 0;
        }
        size += cost;
        batch.push(item.entry.clone());
    }
    out.push(batch);
    let n = out.len();
    out.into_iter()
        .enumerate()
        .map(|(i, entries)| GuestMsg::SendOffer {
            request,
            mode,
            entries,
            last: i + 1 == n,
        })
        .collect()
}

/// Opens a file for reading, but not through a link. `O_NONBLOCK` keeps the agent from hanging when
/// the name turns out to be a pipe.
fn open_unfollowed(path: &Path) -> Option<File> {
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()
}

/// Opens an offered file for streaming, if the path still holds a regular file and the same one
/// that was offered.
fn open_offered(item: &Item) -> Option<File> {
    let f = open_unfollowed(&item.path)?;
    let m = f.metadata().ok()?;
    (m.is_file() && (m.dev(), m.ino()) == item.id).then_some(f)
}

/// Streams every file of the offer, in order, as `SendData` messages, in which `index` is the
/// file's place in the offer.
///
/// No file sends more than the size it was offered with. A file that shrank, vanished or was
/// replaced ends early, and the host refuses a file that is too short. An empty file is one empty
/// last chunk. Returns false when `cancel` was set or `send` failed.
pub fn stream(
    request: u32,
    items: &[Item],
    cancel: &AtomicBool,
    send: &mut dyn FnMut(GuestMsg) -> bool,
) -> bool {
    for (index, item) in items.iter().enumerate() {
        if item.entry.folder {
            continue;
        }
        let file = open_offered(item);
        let bytes = item.entry.bytes;
        let mut at = 0u64;
        loop {
            if cancel.load(Ordering::SeqCst) {
                return false;
            }
            let want = (bytes - at).min(MAX_FILE_CHUNK as u64) as usize;
            let mut buf = vec![0u8; want];
            let mut got = 0;
            if let Some(f) = &file {
                while got < want {
                    match f.read_at(&mut buf[got..], at + got as u64) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => got += n,
                    }
                }
            }
            buf.truncate(got);
            at += got as u64;
            let last = got < want || at >= bytes;
            let msg = GuestMsg::SendData {
                request,
                index: index as u32,
                data: buf,
                last,
            };
            if !send(msg) {
                return false;
            }
            if last {
                break;
            }
        }
    }
    true
}

/// Deletes the originals after a move: each offered file, if its path still holds the file that was
/// offered, and then the offered folders, the deepest first, if they are empty by then. Returns
/// true when no offered file is left; one that was already gone counts as deleted.
pub fn delete_offered(items: &[Item]) -> bool {
    let mut ok = true;
    for item in items.iter().filter(|i| !i.entry.folder) {
        match fs::symlink_metadata(&item.path) {
            Ok(m) if m.is_file() && (m.dev(), m.ino()) == item.id => {
                if fs::remove_file(&item.path).is_err() {
                    ok = false;
                }
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            _ => ok = false,
        }
    }
    let mut folders: Vec<&Item> = items.iter().filter(|i| i.entry.folder).collect();
    folders.sort_by_key(|i| std::cmp::Reverse(i.entry.path.len()));
    for f in folders {
        if fs::symlink_metadata(&f.path).is_ok_and(|m| m.is_dir() && (m.dev(), m.ino()) == f.id) {
            // This fails when the folder still holds something that was not offered. The folder is
            // then kept.
            let _ = fs::remove_dir(&f.path);
        }
    }
    ok
}

/// Returns the first of `name`, "name 2", "name 3"… that is free in `dir`. A name counts as taken
/// when it is there in another spelling of the same characters.
pub fn free_name(dir: &Path, name: &str, folder: bool) -> Result<String, String> {
    let there: HashSet<String> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !n.is_ascii())
        .map(|n| one_spelling(&n))
        .collect();
    for n in 1..=10_000u32 {
        let candidate = if n == 1 {
            name.to_string()
        } else {
            numbered(name, n, folder)
        };
        if there.contains(&one_spelling(&candidate)) {
            continue;
        }
        match fs::symlink_metadata(dir.join(&candidate)) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(candidate),
            Err(e) => return Err(e.to_string()),
            Ok(_) => {}
        }
    }
    Err(format!("no free name for {name}"))
}

/// Moves `from` into `dir` under the first free name, and returns that name and the new path. When
/// an app takes the name between the look and the move, the next name is tried; nothing is
/// replaced.
pub(crate) fn place(
    from: &Path,
    dir: &Path,
    name: &str,
    folder: bool,
) -> Result<(String, PathBuf), String> {
    for _ in 0..100 {
        let name = free_name(dir, name, folder)?;
        let to = dir.join(&name);
        match crate::sys::rename_new(from, &to) {
            Ok(()) => return Ok((name, to)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Err(format!("no free name for {name}"))
}

/// Returns the bytes the user can still write in the filesystem that holds `path`.
pub fn free_bytes(path: &Path) -> Option<u64> {
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: `statvfs` holds plain numbers, for which all zeros is a valid value.
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: the path ends in a NUL, and `st` is a whole `statvfs` that the call may write to.
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    #[allow(
        clippy::unnecessary_cast,
        reason = "narrower on the Mac, where the tests run"
    )]
    Some((st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
}

/// Returns the answer to `Room`: the free bytes a send may use, without the reserve. The host's
/// check and the writes here use the same number.
pub fn room(home: &Path) -> u64 {
    room_of(free_bytes(home))
}

/// Returns the room that a disk with `free` bytes free has for a send.
fn room_of(free: Option<u64>) -> u64 {
    free.unwrap_or(0).saturating_sub(RESERVE)
}

/// Deletes what a crash left behind: every `.sealedoff-incoming-*` folder under `From other
/// Spaces`, and those of projects. Returns how many there were.
///
/// The folders above them are given to the user, because a home may hold some that root made, and a
/// transfer is written with the user's rights.
pub fn clean_leftovers(home: &Path) -> usize {
    let mut n = clean_staging(&home.join(sealedoff_protocol::PROJECTS));
    let incoming = home.join(INCOMING);
    if !fs::symlink_metadata(&incoming).is_ok_and(|m| m.is_dir()) {
        return n;
    }
    crate::user::give(&incoming);
    for from in fs::read_dir(&incoming).into_iter().flatten().flatten() {
        if !from.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        crate::user::give(&from.path());
        n += clean_staging(&from.path());
    }
    n
}

/// Deletes the hidden folders of transfers in `dir`, unless `dir` is a link. Returns how many there
/// were.
fn clean_staging(dir: &Path) -> usize {
    if !fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
        return 0;
    }
    let mut n = 0;
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let staging = e.file_name().as_bytes().starts_with(STAGING.as_bytes());
        if staging && e.file_type().is_ok_and(|t| t.is_dir()) {
            let _ = fs::remove_dir_all(e.path());
            n += 1;
        }
    }
    n
}

/// A function that says how much is free in a filesystem. It is asked before every write, and a
/// test can put its own in place.
pub type FreeBytes = fn(&Path) -> Option<u64>;

/// The transfers that are coming into this Space over one host connection, by their number.
pub struct Receiving {
    /// The Space's home.
    home: PathBuf,
    /// Says how much space is left.
    free: FreeBytes,
    open: HashMap<u32, Transfer>,
}

/// One transfer that has begun: where its files go, and what has arrived so far. The first failure
/// is kept in `failed`, and nothing more is written after it.
struct Transfer {
    /// The folder the files end up in: `From other Spaces/<from>`.
    dest: PathBuf,
    /// The hidden folder in it that the files are written under first.
    staging: PathBuf,
    /// The top-level names in the order they arrived, and whether each is a folder.
    top: Vec<(String, bool)>,
    /// The folders and their modification times, which are set once everything is in place.
    folders: Vec<(Vec<String>, u64)>,
    /// The file being written, and its modification time.
    current: Option<(File, u64)>,
    /// The first failure.
    failed: Option<String>,
}

impl Transfer {
    /// Records why the transfer failed, unless it had failed before.
    fn fail(&mut self, why: impl Into<String>) {
        self.current = None;
        if self.failed.is_none() {
            self.failed = Some(why.into());
        }
    }
}

/// Sets the modification time of a folder that has been moved into place. An app may have put
/// something else there by now, so only a real folder is opened, and a pipe of that name cannot
/// make the agent hang.
fn set_folder_time(path: &Path, modified: u64) {
    let folder = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path);
    if let Ok(f) = folder {
        set_file_time(&f, modified);
    }
}

/// Sets a file's modification time. A date that the clock cannot represent is left out.
fn set_file_time(f: &File, modified: u64) {
    if let Some(t) = UNIX_EPOCH.checked_add(Duration::from_secs(modified)) {
        let _ = f.set_modified(t);
    }
}

impl Receiving {
    /// Makes the receiver for one connection, with the home at `home`.
    pub fn new(home: impl Into<PathBuf>) -> Self {
        Self::with_free(home, free_bytes)
    }

    /// Like [`Receiving::new`], but asks `free` how much space is left.
    pub fn with_free(home: impl Into<PathBuf>, free: FreeBytes) -> Self {
        Receiving {
            home: home.into(),
            free,
            open: HashMap::new(),
        }
    }

    /// Carries out `ReceiveStart`: makes `From other Spaces/<from>/` and the transfer's hidden
    /// folder in it. A failure is remembered and reported at commit.
    pub fn start(&mut self, transfer: u32, from: &str) {
        self.abort(transfer);
        let dest = self.home.join(INCOMING).join(from);
        let staging = dest.join(format!("{STAGING}{transfer}"));
        let mut t = Transfer {
            dest,
            staging,
            top: Vec::new(),
            folders: Vec::new(),
            current: None,
            failed: None,
        };
        if !file_name_ok(from) {
            t.fail("not a plain folder name");
        } else {
            let made = fs::create_dir_all(&t.dest).and_then(|()| {
                if fs::symlink_metadata(&t.staging).is_ok() {
                    fs::remove_dir_all(&t.staging)?;
                }
                fs::DirBuilder::new().mode(0o700).create(&t.staging)
            });
            if let Err(e) = made {
                t.fail(e.to_string());
            }
        }
        self.open.insert(transfer, t);
    }

    /// Carries out `ReceiveEntry`: makes a folder, or creates a file for the data that follows,
    /// never over an existing one. The folder it lies in must have been sent before it, and is not
    /// made here.
    pub fn entry(&mut self, transfer: u32, path: &[String], folder: bool, modified: u64) {
        let Some(t) = self.open.get_mut(&transfer) else {
            return;
        };
        if t.failed.is_some() {
            return;
        }
        if t.current.is_some() {
            return t.fail("a file did not end");
        }
        if !send_path_ok(path) {
            return t.fail("not a plain path");
        }
        if !t.top.iter().any(|(n, _)| *n == path[0]) {
            t.top.push((path[0].clone(), folder));
        }
        let target = path.iter().fold(t.staging.clone(), |p, n| p.join(n));
        // The hidden folder was empty at the start, so any folder found in it was sent.
        if !target.parent().is_some_and(Path::is_dir) {
            return t.fail("its folder was not sent");
        }
        if folder {
            match fs::create_dir(&target) {
                Ok(()) => {}
                Err(e)
                    if e.kind() == ErrorKind::AlreadyExists
                        && fs::symlink_metadata(&target).is_ok_and(|m| m.is_dir()) => {}
                Err(e) => return t.fail(e.to_string()),
            }
            t.folders.push((path.to_vec(), modified));
            return;
        }
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o644)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&target)
        {
            Ok(f) => t.current = Some((f, modified)),
            Err(e) => t.fail(e.to_string()),
        }
    }

    /// Carries out `ReceiveData`: appends to the current file, unless that would use up the reserve
    /// of free space. After the `last` data the file is closed and gets its modification time.
    pub fn data(&mut self, transfer: u32, data: &[u8], last: bool) {
        let free = self.free;
        let Some(t) = self.open.get_mut(&transfer) else {
            return;
        };
        if t.failed.is_some() {
            return;
        }
        let Some((file, modified)) = t.current.as_mut() else {
            return t.fail("data without a file");
        };
        if !data.is_empty() {
            let room = free(&t.staging).unwrap_or(0);
            if room < data.len() as u64 + RESERVE {
                return t.fail("no room");
            }
            if let Err(e) = file.write_all(data) {
                return t.fail(e.to_string());
            }
        }
        if last {
            set_file_time(file, *modified);
            t.current = None;
        }
    }

    /// Carries out `ReceiveCommit`: syncs the files to the disk, renames each top-level entry into
    /// `From other Spaces/<from>/` under a free name, and sets the folders' times.
    ///
    /// Returns the names they got there. When a step fails, what was moved is deleted again and the
    /// reason is returned.
    pub fn commit(&mut self, transfer: u32) -> Result<Vec<String>, String> {
        let mut t = self
            .open
            .remove(&transfer)
            .ok_or_else(|| "not started".to_string())?;
        if t.current.is_some() {
            t.fail("a file did not end");
        }
        if let Some(e) = t.failed.take() {
            let _ = fs::remove_dir_all(&t.staging);
            return Err(e);
        }
        crate::sys::sync();
        let mut placed: Vec<(String, PathBuf)> = Vec::new();
        let mut failed = None;
        for (name, folder) in &t.top {
            match place(&t.staging.join(name), &t.dest, name, *folder) {
                Ok(p) => placed.push(p),
                Err(e) => {
                    failed = Some(e);
                    break;
                }
            }
        }
        // If this fails, the folder stays hidden and is deleted at the next start.
        let _ = fs::remove_dir_all(&t.staging);
        if let Some(e) = failed {
            // The host is told that nothing arrived, so what was already moved is deleted again as
            // far as possible.
            for (_, p) in &placed {
                let _ = fs::remove_dir_all(p).or_else(|_| fs::remove_file(p));
            }
            return Err(e);
        }
        // The folders' times come last, because writing into a folder or moving it changes its
        // time. The deepest folder is first, and each is found under the name its top-level entry
        // was given.
        let landed: HashMap<&str, &str> = t
            .top
            .iter()
            .zip(&placed)
            .map(|((n, _), (l, _))| (n.as_str(), l.as_str()))
            .collect();
        t.folders.sort_by_key(|(p, _)| std::cmp::Reverse(p.len()));
        for (path, modified) in &t.folders {
            let first = landed.get(path[0].as_str()).copied().unwrap_or(&path[0]);
            let p = path[1..].iter().fold(t.dest.join(first), |p, n| p.join(n));
            set_folder_time(&p, *modified);
        }
        crate::sys::sync();
        Ok(placed.into_iter().map(|(n, _)| n).collect())
    }

    /// Carries out `ReceiveAbort`: deletes everything written for this transfer.
    pub fn abort(&mut self, transfer: u32) {
        if let Some(t) = self.open.remove(&transfer) {
            drop(t.current);
            // If this fails, the folder stays hidden and is deleted at the next start.
            let _ = fs::remove_dir_all(&t.staging);
        }
    }

    /// Aborts every open transfer, because the host has gone away.
    pub fn abort_all(&mut self) {
        let open: Vec<u32> = self.open.keys().copied().collect();
        for t in open {
            self.abort(t);
        }
    }
}

/// Returns the command line that shows `path`, which is relative to the home, in Files. A folder is
/// opened itself; for a file, its folder is opened with the file selected. Used for `OpenFiles`.
pub fn files_argv(home: &Path, path: &[String]) -> Result<Vec<String>, String> {
    if !path.is_empty() && !send_path_ok(path) {
        return Err("not a plain path".into());
    }
    let full = path.iter().fold(home.to_path_buf(), |p, n| p.join(n));
    let m = fs::metadata(&full).map_err(|_| "no such file or folder".to_string())?;
    let s = |p: &Path| p.to_string_lossy().into_owned();
    if m.is_dir() {
        return Ok(vec![FILES.into(), "--at".into(), s(&full)]);
    }
    let (name, dir) = path.split_last().ok_or("not a folder")?;
    let dir = dir.iter().fold(home.to_path_buf(), |p, n| p.join(n));
    Ok(vec![
        FILES.into(),
        "--at".into(),
        s(&dir),
        "--select".into(),
        name.clone(),
    ])
}

/// A request that Files makes to the agent over [`FILES_SOCKET`].
#[derive(Debug, PartialEq, Eq)]
pub enum Ask {
    Send(SendMode, Vec<PathBuf>),
    OpenHere(PathBuf),
}

/// Returns an [`Ask`] as bytes: words separated by NUL. They are `send`, then `copy` or `move`,
/// then the paths; or `open-here`, then the path. Paths are absolute and never hold a NUL.
pub fn ask_bytes(ask: &Ask) -> Vec<u8> {
    let mut words: Vec<&[u8]> = Vec::new();
    match ask {
        Ask::Send(mode, paths) => {
            words.push(b"send");
            words.push(match mode {
                SendMode::Copy => b"copy",
                SendMode::Move => b"move",
            });
            words.extend(paths.iter().map(|p| p.as_os_str().as_bytes()));
        }
        Ask::OpenHere(p) => {
            words.push(b"open-here");
            words.push(p.as_os_str().as_bytes());
        }
    }
    words.join(&0u8)
}

/// Reads the bytes Files sent. Returns `None` unless they are an [`Ask`] with absolute paths.
pub fn parse_ask(bytes: &[u8]) -> Option<Ask> {
    let mut words = bytes.split(|b| *b == 0);
    let path = |w: &[u8]| -> Option<PathBuf> {
        let p = PathBuf::from(std::ffi::OsStr::from_bytes(w));
        (w.first() == Some(&b'/')).then_some(p)
    };
    match words.next()? {
        b"send" => {
            let mode = match words.next()? {
                b"copy" => SendMode::Copy,
                b"move" => SendMode::Move,
                _ => return None,
            };
            let paths = words.map(path).collect::<Option<Vec<_>>>()?;
            (!paths.is_empty()).then_some(Ask::Send(mode, paths))
        }
        b"open-here" => {
            let p = path(words.next()?)?;
            words.next().is_none().then_some(Ask::OpenHere(p))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sealedoff_protocol::{encode, Validate, MAX_FILE_NAME};

    /// A fresh directory under the system's temp dir, removed when dropped.
    struct Temp(PathBuf);
    impl Temp {
        fn new(tag: &str) -> Self {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = N.fetch_add(1, Ordering::SeqCst);
            let p = std::env::temp_dir().join(format!("so-files-{tag}-{}-{n}", std::process::id()));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Temp(p.canonicalize().unwrap())
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn names(o: &Offer) -> Vec<String> {
        o.items
            .iter()
            .map(|i| i.entry.path.join("/") + if i.entry.folder { "/" } else { "" })
            .collect()
    }

    fn mkfifo(p: &Path) {
        let c = std::ffi::CString::new(p.as_os_str().as_bytes()).unwrap();
        // SAFETY: the path ends in a NUL.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o644) }, 0);
    }

    #[test]
    fn the_walk_offers_plain_files_and_folders_folders_first() {
        let t = Temp::new("walk");
        let r = &t.0;
        fs::create_dir_all(r.join("Photos/2026/b")).unwrap();
        fs::write(r.join("Photos/z.jpg"), b"zz").unwrap();
        fs::write(r.join("Photos/2026/a.jpg"), b"aaa").unwrap();
        fs::write(r.join("Photos/.thumbs"), b"x").unwrap();
        std::os::unix::fs::symlink("/etc/passwd", r.join("Photos/link")).unwrap();
        mkfifo(&r.join("Photos/pipe"));
        fs::write(r.join("invoice.pdf"), b"%PDF").unwrap();
        let o = walk(&[r.join("invoice.pdf"), r.join("Photos")]).unwrap();
        assert_eq!(
            names(&o),
            [
                "invoice.pdf",
                "Photos/",
                "Photos/2026/",
                "Photos/2026/a.jpg",
                "Photos/2026/b/",
                "Photos/z.jpg"
            ]
        );
        assert_eq!(o.left_out, 3, "the hidden file, the link and the pipe");
        assert_eq!(o.items[0].entry.bytes, 4);
        assert_eq!(o.items[1].entry.bytes, 0);
        assert!(o.items[0].entry.modified > 1_700_000_000);
        assert!(o.items.iter().all(|i| i.entry.ok()));
        // The Mac refuses an offer in which a folder comes after its contents or is missing.
        let entries: Vec<_> = o.items.iter().map(|i| i.entry.clone()).collect();
        assert!(sealedoff_protocol::folders_first(&entries));

        // A selected link is left out like any other. Nothing is left then, so the send is refused.
        assert!(walk(&[r.join("Photos/link")]).is_err());
        let o = walk(&[r.join("Photos/link"), r.join("invoice.pdf")]).unwrap();
        assert_eq!((names(&o).len(), o.left_out), (1, 1));
        // The same path selected twice is one entry.
        let o = walk(&[r.join("invoice.pdf"), r.join("invoice.pdf")]).unwrap();
        assert_eq!(names(&o), ["invoice.pdf"]);
    }

    #[test]
    fn the_walk_refuses_bad_selections_and_says_which() {
        let t = Temp::new("refuse");
        let r = &t.0;
        fs::create_dir_all(r.join("a")).unwrap();
        fs::write(r.join("a/x.txt"), b"1").unwrap();
        fs::write(r.join("x.txt"), b"2").unwrap();
        fs::write(r.join(".hidden"), b"3").unwrap();
        assert!(walk(&[]).is_err());
        assert!(walk(&[PathBuf::from("x.txt")])
            .unwrap_err()
            .contains("absolute"));
        let e = walk(&[r.join(".hidden")]).unwrap_err();
        assert!(e.contains(".hidden"), "{e}");
        assert!(walk(&[PathBuf::from("/")]).is_err());
        let e = walk(&[r.join("x.txt"), r.join("a/x.txt")]).unwrap_err();
        assert!(e.contains("same name") && e.contains("x.txt"), "{e}");
    }

    /// The agent walks with the user's rights. A file that the user cannot read is left out of the
    /// offer, so that the send does not end short.
    #[test]
    fn what_cannot_be_read_is_left_out() {
        use std::os::unix::fs::PermissionsExt;
        let t = Temp::new("unreadable");
        let r = &t.0;
        fs::create_dir(r.join("f")).unwrap();
        fs::write(r.join("f/mine"), b"1").unwrap();
        fs::write(r.join("f/theirs"), b"2").unwrap();
        fs::set_permissions(r.join("f/theirs"), fs::Permissions::from_mode(0o000)).unwrap();
        // These tests run as root in a VM, and root could read the file.
        #[cfg(target_os = "linux")]
        let walk = |p: &[PathBuf]| crate::user::as_user(|| super::walk(p)).unwrap();
        let o = walk(&[r.join("f")]).unwrap();
        assert_eq!(
            (names(&o), o.left_out),
            (vec!["f/".into(), "f/mine".into()], 1)
        );
        assert!(walk(&[r.join("f/theirs")]).is_err());
    }

    #[test]
    fn the_walk_holds_the_depth_and_count_limits() {
        let t = Temp::new("limits");
        let r = &t.0;
        // 33 names deep: the 33rd is left out.
        let mut p = r.join("d");
        for i in 0..MAX_SEND_DEPTH {
            p = p.join(format!("{i}"));
        }
        fs::create_dir_all(&p).unwrap();
        let o = walk(&[r.join("d")]).unwrap();
        assert_eq!(o.items.len(), MAX_SEND_DEPTH);
        assert_eq!(o.items.last().unwrap().entry.path.len(), MAX_SEND_DEPTH);
        assert_eq!(o.left_out, 1);

        // Exactly the limit is fine, one more is refused.
        let many = r.join("many");
        fs::create_dir(&many).unwrap();
        for i in 0..MAX_SEND_ENTRIES - 1 {
            File::create(many.join(format!("{i}"))).unwrap();
        }
        assert_eq!(
            walk(std::slice::from_ref(&many)).unwrap().items.len(),
            MAX_SEND_ENTRIES
        );
        File::create(many.join("one more")).unwrap();
        assert_eq!(walk(&[many]).unwrap_err(), guest::TOO_MANY);
    }

    /// Whatever date is sent, the file and the folder arrive.
    #[test]
    fn a_date_no_clock_can_hold_never_ends_the_agent() {
        let t = Temp::new("dates");
        let mut r = Receiving::with_free(&t.0, |_| Some(u64::MAX));
        r.start(1, "From Work");
        r.entry(1, &["d".into()], true, u64::MAX);
        r.entry(1, &["d".into(), "a.txt".into()], false, u64::MAX);
        r.data(1, b"x", true);
        r.commit(1).unwrap();
        let got = t.0.join(INCOMING).join("From Work/d/a.txt");
        assert_eq!(fs::read(got).unwrap(), b"x");
    }

    #[test]
    fn offers_go_in_batches_that_fit_a_frame() {
        let entry = |depth: usize, len: usize| Item {
            path: PathBuf::from("/x"),
            entry: SendEntry {
                path: vec!["é".repeat(len / 2); depth],
                folder: false,
                // The largest size a send may carry.
                bytes: sealedoff_protocol::MAX_SEND_FILE,
                modified: MAX_FILE_TIME,
            },
            id: (0, 0),
        };
        // 250 small entries: 100, 100, 50, the last marked.
        let small: Vec<Item> = (0..250).map(|_| entry(1, 8)).collect();
        let msgs = offer_messages(7, SendMode::Move, &small);
        let sizes: Vec<(usize, bool)> = msgs
            .iter()
            .map(|m| match m {
                GuestMsg::SendOffer { entries, last, .. } => (entries.len(), *last),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(sizes, [(100, false), (100, false), (50, true)]);
        // The largest entries possible: still one frame each message.
        let huge: Vec<Item> = (0..40)
            .map(|_| entry(MAX_SEND_DEPTH, MAX_FILE_NAME))
            .collect();
        assert!(huge[0].entry.ok());
        let msgs = offer_messages(7, SendMode::Copy, &huge);
        assert!(msgs.len() > 1);
        for m in &msgs {
            assert!(m.validate().is_ok());
            encode(m).expect("fits a frame");
        }
        let total: usize = msgs
            .iter()
            .map(|m| match m {
                GuestMsg::SendOffer { entries, .. } => entries.len(),
                _ => 0,
            })
            .sum();
        assert_eq!(total, 40);
    }

    fn collect(request: u32, items: &[Item]) -> Vec<(u32, Vec<u8>, bool)> {
        let mut got = Vec::new();
        let cancel = AtomicBool::new(false);
        assert!(stream(request, items, &cancel, &mut |m| {
            match m {
                GuestMsg::SendData {
                    request: r,
                    index,
                    data,
                    last,
                } => {
                    assert_eq!(r, request);
                    assert!(data.len() <= MAX_FILE_CHUNK);
                    got.push((index, data, last));
                }
                _ => panic!("{m:?}"),
            }
            true
        }));
        got
    }

    #[test]
    fn streaming_sends_each_file_in_order_never_more_than_offered() {
        let t = Temp::new("stream");
        let r = &t.0;
        fs::create_dir(r.join("f")).unwrap();
        let big: Vec<u8> = (0..150_000u32).map(|i| i as u8).collect();
        fs::write(r.join("f/big.bin"), &big).unwrap();
        fs::write(r.join("f/empty"), b"").unwrap();
        fs::write(r.join("f/grows.txt"), b"abc").unwrap();
        fs::write(r.join("f/shrinks.txt"), b"abcdef").unwrap();
        let o = walk(&[r.join("f")]).unwrap();
        assert_eq!(
            names(&o),
            ["f/", "f/big.bin", "f/empty", "f/grows.txt", "f/shrinks.txt"]
        );
        // After the offer one file grows, and only the offered size is sent; another shrinks, and
        // it ends early.
        fs::write(r.join("f/grows.txt"), b"abcdefgh").unwrap();
        fs::write(r.join("f/shrinks.txt"), b"ab").unwrap();
        let got = collect(9, &o.items);
        let of = |i: u32| -> (Vec<u8>, usize) {
            let parts: Vec<_> = got.iter().filter(|(x, _, _)| *x == i).collect();
            assert!(parts.last().unwrap().2, "file {i} ends with last");
            assert!(parts[..parts.len() - 1].iter().all(|p| !p.2));
            (
                parts.iter().flat_map(|p| p.1.clone()).collect(),
                parts.len(),
            )
        };
        assert_eq!(of(1), (big, 3));
        assert_eq!(of(2), (Vec::new(), 1), "an empty file is one empty chunk");
        assert_eq!(of(3).0, b"abc");
        assert_eq!(of(4).0, b"ab");
        assert!(got.iter().all(|(i, _, _)| *i != 0), "folders have no data");
        // The files come in the order of the offer.
        let order: Vec<u32> = got.iter().map(|g| g.0).collect();
        assert!(order.windows(2).all(|w| w[0] <= w[1]));

        // A file replaced by a link (or by another file) after the offer sends nothing.
        fs::remove_file(r.join("f/grows.txt")).unwrap();
        std::os::unix::fs::symlink(r.join("f/big.bin"), r.join("f/grows.txt")).unwrap();
        let got = collect(9, &o.items);
        let g: Vec<_> = got.iter().filter(|x| x.0 == 3).collect();
        assert_eq!(g.len(), 1);
        assert!(g[0].1.is_empty() && g[0].2);

        // A cancelled stream stops.
        let cancel = AtomicBool::new(true);
        assert!(!stream(1, &o.items, &cancel, &mut |_| true));
    }

    #[test]
    fn a_move_deletes_only_what_was_offered_deepest_first() {
        let t = Temp::new("move");
        let r = &t.0;
        fs::create_dir_all(r.join("a/b/c")).unwrap();
        fs::write(r.join("a/b/c/one.txt"), b"1").unwrap();
        fs::write(r.join("a/two.txt"), b"2").unwrap();
        fs::write(r.join("a/.keep"), b"hidden: not offered").unwrap();
        fs::create_dir_all(r.join("d/e")).unwrap();
        fs::write(r.join("d/e/x"), b"x").unwrap();
        fs::write(r.join("loose.txt"), b"l").unwrap();
        let o = walk(&[r.join("a"), r.join("d"), r.join("loose.txt")]).unwrap();
        // Something that appears in an offered folder after the offer stays.
        fs::write(r.join("d/e/new"), b"new").unwrap();
        assert!(delete_offered(&o.items));
        assert!(!r.join("a/b").exists(), "emptied folders go");
        assert!(r.join("a/.keep").exists(), "what was not offered stays");
        assert!(r.join("a").exists(), "and keeps its folder");
        assert!(r.join("d/e/new").exists() && !r.join("d/e/x").exists());
        assert!(!r.join("loose.txt").exists());

        // A path that holds another file by now is not deleted, and the result says so.
        fs::write(r.join("f.txt"), b"1").unwrap();
        let o = walk(&[r.join("f.txt")]).unwrap();
        // The other file is made before the old one goes, so that it cannot get the same inode
        // number.
        fs::write(r.join("other"), b"other").unwrap();
        fs::rename(r.join("other"), r.join("f.txt")).unwrap();
        assert!(!delete_offered(&o.items));
        assert_eq!(fs::read(r.join("f.txt")).unwrap(), b"other");
    }

    #[test]
    fn a_taken_name_gets_a_number_before_its_last_extension() {
        assert_eq!(numbered("invoice.pdf", 2, false), "invoice 2.pdf");
        assert_eq!(numbered("invoice.pdf", 13, false), "invoice 13.pdf");
        assert_eq!(numbered("archive.tar.gz", 2, false), "archive.tar 2.gz");
        assert_eq!(numbered("README", 2, false), "README 2");
        assert_eq!(numbered("a.", 2, false), "a. 2");
        assert_eq!(numbered("Photos", 2, true), "Photos 2");
        assert_eq!(numbered("Photos.2026", 3, true), "Photos.2026 3");
        // At the length limit the name before the number is cut, on a character boundary.
        let long = format!("{}.pdf", "é".repeat(125));
        assert_eq!(long.len(), 254);
        let n = numbered(&long, 2, false);
        assert!(n.len() <= MAX_FILE_NAME && n.ends_with(" 2.pdf") && file_name_ok(&n));
        let n = numbered(&"a".repeat(MAX_FILE_NAME), 10_000, true);
        assert_eq!(n.len(), MAX_FILE_NAME);
        assert!(n.ends_with(" 10000"));

        let t = Temp::new("names");
        fs::write(t.0.join("invoice.pdf"), b"").unwrap();
        fs::write(t.0.join("invoice 2.pdf"), b"").unwrap();
        fs::create_dir(t.0.join("Photos")).unwrap();
        std::os::unix::fs::symlink("/nowhere", t.0.join("dangling")).unwrap();
        assert_eq!(
            free_name(&t.0, "invoice.pdf", false).unwrap(),
            "invoice 3.pdf"
        );
        assert_eq!(free_name(&t.0, "Photos", true).unwrap(), "Photos 2");
        assert_eq!(free_name(&t.0, "new.txt", false).unwrap(), "new.txt");
        assert_eq!(
            free_name(&t.0, "dangling", false).unwrap(),
            "dangling 2",
            "a dangling link is a taken name"
        );
    }

    fn plenty(_: &Path) -> Option<u64> {
        Some(1 << 40)
    }

    fn p(names: &[&str]) -> Vec<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    fn staging_left(home: &Path) -> bool {
        fs::read_dir(home.join(INCOMING))
            .into_iter()
            .flatten()
            .flatten()
            .any(|d| {
                fs::read_dir(d.path())
                    .into_iter()
                    .flatten()
                    .flatten()
                    .any(|e| e.file_name().as_bytes().starts_with(STAGING.as_bytes()))
            })
    }

    #[test]
    fn a_transfer_lands_under_free_names_with_its_times() {
        let t = Temp::new("receive");
        let home = &t.0;
        let from = home.join(INCOMING).join("From Work");
        fs::create_dir_all(from.join("Photos")).unwrap();
        fs::write(from.join("invoice.pdf"), b"old").unwrap();
        let mut rx = Receiving::with_free(home, plenty);
        rx.start(5, "From Work");
        assert!(from.join(".sealedoff-incoming-5").is_dir());
        rx.entry(5, &p(&["invoice.pdf"]), false, 1_000_000);
        rx.data(5, b"new ", false);
        rx.data(5, b"invoice", true);
        rx.entry(5, &p(&["Photos"]), true, 2_000_000);
        rx.entry(5, &p(&["Photos", "trip"]), true, 3_000_000);
        rx.entry(5, &p(&["Photos", "trip", "a.jpg"]), false, 4_000_000);
        rx.data(5, b"", true);
        rx.entry(5, &p(&["notes"]), false, 5_000_000);
        rx.data(5, b"n", true);
        // The files can be seen only after the commit.
        assert!(!from.join("notes").exists());
        let names = rx.commit(5).unwrap();
        assert_eq!(names, ["invoice 2.pdf", "Photos 2", "notes"]);
        assert_eq!(fs::read(from.join("invoice.pdf")).unwrap(), b"old");
        assert_eq!(
            fs::read(from.join("invoice 2.pdf")).unwrap(),
            b"new invoice"
        );
        assert_eq!(fs::read(from.join("Photos 2/trip/a.jpg")).unwrap(), b"");
        assert!(!staging_left(home));
        let m = |p: &Path| secs(fs::metadata(p).unwrap().modified().ok());
        assert_eq!(m(&from.join("invoice 2.pdf")), 1_000_000);
        assert_eq!(m(&from.join("Photos 2")), 2_000_000);
        assert_eq!(m(&from.join("Photos 2/trip")), 3_000_000);
        assert_eq!(m(&from.join("Photos 2/trip/a.jpg")), 4_000_000);
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(from.join("notes"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o111, 0, "nothing is made executable");
        assert!(rx.commit(5).is_err(), "a commit is answered once");
    }

    #[test]
    fn a_failed_or_aborted_transfer_leaves_nothing() {
        let t = Temp::new("abort");
        let home = &t.0;
        let from = home.join(INCOMING).join("From the Mac");
        let mut rx = Receiving::with_free(home, plenty);

        // An aborted transfer leaves nothing.
        rx.start(1, "From the Mac");
        rx.entry(1, &p(&["a.txt"]), false, 0);
        rx.data(1, b"partial", false);
        rx.abort(1);
        assert!(!staging_left(home));
        assert_eq!(fs::read_dir(&from).unwrap().count(), 0);

        // A file that never ended fails the transfer.
        rx.start(2, "From the Mac");
        rx.entry(2, &p(&["a.txt"]), false, 0);
        rx.data(2, b"x", false);
        assert!(rx.commit(2).is_err());
        assert_eq!(fs::read_dir(&from).unwrap().count(), 0);

        // The same file sent twice in one transfer is not overwritten; the transfer fails.
        rx.start(3, "From the Mac");
        rx.entry(3, &p(&["a.txt"]), false, 0);
        rx.data(3, b"1", true);
        rx.entry(3, &p(&["a.txt"]), false, 0);
        rx.data(3, b"2", true);
        assert!(rx.commit(3).is_err());
        assert_eq!(fs::read_dir(&from).unwrap().count(), 0);

        // Data without a file, a bad name, and an unknown transfer.
        rx.start(4, "From the Mac");
        rx.data(4, b"x", true);
        assert!(rx.commit(4).is_err());
        rx.start(4, "From the Mac");
        rx.entry(4, &p(&["..", "x"]), false, 0);
        assert!(rx.commit(4).is_err());
        assert!(rx.commit(99).is_err());
        rx.start(4, "../escape");
        assert!(rx.commit(4).is_err());
        assert!(!home.join("escape").exists());

        // Several transfers at once, and the host going away.
        rx.start(6, "From the Mac");
        rx.start(7, "From the Mac");
        rx.entry(6, &p(&["six"]), false, 0);
        rx.entry(7, &p(&["seven"]), false, 0);
        rx.data(7, b"7", true);
        rx.data(6, b"6", true);
        assert_eq!(rx.commit(7).unwrap(), ["seven"]);
        rx.abort_all();
        assert!(!staging_left(home));
        let left: Vec<_> = fs::read_dir(&from)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left, ["seven"]);
    }

    /// Nothing arrives in a folder that was not sent first.
    #[test]
    fn a_file_whose_folder_was_not_sent_fails_the_transfer() {
        let t = Temp::new("parents");
        let mut rx = Receiving::with_free(&t.0, plenty);
        rx.start(1, "From Work");
        rx.entry(1, &p(&["holiday.jpg"]), false, 0);
        rx.data(1, b"x", true);
        rx.entry(1, &p(&["Payload", "run-me.desktop"]), false, 0);
        let staging = t.0.join(INCOMING).join("From Work/.sealedoff-incoming-1");
        assert!(!staging.join("Payload").exists(), "no folder is made");
        rx.data(1, b"x", true);
        assert_eq!(rx.commit(1).unwrap_err(), "its folder was not sent");
        // The same holds for a folder.
        rx.start(2, "From Work");
        rx.entry(2, &p(&["a"]), true, 0);
        rx.entry(2, &p(&["a", "b", "c"]), true, 0);
        assert!(rx.commit(2).is_err());
        let left = fs::read_dir(t.0.join(INCOMING).join("From Work")).unwrap();
        assert_eq!(left.count(), 0);
    }

    #[test]
    fn a_transfer_never_writes_into_the_reserve() {
        fn tight(_: &Path) -> Option<u64> {
            Some(RESERVE + 10)
        }
        let t = Temp::new("room");
        let mut rx = Receiving::with_free(&t.0, tight);
        rx.start(1, "From Work");
        rx.entry(1, &p(&["a"]), false, 0);
        rx.data(1, &[0; 10], false);
        rx.data(1, &[0; 11], true);
        assert_eq!(rx.commit(1).unwrap_err(), "no room");
        assert!(!staging_left(&t.0));
        // `Room` keeps the reserve back. This is checked on numbers and not on the live disk: other
        // processes write to it, so two readings of its free space may differ.
        assert!(free_bytes(&t.0).unwrap() > 0);
        assert_eq!(room_of(Some(RESERVE + 10)), 10);
        assert_eq!(room_of(Some(RESERVE - 1)), 0);
        assert_eq!(room_of(None), 0);
    }

    /// Files in every script go from Space to Space, whichever way their names are spelled on the
    /// disk.
    #[test]
    fn names_in_every_script_cross_as_a_person_reads_them() {
        let from = Temp::new("scripts");
        let trip = from.0.join("旅行 العطلة");
        fs::create_dir(&trip).unwrap();
        let long = "あ".repeat(80) + ".txt";
        // These names only fit on a Linux disk, which is what a Space has. A Mac's disk treats both
        // spellings of a name as one, and refuses a name that is not text.
        let linux = cfg!(target_os = "linux");
        let mut list = vec![
            // Each pair is the name on the disk and the name it arrives under.
            ("請求書.pdf", "請求書.pdf"),
            ("カ\u{3099}イト\u{3099}.pdf", "ガイド.pdf"),
            ("ไทย.txt", "ไทย.txt"),
            ("नमस्ते.txt", "नमस्ते.txt"),
            ("\u{200F}שלום.txt", "שלום.txt"),
            ("👨‍👩‍👧 ❤️.jpg", "👨‍👩‍👧 ❤️.jpg"),
            (long.as_str(), long.as_str()),
            ("u\u{308}ber.txt", "über.txt"),
        ];
        if linux {
            // The same name in its other spelling.
            list.push(("über.txt", "über 2.txt"));
            let latin = trip.join(std::ffi::OsStr::from_bytes(b"old \xe9.txt"));
            fs::write(latin, b"latin").unwrap();
        }
        for (raw, _) in &list {
            fs::write(trip.join(raw), raw).unwrap();
        }
        let o = walk(std::slice::from_ref(&trip)).unwrap();
        let offered = list.len() + 1 + usize::from(linux);
        assert_eq!((o.items.len(), o.left_out), (offered, 0));
        for m in offer_messages(1, SendMode::Copy, &o.items) {
            m.validate().unwrap();
        }

        let to = Temp::new("scripts-in");
        // The folder's name is in the language SealedOff uses.
        let folder = to.0.join(INCOMING).join("仕事 から");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("ガイド.pdf"), b"there already").unwrap();
        let mut rx = Receiving::with_free(&to.0, plenty);
        for round in 1..=2 {
            rx.start(round, "仕事 から");
            for i in &o.items {
                rx.entry(round, &i.entry.path, i.entry.folder, 0);
                if !i.entry.folder {
                    rx.data(round, &fs::read(&i.path).unwrap(), true);
                }
            }
            let landed = rx.commit(round).unwrap();
            let want = ["旅行 العطلة", "旅行 العطلة 2"][round as usize - 1];
            assert_eq!(landed, [want]);
            for (raw, name) in &list {
                let got = fs::read(folder.join(want).join(name)).unwrap();
                assert_eq!(got, raw.as_bytes(), "{name}");
            }
            let latin = folder.join(want).join("old \u{FFFD}.txt");
            assert_eq!(latin.exists(), linux);
            // Files opens the folder there.
            files_argv(&to.0, &p(&[INCOMING, "仕事 から", want, "請求書.pdf"])).unwrap();
        }
        // A name that is taken in its other spelling counts as taken.
        fs::write(folder.join("cafe\u{301}.txt"), b"theirs").unwrap();
        assert_eq!(free_name(&folder, "café.txt", false).unwrap(), "café 2.txt");
        // Two files selected in different folders, whose names differ only in spelling.
        fs::write(from.0.join("über.txt"), b"1").unwrap();
        let o = walk(&[from.0.join("über.txt"), trip.join("u\u{308}ber.txt")]).unwrap();
        assert_eq!(names(&o), ["über.txt", "über 2.txt"]);
        // A move deletes the offered file under the spelling it has on the disk.
        assert!(delete_offered(&o.items) && !trip.join("u\u{308}ber.txt").exists());
    }

    #[test]
    fn leftovers_of_a_crash_are_deleted() {
        let t = Temp::new("crash");
        let w = t.0.join(INCOMING).join("From Work");
        fs::create_dir_all(w.join(".sealedoff-incoming-3/sub")).unwrap();
        fs::write(w.join(".sealedoff-incoming-3/sub/x"), b"x").unwrap();
        fs::write(w.join("kept.txt"), b"k").unwrap();
        fs::create_dir_all(
            t.0.join(INCOMING)
                .join("From the Mac/.sealedoff-incoming-9"),
        )
        .unwrap();
        assert_eq!(clean_leftovers(&t.0), 2);
        assert!(!staging_left(&t.0));
        assert!(w.join("kept.txt").exists());
        assert_eq!(clean_leftovers(&Temp::new("none").0), 0);

        // When `From other Spaces` is a link, root does not follow it.
        let away = Temp::new("away");
        fs::create_dir_all(away.0.join("etc/.sealedoff-incoming-1")).unwrap();
        let h = Temp::new("linked");
        std::os::unix::fs::symlink(&away.0, h.0.join(INCOMING)).unwrap();
        assert_eq!(clean_leftovers(&h.0), 0);
        assert!(away.0.join("etc/.sealedoff-incoming-1").exists());
    }

    #[test]
    fn files_opens_at_a_folder_or_on_a_file() {
        let t = Temp::new("open");
        let h = &t.0;
        fs::create_dir_all(h.join("From other Spaces/From Work")).unwrap();
        fs::write(h.join("From other Spaces/From Work/invoice.pdf"), b"").unwrap();
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        let home = h.to_string_lossy().into_owned();
        assert_eq!(files_argv(h, &[]).unwrap(), s(&[FILES, "--at", &home]));
        assert_eq!(
            files_argv(h, &p(&["From other Spaces", "From Work"])).unwrap(),
            s(&[
                FILES,
                "--at",
                &format!("{home}/From other Spaces/From Work")
            ])
        );
        assert_eq!(
            files_argv(h, &p(&["From other Spaces", "From Work", "invoice.pdf"])).unwrap(),
            s(&[
                FILES,
                "--at",
                &format!("{home}/From other Spaces/From Work"),
                "--select",
                "invoice.pdf"
            ])
        );
        assert!(files_argv(h, &p(&["missing"])).is_err());
        assert!(files_argv(h, &p(&[".."])).is_err());
    }

    #[test]
    fn files_asks_round_trip_and_bad_ones_are_refused() {
        for ask in [
            Ask::Send(SendMode::Copy, vec!["/home/user/a b.pdf".into()]),
            Ask::Send(
                SendMode::Move,
                vec!["/home/user/x".into(), "/home/user/Photos".into()],
            ),
            Ask::OpenHere("/home/user/From other Spaces/From Work/invoice.pdf".into()),
        ] {
            assert_eq!(parse_ask(&ask_bytes(&ask)), Some(ask));
        }
        for bad in [
            &b""[..],
            b"send",
            b"send\0copy",
            b"send\0copy\0relative",
            b"send\0steal\0/home/user/a",
            b"send\0copy\0/home/user/a\0",
            b"open-here",
            b"open-here\0/a\0/b",
            b"open\0/a",
        ] {
            assert_eq!(parse_ask(bad), None, "{bad:?}");
        }
    }

    /// A name that an app takes between the look and the move is not replaced. Here it is taken
    /// before the move, as if the look had missed it.
    #[test]
    fn a_name_taken_meanwhile_is_not_replaced() {
        let d = tempfile::tempdir().unwrap();
        let (new, there) = (d.path().join("new"), d.path().join("there"));
        fs::write(&new, "sent").unwrap();
        fs::write(&there, "the app's").unwrap();
        let e = crate::sys::rename_new(&new, &there).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&there).unwrap(), b"the app's");
        assert_eq!(place(&new, d.path(), "there", false).unwrap().0, "there 2");
        assert_eq!(fs::read(d.path().join("there 2")).unwrap(), b"sent");
        assert!(!new.exists());
    }

    #[test]
    fn a_pipe_where_a_folder_was_holds_nothing_up() {
        let d = tempfile::tempdir().unwrap();
        let pipe = d.path().join("pipe");
        let c = std::ffi::CString::new(pipe.as_os_str().as_bytes()).unwrap();
        // SAFETY: the path ends in a NUL.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
        let (done, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            set_folder_time(&pipe, 1);
            done.send(()).unwrap();
        });
        wait.recv_timeout(Duration::from_secs(10))
            .expect("the open waits for a writer that never comes");
        // A real folder still gets its time.
        set_folder_time(d.path(), 1_000_000_000);
        let time = fs::metadata(d.path()).unwrap().modified().unwrap();
        assert_eq!(time, UNIX_EPOCH + Duration::from_secs(1_000_000_000));
    }
}
