// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Reads a project's folder on the Mac, to copy it into a Space whole.
//!
//! *Send to…* leaves out hidden files and links. A project needs them: without `.git` it is no
//! repository any more. So a project has a way of its own, from the Mac into one Space, and the user
//! is asked with what was counted here.
//!
//! The folder can change while it is read, and another program can put a link where a folder was. So
//! every folder is opened from the one it is in, and no link is followed.
//!
//! How it works:
//! 1. [`Project::look`] refuses the places that are no project ([`Refused`]), and lists what is in
//!    the folder. Folders that can be made again, such as `node_modules`, are left out if the
//!    project's own `.gitignore` names them and Git tracks nothing in them. What can't be carried is
//!    noted.
//! 2. The user is asked with these numbers. Their yes is a limit: the folder may be in use, so it is
//!    listed again when the copy begins, and may have grown only a little ([`Project::limits`]).
//! 3. [`Project::copy_into`] packs it into messages to the Space's agent (`copy.rs`).
//!
//! The files beside this one:
//! - `copy.rs`: opens what was listed and sends it.
//! - `git.rs`: what the project's Git files say.
//! - `places.rs`: which folders are no project.
//!
//! Where it fits:
//! - The question and the copy are in `crates/desktop-macos/src/projects.rs` and
//!   `crates/host/src/engine/projects.rs`.
//! - The Space's agent unpacks a project with `sealedoff_spacefile::archive`.

mod copy;
mod git;
mod places;

use crate::{EngineError, SpaceManager};
pub use copy::Landed;
use git::{Ignore, Tracked};
use sealedoff_policy::{Endpoint, Verdict};
use sealedoff_protocol::{
    one_spelling, project_link_ok, project_name_ok, MAX_PROJECT_BYTES as MAX_BYTES,
    MAX_PROJECT_DEPTH as MAX_DEPTH, MAX_PROJECT_ENTRIES as MAX_ENTRIES,
    MAX_PROJECT_PATH as MAX_PATH,
};
use sealedoff_spacefile::at::{self, Dir, Kind};
use std::collections::HashSet;
use std::ffi::CString;
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

/// Why a folder is not copied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    /// It is the home folder, a disk, a folder of the system or of keys, or holds one of these.
    Place,
    /// It is a second working folder of a repository that is somewhere else, or a submodule.
    Worktree,
    /// Its repository takes some of its content from another one on the Mac.
    Borrows,
    /// It has too many files, or too many folders inside each other.
    TooMany,
    TooLarge,
    /// There is more in it now than the user agreed to, or it went on changing while it was read.
    Changed,
    /// Git was at work in it all the time.
    GitBusy,
    /// This file of its repository could not be read. Without it the repository would be broken.
    GitUnreadable(String),
    /// The user stopped it.
    Stopped,
    /// It could not be read.
    Unreadable,
    /// The Space needs so many bytes more.
    NoRoom(u64),
    /// The Mac's disk, on which the Space's files are, needs so many bytes more.
    NoRoomMac(u64),
    /// The Space became full in the meantime.
    Full,
    /// The Space's agent is too old to take a project.
    Old,
    /// The Space ended, did not answer, or could not write it. The reason is for the log only.
    NotThere(String),
    /// All of it was sent, but the Space did not say what became of it.
    Unknown,
}

impl From<io::Error> for Refused {
    fn from(_: io::Error) -> Self {
        Refused::Unreadable
    }
}

/// A folder that can be made again, and is left out unless everything was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Again {
    /// Its path in the project.
    pub path: String,
    /// How many files are in it. It stops counting at [`MAX_ENTRIES`].
    pub files: u64,
    /// Whether it is of use in a Space, so that the user may want it. The others hold programs for the
    /// Mac.
    pub useful: bool,
}

/// What an entry of a project is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum What {
    Folder,
    File { size: u64 },
    Link { to: Vec<u8> },
}

/// One file, folder or link of a project.
#[derive(Debug, Clone)]
struct Entry {
    /// Its names on the Mac, from the project's folder down, with `/` between them.
    at: Vec<u8>,
    /// The same in the one spelling in which Git keeps names.
    path: String,
    what: What,
    mode: u32,
    time: i64,
    /// The part of a second in its time, and which file it is: enough to see that it was changed.
    mark: (i64, (u64, u64)),
}

/// What is in a project's folder at one moment.
#[derive(Debug, Default)]
pub struct Listing {
    entries: Vec<Entry>,
    /// How many files and links it has.
    pub files: u64,
    /// How many bytes its files and the targets of its links have.
    pub bytes: u64,
    /// The hidden files and folders at its top.
    pub hidden: Vec<String>,
    /// The files, at any depth, whose names say that they hold a password or a key.
    pub secrets: Vec<String>,
    /// The folders that can be made again.
    pub again: Vec<Again>,
    /// What can't be carried: links that lead out, what is no file, folders that can't be read.
    pub left_out: Vec<String>,
}

