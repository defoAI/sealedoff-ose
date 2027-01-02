// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Packs a maker's programs or a Space's files as files, and unpacks them again.
//!
//! A packed part is a deflate stream of entries. An entry is a folder, a file with its bytes, or
//! (only among a Space's files) a link, each with its path, mode and time. There is no owner, no
//! device, no hard link, and nothing that says where on a disk a file was. So a Space travels as
//! the files that are there, and never as the sectors of a disk, which still hold what was deleted.
//!
//! A part may have been packed by a stranger. The unpacker never follows a link, makes every file
//! anew inside folders that it opened itself, and stops at the first entry that breaks a limit.
//!
//! How it works:
//! 1. [`pack_dir`] walks a folder in the order of its names and writes each entry with a
//!    [`Packer`].
//! 2. [`read`] goes through a stream entry by entry. It checks each entry, and the whole against
//!    what the card promises.
//! 3. [`unpack_into`] makes the entries that [`read`] gives it. Folders get their mode and time at
//!    the end.
//!
//! A project that the user brings into a Space is carried in the same stream, but it is no Space file:
//! nothing knows its packed size beforehand. It has a packer and an unpacker of its own
//! ([`Packer::for_project`], [`unpack_project`]), which no code that reads a Space file calls.
//!
//! Where it fits:
//! - The agent packs and unpacks a Space's home inside its VM (`crates/guest-agent/src/home.rs`),
//!   so the app never unpacks a Space file on the Mac.
//! - The maker's tool packs a folder through `source.rs`, and unpacks a Space file with
//!   [`unpack_into`]. The system calls are in `at.rs`.

use crate::at::{self, Dir, Kind};
use crate::card::{Part, PartKind, MAX_PATH};
use crate::code::{Code, Refusal};
use crate::hex;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use sha2::{Digest, Sha256};
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::path::Path;

/// The first bytes of a stream.
const MAGIC: &[u8; 6] = b"SOFA1\n";
const END: u8 = 0;
const FOLDER: u8 = 1;
const FILE: u8 = 2;
const LINK: u8 = 3;

/// How many parts a packed path may have, the entry's own name included.
pub const MAX_DEPTH: usize = 64;
/// The longest name of one folder or file in a packed path, in bytes.
pub const MAX_ENTRY_NAME: usize = 255;
/// The longest path a packed link points at, in bytes.
pub const MAX_LINK_TARGET: usize = 4096;
/// The most bytes an entry takes besides its path and its content. It really takes 21.
const ENTRY_HEAD: u64 = 32;
/// The most bytes a stream takes besides its entries: its beginning and its end, really 7.
const STREAM_ENDS: u64 = 64;

/// How much was packed, which the card then promises about the part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Packed {
    /// The number of folders, files and links.
    pub entries: u64,
    /// The number of bytes in the files and in the links' targets.
    pub bytes: u64,
    /// How many things in a Space's home were left out because a Space file can't carry them:
    /// sockets, pipes, devices, and files whose names are not text.
    pub left_out: u64,
}

/// Which times and modes are written for the entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Times {
    /// Each file's own, for a Space's files.
    Kept,
    /// No times, and only two kinds of mode, so that a maker's folder packs to the same bytes on
    /// any computer.
    Reproducible,
}

/// Makes a refusal of this part, at the place `at` in it.
fn refused(code: Code, kind: PartKind, at: impl Into<String>) -> Refusal {
    Refusal::new(code, kind.part(), at)
}

/// Turns an I/O error into the refusal it stands for.
///
/// An error that carries a refusal (a broken rule or seal) becomes that refusal. One from the Mac
/// or the Space itself, such as a full disk, gets a code that says so. Any other error means that
/// the stream ends too early or is not one that the tool writes.
fn io_refusal(e: &io::Error, kind: PartKind) -> Refusal {
    if let Some(r) = e.get_ref().and_then(|i| i.downcast_ref::<Refusal>()) {
        return r.clone();
    }
    if let Some(b) = e
        .get_ref()
        .and_then(|i| i.downcast_ref::<crate::seal::Broken>())
    {
        return refused(b.0, kind, "");
    }
    match e.raw_os_error() {
        Some(libc::ENOSPC) | Some(libc::EDQUOT) => refused(Code::NoRoomHere, kind, ""),
        Some(_) => refused(Code::ReaderEnded, kind, ""),
        None => refused(Code::Packed, kind, ""),
    }
}

fn as_io(r: Refusal) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, r)
}

/// Checks that `path` may be the path of entry `n`: relative, made of ordinary names, and within
/// the limits.
fn path_ok(path: &[u8], kind: PartKind, n: u64) -> Result<(), Refusal> {
    let at = || format!("entry {n}");
    if path.is_empty() || path.len() > MAX_PATH {
        return Err(refused(Code::TooDeep, kind, at()));
    }
    let text = std::str::from_utf8(path).map_err(|_| refused(Code::NameNotText, kind, at()))?;
    if text.chars().any(char::is_control) {
        return Err(refused(Code::NameNotText, kind, at()));
    }
    let mut depth = 0;
    for part in text.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(refused(Code::PathClimbs, kind, at()));
        }
        if part.len() > MAX_ENTRY_NAME {
            return Err(refused(Code::TooDeep, kind, at()));
        }
        depth += 1;
    }
    if depth > MAX_DEPTH {
        return Err(refused(Code::TooDeep, kind, at()));
    }
    Ok(())
}

// ---- packing ------------------------------------------------------------------------------

/// Writes the entries of a part to a deflate stream, and counts them.
#[doc(hidden)]
pub struct Packer<W: Write> {
    out: DeflateEncoder<W>,
    kind: PartKind,
    packed: Packed,
}

impl<W: Write> Packer<W> {
    /// Begins a stream on `out`.
    pub(crate) fn new(out: W, kind: PartKind) -> io::Result<Self> {
        Self::begin(out, kind, flate2::Compression::new(6))
    }

    /// Begins the stream of a project that goes from the Mac into a Space on it. It isn't made
    /// smaller, because it never leaves the Mac.
    pub fn for_project(out: W) -> io::Result<Self> {
        Self::begin(out, PartKind::Files, flate2::Compression::none())
    }

    fn begin(out: W, kind: PartKind, how: flate2::Compression) -> io::Result<Self> {
        let mut out = DeflateEncoder::new(out, how);
        out.write_all(MAGIC)?;
        Ok(Packer {
            out,
            kind,
            packed: Packed::default(),
        })
    }

    /// Writes what every entry begins with: its kind, mode, time and path.
    fn head(&mut self, what: u8, path: &[u8], mode: u32, time: i64) -> io::Result<()> {
        path_ok(path, self.kind, self.packed.entries).map_err(as_io)?;
        if self.packed.entries >= self.kind.max_entries() {
            return Err(as_io(refused(Code::TooMany, self.kind, "")));
        }
        self.packed.entries += 1;
        self.out.write_all(&[what])?;
        self.out.write_all(&((mode & 0o777) as u16).to_le_bytes())?;
        self.out.write_all(&time.to_le_bytes())?;
        self.out.write_all(&(path.len() as u16).to_le_bytes())?;
        self.out.write_all(path)
    }

