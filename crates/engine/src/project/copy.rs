// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Copies a listed project into a Space.
//!
//! The folder may be in use: an editor saves, a server writes its log, Git fetches. A file outside
//! `.git` is sent as it is when its turn comes, and one that is gone by then is left out and named. A
//! repository has to fit together, so nothing in `.git` may change while it is read: if something does,
//! the copy begins again.
//!
//! How it works:
//! 1. [`Project::copy_into`] lists the folder again, and checks that the user's yes covers it.
//! 2. [`Project::send`] opens what was listed, one after the other, from the folder it is in, so that
//!    no link is followed. It passes everything to the packer.
//! 3. The packer's bytes go to the agent in messages. At the end the agent is told how much there was,
//!    and answers under which name the project is there.
//!
//! Where it fits:
//! - Called by `crates/desktop-macos/src/projects.rs`, and by the developer's command line.
//! - The other end is `crates/guest-agent/src/project.rs`.

use super::{in_git, link_inside, Entry, Listing, Project, Refused, What, MAX_PATH};
use crate::session::Session;
use sealedoff_protocol::{ProjectEnd, ABILITY_PROJECT, MAX_FILE_CHUNK};
use sealedoff_spacefile::archive::Packer;
use sealedoff_spacefile::at::{self, Dir, Kind};
use std::collections::HashSet;
use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicBool, Ordering};

/// How often a copy is begun if the folder changes while it is read.
const TRIES: usize = 3;
/// A file up to this size is read whole before it is sent, so that its size is right even if it changes
/// meanwhile.
const WHOLE: u64 = 8 << 20;

/// A project that is in a Space now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Landed {
    /// The name of its folder there.
    pub name: String,
    /// What could not be copied because it was gone or could not be read when its turn came.
    pub left_out: Vec<String>,
}

/// An entry with its bytes, on its way to the packer.
pub(super) enum Given<'a> {
    Folder,
    File { size: u64, bytes: &'a mut dyn Read },
    Link { to: &'a [u8] },
}

/// Why one try did not end well.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Miss {
    /// Something changed while it was read. If that goes on, this is the reason.
    Again(Refused),
    Over(Refused),
}

impl From<Refused> for Miss {
    fn from(why: Refused) -> Self {
        Miss::Over(why)
    }
}

/// Takes each entry: its path, its mode, its time, and what it is.
type Give<'a> = dyn FnMut(&str, u32, i64, Given) -> Result<(), Miss> + 'a;

impl Project {
    /// Copies the project into the Space to which `connect` opens connections, and returns what became
    /// of it. `tell` is told how many bytes have gone.
    ///
    /// Each try has a connection of its own. When it fails, that connection is closed, and the agent
    /// deletes what came.
    pub fn copy_into(
        &self,
        connect: &mut dyn FnMut() -> Result<Session, Refused>,
        stop: &AtomicBool,
        tell: &mut dyn FnMut(u64),
    ) -> Result<Landed, Refused> {
        let mut why = Refused::Changed;
        for _ in 0..TRIES {
            tell(0);
            match self.try_once(&mut connect()?, stop, tell) {
                Ok(landed) => return Ok(landed),
                Err(Miss::Over(why)) => return Err(why),
                Err(Miss::Again(because)) => why = because,
            }
        }
        Err(why)
    }

    /// Lists the folder as it is now, if the user's yes covers that: the same folders are left out, it
    /// has not grown past the limits, and no file with a secret has come that was not named.
    pub(super) fn agreed_list(&self, stop: &AtomicBool) -> Result<Listing, Refused> {
        let left = self.list.again.iter().filter(|a| !(self.all && a.useful));
        let without: HashSet<&str> = left.map(|a| a.path.as_str()).collect();
        let now = self.list_now(&without, stop)?;
        let (entries, bytes) = self.limits();
        let known: HashSet<&String> = self.list.secrets.iter().collect();
        if now.entries() > entries
            || now.bytes > bytes
            || now.secrets.iter().any(|s| !known.contains(s))
        {
            return Err(Refused::Changed);
        }
        Ok(now)
    }