impl Listing {
    /// How many files, folders and links it has.
    pub fn entries(&self) -> u64 {
        self.entries.len() as u64
    }
}

/// A project's folder, and what was in it when the user was asked.
pub struct Project {
    dir: OwnedFd,
    /// The disk it is on.
    disk: u64,
    /// The folder's name.
    pub name: String,
    /// Whether the folders come too that can be made again and are of use in a Space.
    pub all: bool,
    pub list: Listing,
    /// Whether an address in its Git settings has a password or a token in it.
    pub address_has_a_password: bool,
}

impl Project {
    /// Looks at the folder `at`, which the user chose. `home` is their home folder and `own` the
    /// folder of SealedOff itself. With `all`, folders that can be made again come too, if they are of
    /// use in a Space. Reads no file but Git's own.
    pub fn look(
        at: &Path,
        home: &Path,
        own: &Path,
        all: bool,
        stop: &AtomicBool,
    ) -> Result<Self, Refused> {
        // The panel gives a folder's real path. Whatever is given, the place that counts is the one
        // the folder is really in.
        let real = at.canonicalize()?;
        if !places::allowed(&real, home, own) {
            return Err(Refused::Place);
        }
        let name = real.file_name().ok_or(Refused::Place)?;
        let name = sealedoff_protocol::plain_name(name.to_string_lossy().trim_start_matches('.'))
            .ok_or(Refused::Place)?;
        let dir: OwnedFd = File::open(&real)?.into();
        // The same question again about the folder that is open now, in case another was put there.
        let now = File::from(dir.try_clone()?).metadata()?;
        let then = std::fs::symlink_metadata(&real)?;
        if !now.is_dir() || (now.dev(), now.ino()) != (then.dev(), then.ino()) {
            return Err(Refused::Changed);
        }
        if is_worktree(dir.as_fd()) {
            return Err(Refused::Worktree);
        }
        if git::borrows(dir.as_fd()) {
            return Err(Refused::Borrows);
        }
        let address_has_a_password = git::address_has_a_password(dir.as_fd());
        let mut p = Project {
            dir,
            disk: now.dev(),
            name,
            all,
            list: Listing::default(),
            address_has_a_password,
        };
        p.list = p.list_now(&HashSet::new(), stop)?;
        Ok(p)
    }

    /// Lists what is in the folder now. The folders in `without` are left out whatever is said of them.
    fn list_now(&self, without: &HashSet<&str>, stop: &AtomicBool) -> Result<Listing, Refused> {
        let mut list = Listing::default();
        let mut look = Look {
            all: self.all,
            without,
            stop,
            disk: self.disk,
            ignores: Vec::new(),
            tracked: Vec::new(),
        };
        let (mut at, mut path) = (Vec::new(), String::new());
        list.folder(self.dir.as_fd(), &mut at, &mut path, 1, &mut look)?;
        Ok(list)
    }

    /// The most entries and bytes that a yes to this listing covers. A folder that is in use grows a
    /// little between the question and the copy, and the question says so.
    pub fn limits(&self) -> (u64, u64) {
        let (n, b) = (self.list.entries(), self.list.bytes);
        let more = |n: u64, least: u64, most: u64| (n + (n / 50).max(least)).min(most);
        (more(n, 50, MAX_ENTRIES), more(b, 16 << 20, MAX_BYTES))
    }
}

impl Listing {
    /// Lists what is in the open folder `dir`. `at` and `path` are its path on the Mac and in the
    /// project, and `depth` is how many names a path in it has.
    fn folder(
        &mut self,
        dir: Dir,
        at: &mut Vec<u8>,
        path: &mut String,
        depth: usize,
        look: &mut Look,
    ) -> Result<(), Refused> {
        // A folder with a repository of its own has an index of its own.
        let own = depth == 1 || at::look(dir, c".git").is_ok();
        if own {
            look.tracked.push((path.len(), Tracked::of(dir)));
        }
        look.ignores.push(Ignore::of(dir));
        let mut taken = HashSet::new();
        for raw in at::names_in(dir)? {
            if look.stop.load(Ordering::SeqCst) {
                return Err(Refused::Stopped);
            }
            let (was_at, was_path) = (at.len(), path.len());
            if was_at > 0 {
                at.push(b'/');
                path.push('/');
            }
            at.extend_from_slice(&raw);
            let name = carried(&raw).filter(|n| taken.insert(n.clone()));
            match &name {
                Some(n) => path.push_str(n),
                None => path.push_str(&sealedoff_protocol::shown(&no_control(&raw))),
            }
            if name.is_none() || path.len() > MAX_PATH {
                self.leave(path)?;
            } else {
                self.entry(dir, &raw, at, path, depth, look)?;
            }
            at.truncate(was_at);
            path.truncate(was_path);
        }
        look.ignores.pop();
        if own {
            look.tracked.pop();
        }
        Ok(())
    }