    /// Adds `bytes` to the count, and fails when the part becomes too large.
    fn count(&mut self, bytes: u64) -> io::Result<()> {
        self.packed.bytes += bytes;
        if self.packed.bytes > self.kind.max_bytes() {
            return Err(as_io(refused(Code::TooBig, self.kind, "")));
        }
        Ok(())
    }

    /// Adds a folder.
    pub fn folder(&mut self, path: &[u8], mode: u32, time: i64) -> io::Result<()> {
        self.head(FOLDER, path, mode, time)
    }

    /// Adds a file whose `size` bytes are read from `from`.
    pub fn file(
        &mut self,
        path: &[u8],
        mode: u32,
        time: i64,
        size: u64,
        from: &mut dyn Read,
    ) -> io::Result<()> {
        self.head(FILE, path, mode, time)?;
        self.count(size)?;
        self.out.write_all(&size.to_le_bytes())?;
        let copied = io::copy(&mut from.take(size), &mut self.out)?;
        if copied != size {
            // The file became shorter while it was read. The entries after it would be read as its
            // bytes.
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "a file changed while it was packed",
            ));
        }
        Ok(())
    }

    /// Adds a symbolic link that points to `to`. Only a Space's files may have links. Where a link
    /// points is not checked, because it is never followed.
    pub fn link(&mut self, path: &[u8], time: i64, to: &[u8]) -> io::Result<()> {
        if self.kind != PartKind::Files {
            return Err(as_io(refused(
                Code::NotPlain,
                self.kind,
                format!("entry {}", self.packed.entries),
            )));
        }
        if to.is_empty() || to.len() > MAX_LINK_TARGET || to.contains(&0) {
            return Err(as_io(refused(
                Code::TooDeep,
                self.kind,
                format!("entry {}", self.packed.entries),
            )));
        }
        self.head(LINK, path, 0o777, time)?;
        self.count(to.len() as u64)?;
        self.out.write_all(&(to.len() as u64).to_le_bytes())?;
        self.out.write_all(to)
    }

    /// Counts something that a Space file can't carry.
    pub fn left_out(&mut self) {
        self.packed.left_out += 1;
    }

    /// Ends the stream. Returns the writer and what was packed.
    pub fn finish(mut self) -> io::Result<(W, Packed)> {
        self.out.write_all(&[END])?;
        Ok((self.out.finish()?, self.packed))
    }
}

/// A writer that passes everything on, and on the way finds a part's size and SHA-256.
pub struct Hashing<W: Write> {
    /// The writer that everything is passed on to.
    pub out: W,
    hash: Sha256,
    /// How many bytes have passed.
    pub size: u64,
}

impl<W: Write> Hashing<W> {
    /// Makes a writer that passes everything on to `out`.
    pub fn new(out: W) -> Self {
        Hashing {
            out,
            hash: Sha256::new(),
            size: 0,
        }
    }

    /// Returns the SHA-256, in hex, of what has passed so far.
    pub fn sha256(&self) -> String {
        hex(&self.hash.clone().finalize())
    }

    /// Returns the writer behind it, how many bytes passed, and their SHA-256 in hex.
    pub fn finish(self) -> (W, u64, String) {
        (self.out, self.size, hex(&self.hash.finalize()))
    }
}

impl<W: Write> Write for Hashing<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.out.write(buf)?;
        self.hash.update(&buf[..n]);
        self.size += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// Packs everything in the folder `root`, but not the folder itself, in the order of the names'
/// bytes.
///
/// No link is followed. A maker's programs must be plain files and folders. Among a Space's files a
/// link is packed as a link, and what can't be packed is counted as left out. `skip` lists paths
/// below the folder that are not the Space's own (`lost+found`).
pub fn pack_dir<W: Write>(
    root: &Path,
    out: W,
    kind: PartKind,
    times: Times,
    skip: &[&str],
) -> Result<(W, Packed), Refusal> {
    let run = || -> io::Result<(W, Packed)> {
        let dir = File::open(root)?;
        if !dir.metadata()?.is_dir() {
            return Err(io::Error::other("not a folder"));
        }
        let mut p = Packer::new(out, kind)?;
        pack_folder(dir.as_fd(), &mut Vec::new(), &mut p, times, skip, 0)?;
        p.finish()
    };
    run().map_err(|e| io_refusal(&e, kind))
}

/// Packs what is in the open folder `dir`, and then goes into each folder in it. `prefix` is the
/// path of `dir` in the part.
fn pack_folder<W: Write>(
    dir: Dir,
    prefix: &mut Vec<u8>,
    p: &mut Packer<W>,
    times: Times,
    skip: &[&str],
    depth: usize,
) -> io::Result<()> {
    if depth > MAX_DEPTH {
        return Err(as_io(refused(Code::TooDeep, p.kind, "")));
    }
    for name in at::names_in(dir)? {
        let skipped = |s: &&str| match s.rsplit_once('/') {
            Some((folder, last)) => {
                folder.as_bytes() == prefix.as_slice() && last.as_bytes() == name
            }
            None => depth == 0 && s.as_bytes() == name,
        };
        if skip.iter().any(skipped) {
            continue;
        }
        let cname = CString::new(name.clone()).map_err(|_| io::Error::other("name"))?;
        // Find out what the entry is, and leave out what a Space file can't carry.
        let seen = at::look(dir, &cname)?;
        let text = std::str::from_utf8(&name).is_ok_and(|t| !t.chars().any(char::is_control));
        if p.kind == PartKind::Files && (!text || seen.kind == Kind::Other) {
            p.left_out();
            continue;
        }
        let before = prefix.len();
        if before > 0 {
            prefix.push(b'/');
        }
        prefix.extend_from_slice(&name);
        // The mode and time to write.
        let (mode, time) = match times {
            Times::Kept => (seen.mode, seen.time),
            Times::Reproducible => {
                let x = seen.kind == Kind::Folder || seen.mode & 0o111 != 0;
                (if x { 0o755 } else { 0o644 }, 0)
            }
        };
        match seen.kind {
            Kind::Folder => {
                p.folder(prefix, mode, time)?;
                let sub = at::open_folder(dir, &cname)?;
                pack_folder(sub.as_fd(), prefix, p, times, skip, depth + 1)?;
            }
            Kind::File => {
                let mut f = at::open_file(dir, &cname)?;
                // Check the open file again: it may have been replaced by a pipe since it was
                // looked at.
                let now = f.metadata()?;
                if !now.is_file() {
                    return Err(as_io(refused(Code::NotPlain, p.kind, "")));
                }
                p.file(prefix, mode, time, now.len(), &mut f)?;
            }
            Kind::Link => {
                let to = at::read_link(dir, &cname, MAX_LINK_TARGET)?;
                p.link(prefix, time, &to)?;
            }
            Kind::Other => return Err(as_io(refused(Code::NotPlain, p.kind, ""))),
        }
        prefix.truncate(before);
    }
    Ok(())
}