    fn try_once(
        &self,
        session: &mut Session,
        stop: &AtomicBool,
        tell: &mut dyn FnMut(u64),
    ) -> Result<Landed, Miss> {
        let lost = |e: &dyn std::fmt::Display| Refused::NotThere(e.to_string());
        if !session.can(ABILITY_PROJECT).map_err(|e| lost(&e))? {
            return Err(Refused::Old.into());
        }
        let list = self.agreed_list(stop)?;
        let free = session.room().map_err(|e| lost(&e))?;
        if list.bytes > free {
            return Err(Refused::NoRoom(list.bytes - free).into());
        }
        let (entries, bytes) = self.limits();
        session
            .project_start(&self.name, entries, bytes)
            .map_err(|e| lost(&e))?;
        let to = ToSpace {
            session: &mut *session,
            waits: Vec::new(),
        };
        let mut out = Packer::for_project(to).map_err(|e| lost(&e))?;
        let mut done = 0;
        let left_out = self.send(&list, stop, &mut |path, mode, time, given| {
            let path = path.as_bytes();
            match given {
                Given::Folder => out.folder(path, mode, time),
                Given::Link { to } => out.link(path, time, to),
                Given::File { size, bytes } => {
                    let mut from = Watched {
                        from: bytes,
                        stop,
                        done: &mut done,
                        tell: &mut *tell,
                        failed: false,
                    };
                    let put = out.file(path, mode, time, size, &mut from);
                    // It became shorter, or could not be read to its end.
                    let short = put
                        .as_ref()
                        .is_err_and(|e| from.failed || e.kind() == io::ErrorKind::UnexpectedEof);
                    if stop.load(Ordering::SeqCst) {
                        return Err(Refused::Stopped.into());
                    }
                    if short {
                        return Err(Miss::Again(Refused::Changed));
                    }
                    put
                }
            }
            .map_err(|e| lost(&e).into())
        })?;
        let (mut out, sent) = out.finish().map_err(|e| lost(&e))?;
        out.flush().map_err(|e| lost(&e))?;
        match session.project_end(sent.entries, sent.bytes) {
            Ok(ProjectEnd::There { name }) => Ok(Landed { name, left_out }),
            Ok(ProjectEnd::NoRoom) => Err(Refused::Full.into()),
            Ok(ProjectEnd::Failed) => Err(Refused::NotThere("the Space refused it".into()).into()),
            Err(_) => Err(Refused::Unknown.into()),
        }
    }

    /// Opens everything in `list` and passes it to `give`. Returns the paths of what was gone or could
    /// not be read when its turn came.
    pub(super) fn send(
        &self,
        list: &Listing,
        stop: &AtomicBool,
        give: &mut Give,
    ) -> Result<Vec<String>, Miss> {
        let (most_entries, most_bytes) = self.limits();
        let (mut entries, mut bytes) = (0u64, 0u64);
        let mut left_out: Vec<String> = Vec::new();
        // The folders that are open on the way to the present entry, with their paths.
        let mut open: Vec<(&[u8], OwnedFd)> = Vec::new();
        // The repository that is being copied: the path of its `.git`, and its first entry.
        let mut git: Option<(&str, usize)> = None;
        for (i, e) in list.entries.iter().enumerate() {
            if stop.load(Ordering::SeqCst) {
                return Err(Refused::Stopped.into());
            }
            let now = in_git(&e.path);
            if git.map(|(g, _)| g) != now {
                let before = std::mem::replace(&mut git, now.map(|g| (g, i)));
                self.held_still(list, before, i)?;
            }
            let (inside, name) = match e.at.iter().rposition(|b| *b == b'/') {
                Some(i) => (&e.at[..i], &e.at[i + 1..]),
                None => (&e.at[..0], &e.at[..]),
            };
            while open.last().is_some_and(|(p, _)| *p != inside) {
                open.pop();
            }
            let dir = match open.last() {
                Some((_, fd)) => fd.as_fd(),
                None if inside.is_empty() => self.dir.as_fd(),
                // Its folder was left out.
                None => continue,
            };
            let cname = CString::new(name).map_err(|_| Refused::Changed)?;
            let mut buffer = Vec::new();
            let opened = self.open(dir, &cname, e, &mut buffer);
            let (size, given) = match (opened, now) {
                (Ok(o), _) => o,
                // A repository must be whole.
                (Err(Gone::Changed), Some(_)) => return Err(Miss::Again(Refused::GitBusy)),
                (Err(Gone::Unreadable), Some(_)) => {
                    return Err(Refused::GitUnreadable(e.path.clone()).into())
                }
                (Err(_), None) => {
                    left_out.push(e.path.clone());
                    continue;
                }
            };
            entries += 1;
            bytes += size;
            if entries > most_entries || bytes > most_bytes {
                return Err(Refused::Changed.into());
            }
            match given {
                Opened::Folder(fd) => {
                    give(&e.path, e.mode, e.time, Given::Folder)?;
                    open.push((&e.at, fd));
                }
                Opened::Link(to) => give(&e.path, e.mode, e.time, Given::Link { to: &to })?,
                Opened::File(mode, time, mut from) => {
                    let bytes = &mut *from;
                    give(&e.path, mode, time, Given::File { size, bytes })?;
                }
            }
        }
        self.held_still(list, git, list.entries.len())?;
        Ok(left_out)
    }