    /// Lists the entry `raw` of the open folder `dir`, and what is in it.
    fn entry(
        &mut self,
        dir: Dir,
        raw: &[u8],
        at: &mut Vec<u8>,
        path: &mut String,
        depth: usize,
        look: &mut Look,
    ) -> Result<(), Refused> {
        let cname = CString::new(raw).map_err(|_| Refused::Unreadable)?;
        let seen = match at::look(dir, &cname) {
            Ok(seen) => seen,
            // It was deleted since its folder was read.
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(_) => return self.unreadable(path),
        };
        let mut inside = None;
        let what = match seen.kind {
            // Another disk inside the folder is not the project's.
            Kind::Folder if seen.id.0 != look.disk => return self.leave(path),
            Kind::Folder => {
                let Ok(sub) = at::open_folder(dir, &cname) else {
                    return self.unreadable(path);
                };
                if look.made_again(raw, path) {
                    let mut files = 0;
                    count(sub.as_fd(), depth, look.stop, &mut files)?;
                    self.again.push(Again {
                        path: path.clone(),
                        files,
                        useful: git::useful(raw),
                    });
                    if !look.comes_too(raw, path) {
                        return Ok(());
                    }
                }
                inside = Some(sub);
                What::Folder
            }
            Kind::File => What::File { size: seen.size },
            Kind::Link => {
                let Ok(to) = at::read_link(dir, &cname, MAX_PATH) else {
                    return self.leave(path);
                };
                match link_inside(path, &to) {
                    Some(to) => What::Link { to },
                    None => return self.leave(path),
                }
            }
            Kind::Other => return self.leave(path),
        };
        if depth > MAX_DEPTH || self.entries.len() as u64 >= MAX_ENTRIES {
            return Err(Refused::TooMany);
        }
        self.bytes += match &what {
            What::Folder => 0,
            What::File { size } => *size,
            What::Link { to } => to.len() as u64,
        };
        if self.bytes > MAX_BYTES {
            return Err(Refused::TooLarge);
        }
        if depth == 1 && path.starts_with('.') {
            self.hidden.push(path.clone());
        }
        let name = path.rsplit('/').next().unwrap_or(path);
        if matches!(what, What::File { .. }) && git::may_hold_a_secret(name) {
            self.secrets.push(path.clone());
        }
        self.files += u64::from(what != What::Folder);
        self.entries.push(Entry {
            at: at.clone(),
            path: path.clone(),
            what,
            mode: seen.mode,
            time: seen.time,
            mark: (seen.nanos, seen.id),
        });
        if let Some(sub) = inside {
            self.folder(sub.as_fd(), at, path, depth + 1, look)?;
        }
        Ok(())
    }

    /// Notes that something is left out. The list has a limit like everything else.
    fn leave(&mut self, path: &str) -> Result<(), Refused> {
        if self.left_out.len() as u64 >= MAX_ENTRIES {
            return Err(Refused::TooMany);
        }
        self.left_out.push(path.to_string());
        Ok(())
    }

    /// Leaves out what can't be read. In a repository that is not possible: it would be broken.
    fn unreadable(&mut self, path: &str) -> Result<(), Refused> {
        match in_git(path) {
            Some(_) => Err(Refused::GitUnreadable(path.to_string())),
            None => self.leave(path),
        }
    }
}

/// Returns the path of the `.git` folder that `path` is in, or is.
fn in_git(path: &str) -> Option<&str> {
    let mut end = 0;
    for name in path.split('/') {
        end += name.len();
        if name == ".git" {
            return Some(&path[..end]);
        }
        end += 1;
    }
    None
}

/// What stays the same while a folder is looked through.
struct Look<'a> {
    all: bool,
    /// Paths of folders that are left out in any case.
    without: &'a HashSet<&'a str>,
    stop: &'a AtomicBool,
    disk: u64,
    /// The `.gitignore` of each folder from the top to the present one.
    ignores: Vec<Ignore>,
    /// The index of each repository that the present folder is in, with the length of its path.
    tracked: Vec<(usize, Tracked)>,
}