// ---- unpacking ----------------------------------------------------------------------------

/// How a part is unpacked.
#[derive(Debug, Clone, Copy)]
pub struct Unpack {
    /// The user and group that will own everything that is made. `None` leaves it with the user who
    /// unpacks.
    pub owner: Option<(u32, u32)>,
    /// Whether to unpack over a Space's home that has been used before. A file or link that is
    /// already there is then removed and made anew. A path that the part itself has twice is still
    /// refused, and a programs part never replaces anything.
    pub over: bool,
}

/// The paths that a part has named so far, each as a short hash, with whether it is a folder.
#[derive(Default)]
struct Named(std::collections::HashMap<[u8; 16], bool>);

impl Named {
    /// Returns the short hash of a path.
    fn key(path: &[u8]) -> [u8; 16] {
        Sha256::digest(path)[..16].try_into().expect("16 bytes")
    }
    /// Adds `path`. Returns false when it was named before, or when the folder it is in was not.
    fn add(&mut self, path: &[u8], folder: bool) -> bool {
        let inside = match path.iter().rposition(|b| *b == b'/') {
            Some(end) => self.0.get(&Self::key(&path[..end])) == Some(&true),
            None => true,
        };
        inside && self.0.insert(Self::key(path), folder).is_none()
    }
}

/// One entry of a part, as [`read`] passes it on.
pub(crate) enum Entry<'a> {
    Folder {
        path: &'a [u8],
        mode: u32,
        time: i64,
    },
    File {
        path: &'a [u8],
        mode: u32,
        time: i64,
        size: u64,
        bytes: &'a mut dyn Read,
    },
    Link {
        path: &'a [u8],
        time: i64,
        to: &'a [u8],
    },
}

fn exact(from: &mut impl Read, buf: &mut [u8], kind: PartKind) -> Result<(), Refusal> {
    from.read_exact(buf).map_err(|e| io_refusal(&e, kind))
}

/// Returns how far a stream may inflate that holds so many entries and bytes of files: to these, and
/// what the entries themselves take.
fn inflated(entries: u64, bytes: u64) -> u64 {
    bytes
        .saturating_add(entries.saturating_mul(MAX_PATH as u64 + ENTRY_HEAD))
        .saturating_add(STREAM_ENDS)
}