    /// Opens the entry `e`, called `name` in the open folder `dir`, as it is now. Returns how many bytes
    /// it counts for. A small file is read into `buffer`.
    fn open<'b>(
        &self,
        dir: Dir,
        name: &std::ffi::CStr,
        e: &Entry,
        buffer: &'b mut Vec<u8>,
    ) -> Result<(u64, Opened<'b>), Gone> {
        match &e.what {
            What::Folder => {
                let fd = at::open_folder(dir, name)?;
                match File::from(fd.try_clone()?).metadata()?.dev() == self.disk {
                    true => Ok((0, Opened::Folder(fd))),
                    false => Err(Gone::Changed),
                }
            }
            What::Link { .. } => {
                let to = at::read_link(dir, name, MAX_PATH)?;
                let to = link_inside(&e.path, &to).ok_or(Gone::Changed)?;
                Ok((to.len() as u64, Opened::Link(to)))
            }
            What::File { size: listed } => {
                let f = at::open_file(dir, name)?;
                let m = f.metadata()?;
                if !m.is_file() || (in_git(&e.path).is_some() && m.len() != *listed) {
                    return Err(Gone::Changed);
                }
                let (mode, time) = (m.mode() & 0o777, m.mtime());
                if m.len() <= WHOLE {
                    f.take(WHOLE).read_to_end(buffer)?;
                    let size = buffer.len() as u64;
                    return Ok((size, Opened::File(mode, time, Box::new(&buffer[..]))));
                }
                // One that grows now is read only as far as it is said to go.
                let from = Box::new(f.take(m.len()));
                Ok((m.len(), Opened::File(mode, time, from)))
            }
        }
    }

    /// Checks that the repository `git`, whose entries in `list` end before `end`, is still as it was
    /// listed: the same files, of the same size and time.
    fn held_still(
        &self,
        list: &Listing,
        git: Option<(&str, usize)>,
        end: usize,
    ) -> Result<(), Miss> {
        let Some((_, first)) = git else { return Ok(()) };
        let was = &list.entries[first..end];
        let still = (|| -> Option<bool> {
            let mut open: Vec<(&[u8], OwnedFd)> = Vec::new();
            let top = was.first()?;
            // Open the folder that `.git` is in, then look at each entry from there.
            let mut above = self.dir.try_clone().ok()?;
            let way: Vec<&[u8]> = top.at.split(|b| *b == b'/').collect();
            for n in &way[..way.len() - 1] {
                above = at::open_folder(above.as_fd(), &CString::new(*n).ok()?).ok()?;
            }
            for e in was {
                let (inside, name) = match e.at.iter().rposition(|b| *b == b'/') {
                    Some(i) => (&e.at[..i], &e.at[i + 1..]),
                    None => (&e.at[..0], &e.at[..]),
                };
                while open.last().is_some_and(|(p, _)| *p != inside) {
                    open.pop();
                }
                let dir = open.last().map_or(&above, |(_, fd)| fd).as_fd();
                let name = CString::new(name).ok()?;
                let l = at::look(dir, &name).ok()?;
                let same = match (&e.what, l.kind) {
                    (What::File { size }, Kind::File) => *size == l.size,
                    (What::Folder, Kind::Folder) | (What::Link { .. }, Kind::Link) => true,
                    _ => false,
                };
                if !same || (e.time, e.mark) != (l.time, (l.nanos, l.id)) {
                    return Some(false);
                }
                if e.what == What::Folder {
                    open.push((&e.at, at::open_folder(dir, &name).ok()?));
                }
            }
            // What came or went would have changed the time of its folder.
            Some(true)
        })();
        match still {
            Some(true) => Ok(()),
            _ => Err(Miss::Again(Refused::GitBusy)),
        }
    }
}

/// What was opened for an entry. A file has its mode and time as they are now.
enum Opened<'a> {
    Folder(OwnedFd),
    Link(Vec<u8>),
    File(u32, i64, Box<dyn Read + 'a>),
}

/// Why an entry could not be opened as what it was.
enum Gone {
    /// It is gone, or something else now.
    Changed,
    Unreadable,
}

impl From<io::Error> for Gone {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::PermissionDenied => Gone::Unreadable,
            _ => Gone::Changed,
        }
    }
}

/// Passes what the packer writes on to the Space, in messages.
struct ToSpace<'a> {
    session: &'a mut Session,
    waits: Vec<u8>,
}

impl ToSpace<'_> {
    fn pass_on(&mut self) -> io::Result<()> {
        if !self.waits.is_empty() {
            let sent = self.session.project_bytes(&self.waits);
            sent.map_err(io::Error::other)?;
            self.waits.clear();
        }
        Ok(())
    }
}

impl Write for ToSpace<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = buf.len().min(MAX_FILE_CHUNK - self.waits.len());
        self.waits.extend_from_slice(&buf[..n]);
        if self.waits.len() == MAX_FILE_CHUNK {
            self.pass_on()?;
        }
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.pass_on()
    }
}

/// A file's bytes on their way. It tells how far the copy is, ends when it is stopped, and remembers
/// whether it was the file on the Mac that failed.
struct Watched<'a> {
    from: &'a mut dyn Read,
    stop: &'a AtomicBool,
    done: &'a mut u64,
    tell: &'a mut dyn FnMut(u64),
    failed: bool,
}

impl Read for Watched<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.stop.load(Ordering::SeqCst) {
            return Err(io::Error::other("stopped"));
        }
        let n = self.from.read(buf).inspect_err(|_| self.failed = true)?;
        *self.done += n as u64;
        (self.tell)(*self.done);
        Ok(n)
    }
}