impl Look<'_> {
    /// Returns whether the folder at `path`, whose name is `raw`, can be made again: it is one of
    /// [`git::AGAIN`], the project says itself that Git leaves it out, and Git tracks nothing in it.
    fn made_again(&self, raw: &[u8], path: &str) -> bool {
        if self.without.contains(path) {
            return true;
        }
        let Some(name) = git::AGAIN.iter().find(|a| a.as_bytes() == raw) else {
            return false;
        };
        git::ignored(&self.ignores, name)
            && !self
                .tracked
                .last()
                .is_some_and(|(top, tracked)| tracked.has(path[*top..].trim_start_matches('/')))
    }

    /// Returns whether such a folder is copied all the same.
    fn comes_too(&self, raw: &[u8], path: &str) -> bool {
        self.all && git::useful(raw) && !self.without.contains(path)
    }
}

/// Counts the files below `dir`, up to [`MAX_ENTRIES`]. What can't be read is not counted.
fn count(dir: Dir, depth: usize, stop: &AtomicBool, files: &mut u64) -> Result<(), Refused> {
    for name in at::names_in(dir).unwrap_or_default() {
        if stop.load(Ordering::SeqCst) {
            return Err(Refused::Stopped);
        }
        if *files >= MAX_ENTRIES || depth > MAX_DEPTH {
            return Ok(());
        }
        let name = CString::new(name).map_err(|_| Refused::Unreadable)?;
        match at::look(dir, &name).map(|l| l.kind) {
            Ok(Kind::Folder) => {
                if let Ok(sub) = at::open_folder(dir, &name) {
                    count(sub.as_fd(), depth + 1, stop, files)?;
                }
            }
            Ok(_) => *files += 1,
            Err(_) => {}
        }
    }
    Ok(())
}

/// Returns the name under which `raw` is copied: the same one, in the spelling that Git uses. `None`
/// for a name that is no text, or has a character that is a control character or can't be seen.
fn carried(raw: &[u8]) -> Option<String> {
    let name = one_spelling(std::str::from_utf8(raw).ok()?);
    project_name_ok(&name).then_some(name)
}

/// Returns `raw` as text for the screen, on one line.
fn no_control(raw: &[u8]) -> String {
    let text = String::from_utf8_lossy(raw);
    text.chars()
        .map(|c| if c.is_control() { '\u{FFFD}' } else { c })
        .collect()
}

/// Returns where the link at `path` points, in the spelling of [`carried`], if it may be there.
fn link_inside(path: &str, to: &[u8]) -> Option<Vec<u8>> {
    let to = one_spelling(std::str::from_utf8(to).ok()?);
    project_link_ok(path, &to).then(|| to.into_bytes())
}

/// Returns whether the repository of the folder `dir` is somewhere else, as in a second working folder
/// that `git worktree` made, or in a submodule: its `.git` is a file that names the place. Without that
/// place the copy would be of no use.
fn is_worktree(dir: Dir) -> bool {
    at::look(dir, c".git").is_ok_and(|l| l.kind == Kind::File)
}

impl SpaceManager {
    /// Returns whether a project may come from the Mac into Space `id`, once the user said yes. Not
    /// into a Mac Space, a throwaway, a persona or a template's set-up, which would hand it on to every
    /// Space made from it; nor where the settings stop files on their way in.
    pub fn takes_project(&self, id: &str) -> bool {
        let to = Endpoint::Space(id.into());
        self.space(id)
            .is_some_and(|r| !r.is_mac() && !r.throwaway && !r.setup && !r.is_persona())
            && self.file_crossing(&Endpoint::Mac, &to).verdict != Verdict::Block
    }

    /// Returns how many bytes the Mac's disk lacks for a project of `bytes` bytes. A Space's disk takes
    /// its room there as it fills up, and the Space can't know how much is left.
    pub fn mac_lacks(&self, bytes: u64) -> Option<u64> {
        let room = self.mac_room()?;
        (bytes > room).then(|| bytes - room)
    }

    /// Notes in Activity that the user let a project into Space `id`: how many files and bytes, and no
    /// name. It is noted before the first byte goes, because the Space can read what came even if the
    /// copy does not end well.
    pub fn record_project(&self, id: &str, files: u64, bytes: u64) -> Result<(), EngineError> {
        let files = u32::try_from(files).unwrap_or(u32::MAX);
        let to = Endpoint::Space(id.into());
        self.note("feed.project", Endpoint::Mac, to, Some(files), Some(bytes))
    }

    /// Notes that this project was not kept there.
    pub fn record_project_ended(&self, id: &str) -> Result<(), EngineError> {
        let to = Endpoint::Space(id.into());
        self.note("feed.projectEnded", Endpoint::Mac, to, None, None)
    }
}

#[cfg(test)]
mod tests;