/// Reads the entries of an inflated stream up to its end, and passes each to `each`. Stops at the
/// first entry above `entries`, and before the first byte above `bytes`.
fn entries_of(
    from: &mut impl Read,
    kind: PartKind,
    entries: u64,
    bytes: u64,
    each: &mut impl FnMut(Entry<'_>) -> Result<(), Refusal>,
) -> Result<Packed, Refusal> {
    let mut magic = [0u8; 6];
    exact(from, &mut magic, kind)?;
    if &magic != MAGIC {
        return Err(refused(Code::Packed, kind, ""));
    }
    let mut got = Packed::default();
    let mut path = Vec::new();
    let mut named = Named::default();
    loop {
        let mut what = [0u8; 1];
        exact(from, &mut what, kind)?;
        if what[0] == END {
            break;
        }
        // The entry's head: its kind, mode, time and path, each checked before it is used.
        let n = got.entries;
        let at = || format!("entry {n}");
        if got.entries >= entries {
            return Err(refused(Code::TooMany, kind, at()));
        }
        got.entries += 1;
        let mut head = [0u8; 12];
        exact(from, &mut head, kind)?;
        let mode = u16::from_le_bytes([head[0], head[1]]) as u32;
        let time = i64::from_le_bytes(head[2..10].try_into().expect("8 bytes"));
        let len = u16::from_le_bytes([head[10], head[11]]) as usize;
        if mode & !0o777 != 0 {
            return Err(refused(Code::Packed, kind, at()));
        }
        if len == 0 || len > MAX_PATH {
            return Err(refused(Code::TooDeep, kind, at()));
        }
        path.resize(len, 0);
        exact(from, &mut path, kind)?;
        path_ok(&path, kind, n)?;
        if !named.add(&path, what[0] == FOLDER) {
            return Err(refused(Code::Twice, kind, at()));
        }
        // What the entry holds.
        match what[0] {
            FOLDER => each(Entry::Folder {
                path: &path,
                mode,
                time,
            })?,
            FILE | LINK => {
                let mut size = [0u8; 8];
                exact(from, &mut size, kind)?;
                let size = u64::from_le_bytes(size);
                got.bytes = got.bytes.saturating_add(size);
                if got.bytes > bytes {
                    return Err(refused(Code::TooMuch, kind, at()));
                }
                if what[0] == LINK {
                    if kind != PartKind::Files {
                        return Err(refused(Code::NotPlain, kind, at()));
                    }
                    if size == 0 || size > MAX_LINK_TARGET as u64 {
                        return Err(refused(Code::TooDeep, kind, at()));
                    }
                    let mut to = vec![0u8; size as usize];
                    exact(from, &mut to, kind)?;
                    if to.contains(&0) {
                        return Err(refused(Code::Packed, kind, at()));
                    }
                    each(Entry::Link {
                        path: &path,
                        time,
                        to: &to,
                    })?;
                } else {
                    let mut content = from.by_ref().take(size);
                    each(Entry::File {
                        path: &path,
                        mode,
                        time,
                        size,
                        bytes: &mut content,
                    })?;
                    if content.limit() != 0 {
                        // `each` did not read the whole file. Read the rest here, so that the next
                        // entry begins where it should. The stream was cut off if it ends first.
                        let left = content.limit();
                        let skipped = io::copy(&mut content, &mut io::sink())
                            .map_err(|e| io_refusal(&e, kind))?;
                        if skipped != left {
                            return Err(refused(Code::Packed, kind, at()));
                        }
                    }
                }
            }
            _ => return Err(refused(Code::Packed, kind, at())),
        }
    }
    Ok(got)
}

/// Reads the entries of a part in order and passes each to `each`.
///
/// Every entry is held to the rules: each path only once, and in a folder that came before it. The
/// whole must have as many entries and bytes as the card promises in `part`. The bytes of a file
/// can only be read while `each` runs, and are never more than the file's size.
pub(crate) fn read(
    from: impl Read,
    part: &Part,
    mut each: impl FnMut(Entry<'_>) -> Result<(), Refusal>,
) -> Result<Packed, Refusal> {
    let kind = part.kind;
    let most = inflated(part.entries, part.bytes);
    let mut from = DeflateDecoder::new(from).take(most);
    let got = entries_of(&mut from, kind, part.entries, part.bytes, &mut each)?;
    // Nothing may follow the end, neither in the stream nor behind it.
    let mut more = [0u8; 1];
    let inner = from.get_mut();
    match inner.read(&mut more) {
        Ok(0) if inner.total_in() == part.size => {}
        Ok(_) => return Err(refused(Code::Packed, kind, "end")),
        Err(e) => return Err(io_refusal(&e, kind)),
    }
    if got.entries != part.entries || got.bytes != part.bytes {
        return Err(refused(Code::TooMany, kind, "end"));
    }
    Ok(got)
}

/// The folders that are open on the way to the entry being made. Each was made by this unpacking or
/// found to be a real folder, and was opened without following a link.
struct Opened {
    root: OwnedFd,
    /// The names of the open folders below the root, with their descriptors.
    open: Vec<(Vec<u8>, OwnedFd)>,
}

impl Opened {
    /// Returns the innermost open folder.
    fn last(&self) -> Dir<'_> {
        self.open.last().map_or(&self.root, |(_, fd)| fd).as_fd()
    }

    /// Opens the folder in which the last part of `path` is to be made. Returns it, and that last
    /// part.
    fn parent(
        &mut self,
        path: &[u8],
        kind: PartKind,
        n: u64,
    ) -> Result<(Dir<'_>, CString), Refusal> {
        let name = |part: &[u8]| CString::new(part).expect("checked: no zero byte");
        let parts: Vec<&[u8]> = path.split(|b| *b == b'/').collect();
        let (last, folders) = parts.split_last().expect("a path has a part");
        // Keep the folders that this path shares with the one before, and open the others one by
        // one.
        let shared = self
            .open
            .iter()
            .zip(folders)
            .take_while(|((have, _), want)| have.as_slice() == **want)
            .count();
        self.open.truncate(shared);
        for part in &folders[shared..] {
            // This fails if the folder is not there, is not a folder, or is a link to one: then the
            // entry is not inside a folder that came before it.
            let fd = at::open_folder(self.last(), &name(part))
                .map_err(|_| refused(Code::Twice, kind, format!("entry {n}")))?;
            self.open.push((part.to_vec(), fd));
        }
        Ok((self.last(), name(last)))
    }
}

/// A part that is being unpacked. There is a function for each kind of entry, and
/// [`Unpacking::finish`] does what has to wait until everything is made.
struct Unpacking {
    kind: PartKind,
    owner: Option<(u32, u32)>,
    open: Opened,
    /// Whether a file or link that is already there is replaced.
    over: bool,
    /// The folders that were made, with the mode and time they get at the end.
    folders: Vec<(Vec<u8>, u32, i64)>,
    /// How many entries were made.
    n: u64,
}

impl Unpacking {
    /// Prepares, with the folder `root` as the only one that is open.
    fn begin(root: &Path, kind: PartKind, into: Unpack) -> Result<Self, Refusal> {
        let root = File::open(root).map_err(|e| io_refusal(&e, kind))?;
        Ok(Unpacking {
            kind,
            owner: into.owner,
            open: Opened {
                root: root.into(),
                open: Vec::new(),
            },
            over: into.over && kind == PartKind::Files,
            folders: Vec::new(),
            n: 0,
        })
    }

    /// Makes one entry.
    fn make(&mut self, entry: Entry<'_>) -> Result<(), Refusal> {
        match entry {
            Entry::Folder { path, mode, time } => self.folder(path, mode, time),
            Entry::File {
                path,
                mode,
                time,
                size,
                bytes,
            } => self.file(path, mode, time, size, bytes),
            Entry::Link { path, time, to } => self.link(path, time, to),
        }?;
        self.n += 1;
        Ok(())
    }

    /// Returns a function that turns an error into a refusal: either the entry was there already,
    /// or it could not be made.
    fn not_made(kind: PartKind, n: u64) -> impl Fn(io::Error) -> Refusal {
        move |e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                refused(Code::Twice, kind, format!("entry {n}"))
            } else {
                io_refusal(&e, kind)
            }
        }
    }

    /// Gives what was just made to the owner that was asked for, if there is one.
    fn own(owner: Option<(u32, u32)>, dir: Dir, name: &CStr) -> io::Result<()> {
        owner.map_or(Ok(()), |o| at::give_to(dir, name, o))
    }

    /// Removes a file or link that was in the home before this unpacking, but never a folder. It
    /// can't be something that this part made, because [`read`] refuses a path that comes twice.
    fn clear(&mut self, path: &[u8]) -> Result<(), Refusal> {
        if !self.over {
            return Ok(());
        }
        let (dir, name) = self.open.parent(path, self.kind, self.n)?;
        if at::look(dir, &name).is_ok_and(|was| was.kind != Kind::Folder) {
            // If it can't be removed, making the entry fails, and that is reported.
            let _ = at::remove(dir, &name);
        }
        Ok(())
    }

    /// Makes a folder, and notes its mode and time for the end.
    fn folder(&mut self, path: &[u8], mode: u32, time: i64) -> Result<(), Refusal> {
        let (kind, n) = (self.kind, self.n);
        let (dir, name) = self.open.parent(path, kind, n)?;
        // While it is being filled, its owner can write in it, whatever its mode will be.
        match at::make_folder(dir, &name) {
            Ok(()) => Self::own(self.owner, dir, &name).map_err(|e| io_refusal(&e, kind))?,
            // A Space's home already has folders that were made when it first started, so an
            // existing folder is accepted there if it is a real one. Programs are only unpacked
            // into an empty folder.
            Err(e)
                if e.kind() == io::ErrorKind::AlreadyExists
                    && kind == PartKind::Files
                    && at::look(dir, &name).is_ok_and(|was| was.kind == Kind::Folder) => {}
            Err(e) => return Err(Self::not_made(kind, n)(e)),
        }
        let mode = match kind {
            PartKind::Programs | PartKind::Startup => 0o555,
            PartKind::Files => mode,
        };
        self.folders.push((path.to_vec(), mode, time));
        Ok(())
    }

    /// Makes a file with its content, owner, mode and time.
    fn file(
        &mut self,
        path: &[u8],
        mode: u32,
        time: i64,
        size: u64,
        bytes: &mut dyn Read,
    ) -> Result<(), Refusal> {
        self.clear(path)?;
        let (kind, n) = (self.kind, self.n);
        let fail = |e: io::Error| io_refusal(&e, kind);
        let (dir, name) = self.open.parent(path, kind, n)?;
        let mut f = at::make_file(dir, &name).map_err(Self::not_made(kind, n))?;
        if io::copy(bytes, &mut f).map_err(fail)? != size {
            return Err(refused(Code::Packed, kind, format!("entry {n}")));
        }
        Self::own(self.owner, dir, &name).map_err(fail)?;
        let mode = match kind {
            PartKind::Programs | PartKind::Startup if mode & 0o111 != 0 => 0o555,
            PartKind::Programs | PartKind::Startup => 0o444,
            PartKind::Files => mode,
        };
        at::set_mode(&f, mode).map_err(fail)?;
        at::set_time(&f, time);
        Ok(())
    }

    /// Makes a link, without looking at where it points.
    fn link(&mut self, path: &[u8], time: i64, to: &[u8]) -> Result<(), Refusal> {
        self.clear(path)?;
        let (kind, n) = (self.kind, self.n);
        let to = CString::new(to).expect("checked: no zero byte");
        let (dir, name) = self.open.parent(path, kind, n)?;
        at::make_link(dir, &name, &to).map_err(Self::not_made(kind, n))?;
        Self::own(self.owner, dir, &name).map_err(|e| io_refusal(&e, kind))?;
        at::set_link_time(dir, &name, time);
        Ok(())
    }

    /// Gives every folder its mode and time, the deepest first, because nothing can be added to a
    /// folder once it is read-only.
    fn finish(mut self) -> Result<(), Refusal> {
        let kind = self.kind;
        for (path, mode, time) in self.folders.iter().rev() {
            let (dir, name) = self.open.parent(path, kind, self.n)?;
            let fail = |e: io::Error| io_refusal(&e, kind);
            let fd = at::open_folder(dir, &name).map_err(fail)?;
            at::set_mode(&fd, *mode).map_err(fail)?;
            at::set_time(&fd, *time);
        }
        Ok(())
    }
}

/// Unpacks a part into the folder `root`, which must exist.
///
/// Programs become read-only (mode 0555 for folders and for files that can be run, 0444 for other
/// files). A Space's files keep their modes and times. Every file is made anew: a path that exists
/// already, or that passes through a link, is refused. After a refusal, what was made so far is
/// still there, and the caller must delete the whole folder.
pub fn unpack_into(
    from: impl Read,
    part: &Part,
    root: &Path,
    into: Unpack,
) -> Result<Packed, Refusal> {
    let mut to = Unpacking::begin(root, part.kind, into)?;
    // Make each entry as it is read.
    let got = read(from, part, |entry| to.make(entry))?;
    // Everything is made, so the folders can get their modes and times.
    to.finish()?;
    Ok(got)
}

/// A reader that counts what is read through it.
struct Counted<R> {
    from: R,
    n: u64,
}

impl<R: Read> Read for Counted<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.from.read(buf)?;
        self.n += n as u64;
        Ok(n)
    }
}

/// Reads a project's stream, which may hold at most `entries` entries with `bytes` bytes: the user
/// agreed to no more. `may` gets the path of each entry, and where it points if it is a link, and
/// says whether the entry may be there at all.
fn read_project(
    from: impl Read,
    entries: u64,
    bytes: u64,
    may: impl Fn(&[u8], Option<&[u8]>) -> bool,
    mut each: impl FnMut(Entry<'_>) -> Result<(), Refusal>,
) -> Result<Packed, Refusal> {
    let kind = PartKind::Files;
    let from = Counted { from, n: 0 };
    let mut from = DeflateDecoder::new(from).take(inflated(entries, bytes));
    let mut n = 0;
    let got = entries_of(&mut from, kind, entries, bytes, &mut |e| {
        let (path, to) = match &e {
            Entry::Folder { path, .. } | Entry::File { path, .. } => (*path, None),
            Entry::Link { path, to, .. } => (*path, Some(*to)),
        };
        if !may(path, to) {
            return Err(refused(Code::NotPlain, kind, format!("entry {n}")));
        }
        n += 1;
        each(e)
    })?;
    // Nothing may follow the end, neither in the stream nor behind it.
    let inner = from.get_mut();
    let rest = inner
        .read(&mut [0u8; 1])
        .map_err(|e| io_refusal(&e, kind))?;
    let used = inner.total_in();
    let behind = io::copy(inner.get_mut(), &mut io::sink()).map_err(|e| io_refusal(&e, kind))?;
    if rest != 0 || behind != 0 || inner.get_ref().n != used {
        return Err(refused(Code::Packed, kind, "end"));
    }
    Ok(got)
}

/// Unpacks a project into the empty folder `root`. Not for Space files: see the top of this file.
///
/// It stops at the first entry above `entries`, and before the first byte above `bytes`. `may` is asked
/// about each path, and about where a link points. Returns how much there was. After a refusal the
/// caller must delete the whole folder.
#[doc(hidden)]
pub fn unpack_project(
    from: impl Read,
    entries: u64,
    bytes: u64,
    root: &Path,
    may: impl Fn(&[u8], Option<&[u8]>) -> bool,
) -> Result<Packed, Refusal> {
    let into = Unpack {
        owner: None,
        over: false,
    };
    let mut to = Unpacking::begin(root, PartKind::Files, into)?;
    let got = read_project(from, entries, bytes, may, |entry| to.make(entry))?;
    to.finish()?;
    Ok(got)
}

/// Reads a project's stream without making anything, for the tests with random input.
#[doc(hidden)]
pub fn check_project(
    from: impl Read,
    entries: u64,
    bytes: u64,
    may: impl Fn(&[u8], Option<&[u8]>) -> bool,
) -> Result<Packed, Refusal> {
    read_project(from, entries, bytes, may, |_| Ok(()))
}

/// Lists what a part holds without making anything: the kind of each entry (`d`, `f`, `l`), its
/// mode, size and path. Used by `sealedoff show`.
pub fn list(from: impl Read, part: &Part) -> Result<Vec<(char, u32, u64, String)>, Refusal> {
    let mut out = Vec::new();
    read(from, part, |e| {
        let text = |p: &[u8]| String::from_utf8_lossy(p).into_owned();
        out.push(match e {
            Entry::Folder { path, mode, .. } => ('d', mode, 0, text(path)),
            Entry::File {
                path, mode, size, ..
            } => ('f', mode, size, text(path)),
            Entry::Link { path, to, .. } => ('l', 0o777, to.len() as u64, text(path)),
        });
        Ok(())
    })?;
    Ok(out)
}

/// Lists every link in a part with where it points, so that a maker sees what was packed as a link
/// and not as the file behind it.
pub fn links(from: impl Read, part: &Part) -> Result<Vec<(String, String)>, Refusal> {
    let mut out = Vec::new();
    read(from, part, |e| {
        if let Entry::Link { path, to, .. } = e {
            out.push((
                String::from_utf8_lossy(path).into_owned(),
                String::from_utf8_lossy(to).into_owned(),
            ));
        }
        Ok(())
    })?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{self, deflated, stream, Noise};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};

    fn part(kind: PartKind, bytes: &[u8], packed: Packed) -> Part {
        Part {
            kind,
            size: bytes.len() as u64,
            sha256: hex(&Sha256::digest(bytes)),
            entries: packed.entries,
            bytes: packed.bytes,
        }
    }

    /// Makes a part entry by entry, with whatever a stranger might put in it.
    fn made(kind: PartKind, build: impl FnOnce(&mut Packer<Vec<u8>>)) -> (Vec<u8>, Part) {
        let mut p = Packer::new(Vec::new(), kind).unwrap();
        build(&mut p);
        let (bytes, packed) = p.finish().unwrap();
        let part = part(kind, &bytes, packed);
        (bytes, part)
    }

    /// Makes a part from the raw bytes of a stream, such as no packer of ours would write.
    fn raw(kind: PartKind, stream: &[u8], entries: u64, bytes: u64) -> (Vec<u8>, Part) {
        let out = deflated(stream);
        let p = Part {
            kind,
            size: out.len() as u64,
            sha256: hex(&Sha256::digest(&out)),
            entries,
            bytes,
        };
        (out, p)
    }

    fn entry(what: u8, path: &[u8], data: Option<&[u8]>) -> Vec<u8> {
        let mode = if what == FOLDER { 0o755 } else { 0o644 };
        testing::entry(what, mode, path, data)
    }

    /// Unpacks a part into a new temporary folder. Returns the folder and the result.
    fn unpack(bytes: &[u8], part: &Part) -> (tempfile::TempDir, Result<Packed, Refusal>) {
        let dir = tempfile::tempdir().unwrap();
        let r = unpack_into(
            bytes,
            part,
            dir.path(),
            Unpack {
                owner: None,
                over: false,
            },
        );
        (dir, r)
    }

    fn code(bytes: &[u8], part: &Part) -> Code {
        unpack(bytes, part).1.unwrap_err().code
    }

    #[test]
    fn a_folder_packs_and_unpacks_as_it_was() {
        let src = tempfile::tempdir().unwrap();
        let s = src.path();
        std::fs::create_dir_all(s.join("docs/deep/er")).unwrap();
        std::fs::write(s.join("docs/a.txt"), b"alpha").unwrap();
        std::fs::write(s.join("docs/deep/er/b.bin"), vec![7u8; 200_000]).unwrap();
        std::fs::write(s.join(".hidden"), b"").unwrap();
        std::fs::write(s.join("run.sh"), b"#!/bin/sh\n").unwrap();
        std::fs::set_permissions(s.join("run.sh"), std::fs::Permissions::from_mode(0o750)).unwrap();
        std::fs::set_permissions(s.join("docs/a.txt"), std::fs::Permissions::from_mode(0o600))
            .unwrap();
        symlink("docs/a.txt", s.join("link")).unwrap();
        symlink("/nowhere/at/all", s.join("dangling")).unwrap();
        std::fs::create_dir(s.join("lost+found")).unwrap();
        let (bytes, packed) =
            pack_dir(s, Vec::new(), PartKind::Files, Times::Kept, &["lost+found"]).unwrap();
        assert_eq!(
            packed,
            Packed {
                entries: 9,
                bytes: 5
                    + 200_000
                    + 10
                    + "docs/a.txt".len() as u64
                    + "/nowhere/at/all".len() as u64,
                left_out: 0
            }
        );
        let p = part(PartKind::Files, &bytes, packed);
        let (out, got) = unpack(&bytes, &p);
        assert_eq!(got.unwrap().entries, 9);
        let o = out.path();
        assert_eq!(std::fs::read(o.join("docs/a.txt")).unwrap(), b"alpha");
        assert_eq!(
            std::fs::read(o.join("docs/deep/er/b.bin")).unwrap(),
            vec![7u8; 200_000]
        );
        assert_eq!(
            std::fs::metadata(o.join("run.sh")).unwrap().mode() & 0o777,
            0o750
        );
        assert_eq!(
            std::fs::metadata(o.join("docs/a.txt")).unwrap().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::read_link(o.join("link")).unwrap().to_str(),
            Some("docs/a.txt")
        );
        assert_eq!(
            std::fs::read_link(o.join("dangling")).unwrap().to_str(),
            Some("/nowhere/at/all")
        );
        assert!(!o.join("lost+found").exists());
        assert_eq!(
            std::fs::metadata(o.join("docs/a.txt")).unwrap().mtime(),
            std::fs::metadata(s.join("docs/a.txt")).unwrap().mtime()
        );
        assert_eq!(
            std::fs::metadata(o.join("docs")).unwrap().mtime(),
            std::fs::metadata(s.join("docs")).unwrap().mtime()
        );
    }

    #[test]
    fn a_makers_programs_pack_to_the_same_bytes_and_unpack_read_only() {
        let make = |when: i64| {
            let d = tempfile::tempdir().unwrap();
            std::fs::create_dir(d.path().join("bin")).unwrap();
            std::fs::write(d.path().join("bin/acme"), b"#!/bin/sh\necho hi\n").unwrap();
            std::fs::set_permissions(
                d.path().join("bin/acme"),
                std::fs::Permissions::from_mode(0o700),
            )
            .unwrap();
            std::fs::write(d.path().join("icon.png"), b"png").unwrap();
            std::fs::set_permissions(
                d.path().join("icon.png"),
                std::fs::Permissions::from_mode(0o666),
            )
            .unwrap();
            let f = File::open(d.path().join("icon.png")).unwrap();
            at::set_time(&f, when);
            d
        };
        let (a, b) = (make(1_000), make(2_000_000_000));
        let pack = |d: &tempfile::TempDir| {
            pack_dir(
                d.path(),
                Vec::new(),
                PartKind::Programs,
                Times::Reproducible,
                &[],
            )
            .unwrap()
        };
        let (one, packed) = pack(&a);
        assert_eq!(one, pack(&b).0);
        let p = part(PartKind::Programs, &one, packed);
        let (out, got) = unpack(&one, &p);
        got.unwrap();
        let mode = |f: &str| std::fs::metadata(out.path().join(f)).unwrap().mode() & 0o7777;
        assert_eq!(
            (mode("bin"), mode("bin/acme"), mode("icon.png")),
            (0o555, 0o555, 0o444)
        );
        assert_eq!(
            std::fs::metadata(out.path().join("icon.png"))
                .unwrap()
                .mtime(),
            0
        );
        // The test's folder can only be removed if it can be written to.
        std::fs::set_permissions(
            out.path().join("bin"),
            std::fs::Permissions::from_mode(0o755),
        )
        .unwrap();
    }

    #[test]
    fn programs_are_plain_files_and_folders() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("real"), b"x").unwrap();
        symlink("real", d.path().join("link")).unwrap();
        let r = pack_dir(
            d.path(),
            Vec::new(),
            PartKind::Programs,
            Times::Reproducible,
            &[],
        );
        assert_eq!(r.unwrap_err().code, Code::NotPlain);
        // A link in a stranger's programs is also refused when it is unpacked.
        let (bytes, p) = raw(
            PartKind::Programs,
            &stream(&[entry(LINK, b"l", Some(b"/etc/passwd"))]),
            1,
            11,
        );
        assert_eq!(code(&bytes, &p), Code::NotPlain);
    }

    #[test]
    fn what_cannot_travel_is_left_out_and_counted() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("kept"), b"x").unwrap();
        let fifo = CString::new(d.path().join("pipe").as_os_str().as_bytes()).unwrap();
        #[allow(unsafe_code)] // There is no other way to make a pipe.
        // SAFETY: the path is a C string that outlives the call.
        let made = unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) };
        assert_eq!(made, 0);
        let (_, packed) =
            pack_dir(d.path(), Vec::new(), PartKind::Files, Times::Kept, &[]).unwrap();
        assert_eq!((packed.entries, packed.left_out), (1, 1));
        // Among a maker's programs, a pipe is an error.
        let r = pack_dir(
            d.path(),
            Vec::new(),
            PartKind::Programs,
            Times::Reproducible,
            &[],
        );
        assert_eq!(r.unwrap_err().code, Code::NotPlain);
    }

    #[test]
    fn a_path_that_climbs_out_is_refused() {
        for path in [
            &b"../x"[..],
            b"/etc/x",
            b"a/../../x",
            b"a//x",
            b"./x",
            b"a/.",
            b"a/",
        ] {
            let (bytes, p) = raw(
                PartKind::Files,
                &stream(&[entry(FILE, path, Some(b"x"))]),
                1,
                1,
            );
            let (dir, r) = unpack(&bytes, &p);
            assert_eq!(
                r.unwrap_err().code,
                Code::PathClimbs,
                "{:?}",
                String::from_utf8_lossy(path)
            );
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
        }
    }

    #[test]
    fn nothing_is_ever_written_through_a_link() {
        let outside = tempfile::tempdir().unwrap();
        let target = outside.path().to_str().unwrap().as_bytes().to_vec();
        // A link to a folder outside, and then a file "inside" that link.
        let (bytes, p) = raw(
            PartKind::Files,
            &stream(&[
                entry(LINK, b"out", Some(&target)),
                entry(FILE, b"out/planted", Some(b"x")),
            ]),
            2,
            target.len() as u64 + 1,
        );
        assert_eq!(code(&bytes, &p), Code::Twice);
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
        // A link to a file outside, and then a file of the same name, which must not be written
        // through the link.
        std::fs::write(outside.path().join("victim"), b"mine").unwrap();
        let victim = outside
            .path()
            .join("victim")
            .to_str()
            .unwrap()
            .as_bytes()
            .to_vec();
        let (bytes, p) = raw(
            PartKind::Files,
            &stream(&[
                entry(LINK, b"v", Some(&victim)),
                entry(FILE, b"v", Some(b"theirs")),
            ]),
            2,
            victim.len() as u64 + 6,
        );
        assert_eq!(code(&bytes, &p), Code::Twice);
        assert_eq!(
            std::fs::read(outside.path().join("victim")).unwrap(),
            b"mine"
        );
        // A link that is there already, where the part has a folder.
        let dir = tempfile::tempdir().unwrap();
        symlink(outside.path(), dir.path().join("docs")).unwrap();
        let (bytes, p) = raw(
            PartKind::Files,
            &stream(&[
                entry(FOLDER, b"docs", None),
                entry(FILE, b"docs/x", Some(b"x")),
            ]),
            2,
            1,
        );
        let r = unpack_into(
            &bytes[..],
            &p,
            dir.path(),
            Unpack {
                owner: None,
                over: false,
            },
        );
        assert_eq!(r.unwrap_err().code, Code::Twice);
        assert!(!outside.path().join("x").exists());
    }

    #[test]
    fn an_entry_is_there_once_inside_folders_that_came_before_it() {
        let twice = stream(&[entry(FILE, b"a", Some(b"1")), entry(FILE, b"a", Some(b"2"))]);
        let (bytes, p) = raw(PartKind::Files, &twice, 2, 2);
        assert_eq!(code(&bytes, &p), Code::Twice);
        let orphan = stream(&[entry(FILE, b"no/such/folder", Some(b"1"))]);
        let (bytes, p) = raw(PartKind::Files, &orphan, 1, 1);
        assert_eq!(code(&bytes, &p), Code::Twice);
        let through_file = stream(&[
            entry(FILE, b"a", Some(b"1")),
            entry(FILE, b"a/b", Some(b"2")),
        ]);
        let (bytes, p) = raw(PartKind::Files, &through_file, 2, 2);
        assert_eq!(code(&bytes, &p), Code::Twice);
        // Programs are only unpacked into an empty folder: one that exists is refused.
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("bin")).unwrap();
        let (bytes, p) = raw(
            PartKind::Programs,
            &stream(&[entry(FOLDER, b"bin", None)]),
            1,
            0,
        );
        assert_eq!(
            unpack_into(
                &bytes[..],
                &p,
                dir.path(),
                Unpack {
                    owner: None,
                    over: false
                }
            )
            .unwrap_err()
            .code,
            Code::Twice
        );
        // A Space's home already has folders of its own.
        let (bytes, p) = raw(
            PartKind::Files,
            &stream(&[
                entry(FOLDER, b"bin", None),
                entry(FILE, b"bin/x", Some(b"x")),
            ]),
            2,
            1,
        );
        unpack_into(
            &bytes[..],
            &p,
            dir.path(),
            Unpack {
                owner: None,
                over: false,
            },
        )
        .unwrap();
        assert!(dir.path().join("bin/x").exists());
    }

    #[test]
    fn a_part_holds_what_the_card_says_and_no_more() {
        let two = stream(&[
            entry(FILE, b"a", Some(b"12345")),
            entry(FILE, b"b", Some(b"1")),
        ]);
        // More entries than promised, more bytes than promised, and fewer of either.
        let (bytes, p) = raw(PartKind::Files, &two, 1, 6);
        assert_eq!(code(&bytes, &p), Code::TooMany);
        let (bytes, p) = raw(PartKind::Files, &two, 2, 5);
        assert_eq!(code(&bytes, &p), Code::TooMuch);
        let (bytes, p) = raw(PartKind::Files, &two, 3, 6);
        assert_eq!(code(&bytes, &p), Code::TooMany);
        let (bytes, p) = raw(PartKind::Files, &two, 2, 7);
        assert_eq!(code(&bytes, &p), Code::TooMany);
        // A file that claims to be larger than the rest of the stream.
        let mut lying = entry(FILE, b"a", None);
        lying.extend_from_slice(&1_000_000u64.to_le_bytes());
        lying.extend_from_slice(b"short");
        let (bytes, p) = raw(PartKind::Files, &stream(&[lying]), 1, 1_000_000);
        assert_eq!(code(&bytes, &p), Code::Packed);
        // Many more empty files than promised: reading stops at the first one too many.
        let mut many = MAGIC.to_vec();
        for i in 0..2000u32 {
            many.extend_from_slice(&entry(FILE, format!("f{i}").as_bytes(), Some(b"")));
        }
        many.push(END);
        let (bytes, p) = raw(PartKind::Files, &many, 1000, 0);
        let (dir, r) = unpack(&bytes, &p);
        assert_eq!(r.unwrap_err().code, Code::TooMany);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1000);
    }

    #[test]
    fn a_stream_built_to_exhaust_is_stopped_by_what_the_card_promises() {
        // A gigabyte of zeros deflates to a megabyte. Inflating it must stop at the number of bytes
        // that the card promises.
        let mut e = DeflateEncoder::new(Vec::new(), flate2::Compression::best());
        e.write_all(MAGIC).unwrap();
        let mut head = entry(FILE, b"zeros", None);
        head.extend_from_slice(&(1u64 << 30).to_le_bytes());
        e.write_all(&head).unwrap();
        let zeros = vec![0u8; 1 << 20];
        for _ in 0..1024 {
            e.write_all(&zeros).unwrap();
        }
        e.write_all(&[END]).unwrap();
        let bytes = e.finish().unwrap();
        assert!(bytes.len() < 2 << 20);
        let p = Part {
            kind: PartKind::Files,
            size: bytes.len() as u64,
            sha256: "0".repeat(64),
            entries: 1,
            bytes: 4096,
        };
        let (dir, r) = unpack(&bytes, &p);
        assert_eq!(r.unwrap_err().code, Code::TooMuch);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_stream_the_tool_would_not_write_is_refused() {
        let ok = stream(&[entry(FILE, b"a", Some(b"x"))]);
        let cases: Vec<(Vec<u8>, Code)> = vec![
            (b"SOFA2\n\0".to_vec(), Code::Packed),
            (b"SOF".to_vec(), Code::Packed),
            (ok[..ok.len() - 1].to_vec(), Code::Packed),
            (ok[..ok.len() - 3].to_vec(), Code::Packed),
            ([&ok[..], b"more"].concat(), Code::Packed),
            (stream(&[entry(9, b"a", Some(b"x"))]), Code::Packed),
            (stream(&[entry(FILE, b"", Some(b"x"))]), Code::TooDeep),
            (
                stream(&[entry(FILE, &[b'a'; 256], Some(b"x"))]),
                Code::TooDeep,
            ),
            (
                stream(&[entry(FILE, b"a\xff", Some(b"x"))]),
                Code::NameNotText,
            ),
            (
                stream(&[entry(FILE, b"a\x1b[2J", Some(b"x"))]),
                Code::NameNotText,
            ),
            (
                stream(&[entry(FILE, &["d"; 66].join("/").into_bytes(), Some(b"x"))]),
                Code::TooDeep,
            ),
        ];
        for (s, want) in cases {
            let (bytes, p) = raw(PartKind::Files, &s, 1, 1);
            assert_eq!(code(&bytes, &p), want);
        }
        // Bytes that are not deflate at all, and a stream that is cut short.
        let p = Part {
            kind: PartKind::Files,
            size: 4,
            sha256: "0".repeat(64),
            entries: 1,
            bytes: 1,
        };
        assert_eq!(code(b"\xff\xff\xff\xff", &p), Code::Packed);
        let (bytes, p) = raw(PartKind::Files, &ok, 1, 1);
        assert_eq!(code(&bytes[..bytes.len() - 2], &p), Code::Packed);
        // A mode with more in it than permissions (setuid).
        let mut su = entry(FILE, b"a", Some(b"x"));
        su[1..3].copy_from_slice(&0o4755u16.to_le_bytes());
        let (bytes, p) = raw(PartKind::Files, &stream(&[su]), 1, 1);
        assert_eq!(code(&bytes, &p), Code::Packed);
    }

    #[test]
    fn a_list_shows_what_a_part_holds_and_makes_nothing() {
        let (bytes, p) = made(PartKind::Files, |p| {
            p.folder(b"docs", 0o755, 0).unwrap();
            p.file(b"docs/a", 0o644, 0, 3, &mut &b"abc"[..]).unwrap();
            p.link(b"l", 0, b"docs/a").unwrap();
        });
        assert_eq!(
            list(&bytes[..], &p).unwrap(),
            vec![
                ('d', 0o755, 0, "docs".to_string()),
                ('f', 0o644, 3, "docs/a".to_string()),
                ('l', 0o777, 6, "l".to_string())
            ]
        );
    }

    #[test]
    fn a_changed_part_is_refused_or_holds_what_the_card_says() {
        let (good, p) = made(PartKind::Files, |p| {
            p.folder(b"d", 0o755, 0).unwrap();
            p.file(b"d/a", 0o644, 0, 5, &mut &b"hello"[..]).unwrap();
            p.link(b"l", 0, b"d/a").unwrap();
        });
        let mut inflated = Vec::new();
        DeflateDecoder::new(&good[..])
            .read_to_end(&mut inflated)
            .unwrap();
        let mut noise = Noise(0x2545_F491_4F6C_DD1Du64);
        let mut next = || noise.next();
        let (mut refused, mut whole) = (0, 0);
        for round in 0..3000 {
            // Change the stream before it is deflated (which gives a valid stream of wrong entries)
            // or after.
            let (bytes, part) = if round % 2 == 0 {
                let mut s = inflated.clone();
                for _ in 0..1 + next() % 3 {
                    let at = (next() % s.len() as u64) as usize;
                    s[at] = next() as u8;
                }
                let (b, _) = raw(PartKind::Files, &s, p.entries, p.bytes);
                (b, p.clone())
            } else {
                let mut b = good.clone();
                let at = (next() % b.len() as u64) as usize;
                b[at] ^= 1 << (next() % 8);
                (b, p.clone())
            };
            let top = tempfile::tempdir().unwrap();
            let into = top.path().join("space");
            std::fs::create_dir(&into).unwrap();
            let r = unpack_into(
                &bytes[..],
                &part,
                &into,
                Unpack {
                    owner: None,
                    over: false,
                },
            );
            // Nothing was made outside the folder that was given.
            let beside: Vec<_> = std::fs::read_dir(top.path()).unwrap().collect();
            assert_eq!(beside.len(), 1, "round {round}");
            // A changed stream may still unpack, with another time or another letter in a name. It
            // then holds exactly what the card says.
            match r {
                Ok(got) => {
                    assert_eq!((got.entries, got.bytes), (p.entries, p.bytes));
                    whole += 1;
                }
                Err(_) => refused += 1,
            }
        }
        assert!(
            refused > 1000 && whole > 0,
            "{refused} refused, {whole} not"
        );
    }
}
