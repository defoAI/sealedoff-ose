// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Decides about files that are sent between Spaces and the Mac, and reads and writes the Mac's
//! side of a send.
//!
//! The engine does not read a Space's disk: a Space's files leave and arrive through its agent.
//! Only the Mac's own files are handled here.
//!
//! How it works:
//! - [`SpaceManager::file_crossing`] decides with the same policy as a paste: the settings of the
//!   Space the files leave, and those of the Space they enter. The Mac is a side without settings.
//!   An *Always allow* rule replaces a question, but does not lift a block.
//! - [`SpaceManager::record_files`] notes a send in the activity feed: a count and the total size,
//!   not the names.
//! - [`mac_entries`] lists the files and folders of the Mac that are to be sent.
//! - [`MacSink`] writes a send into a folder of the Mac. Everything goes into a hidden folder first
//!   and is renamed into place at the end, so that a send that stops half way leaves nothing
//!   behind. A name that is taken gets a number.
//!
//! Where it fits:
//! - `crates/desktop-macos/src/sends` runs a send and calls all of this.
//! - How names are cleaned and numbered is in `crates/protocol`; copied text is in `crossings.rs`.

#![deny(clippy::undocumented_unsafe_blocks)]

use crate::{EngineError, SpaceManager};
use sealedoff_policy::{Decision, Endpoint, Kind};
use sealedoff_protocol::{
    plain_name, Landing, SendEntry, Siblings, MAX_FILE_TIME, MAX_SEND_DEPTH, MAX_SEND_ENTRIES,
};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

/// What a finished send was, for its feed line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sent {
    Copied,
    Moved,
    /// The settings of one side block it.
    Refused,
}

impl SpaceManager {
    /// Decides whether files may go from `from` to `to`: at once, after a question, or not at all.
    pub fn file_crossing(&self, from: &Endpoint, to: &Endpoint) -> Decision {
        let settings = |e: &Endpoint| match e {
            Endpoint::Mac => None,
            Endpoint::Space(id) => self.space(id).map(|r| r.settings()),
        };
        let (a, b) = (settings(from), settings(to));
        sealedoff_policy::crossing(
            Kind::File,
            (from, a.as_ref()),
            (to, b.as_ref()),
            &self.rules,
        )
    }

    /// Notes a send in the activity feed: how many files and their total size, but not their names.
    /// Nothing is noted when a throwaway is on either side. `asked` says that the user was asked,
    /// so that the line can offer *Always allow*.
    pub fn record_files(
        &self,
        sent: Sent,
        asked: bool,
        from: &Endpoint,
        to: &Endpoint,
        files: u32,
        bytes: u64,
    ) -> Result<(), EngineError> {
        if self.unrecorded(from, to) {
            return Ok(());
        }
        let key = match (sent, asked) {
            (Sent::Copied, false) => "feed.files.copied",
            (Sent::Copied, true) => "feed.files.copiedAsked",
            (Sent::Moved, false) => "feed.files.moved",
            (Sent::Moved, true) => "feed.files.movedAsked",
            (Sent::Refused, _) => "feed.files.refused",
        };
        self.note(key, from.clone(), to.clone(), Some(files), Some(bytes))
    }

    /// Adds the rule *Always allow* for files from `from` to `to`. It replaces a question; a block
    /// stays.
    pub fn always_allow_files(&mut self, from: Endpoint, to: Endpoint) -> Result<(), EngineError> {
        self.always_allow(Kind::File, from, to)
    }
}

/// Returns `name` in `dir`, or the first free "name 2.ext", "name 3.ext" and so on. The number goes
/// before a file's last extension, and at the end for a folder or a name without an extension. The
/// Mac's disks treat two spellings of a name as the same, and so does this check.
fn numbered(dir: &Path, name: &str, folder: bool) -> PathBuf {
    let first = dir.join(name);
    if fs::symlink_metadata(&first).is_err() {
        return first;
    }
    (2..)
        .map(|n| dir.join(sealedoff_protocol::numbered(name, n, folder)))
        .find(|p| fs::symlink_metadata(p).is_err())
        .expect("a free name")
}

/// A send into a folder of the Mac. Entries are written into a hidden folder there and renamed into
/// place by [`MacSink::commit`]. Dropping it without a commit deletes what was written.
pub struct MacSink {
    /// The folder of the Mac that the send goes to.
    dir: PathBuf,
    /// The hidden folder.
    staging: PathBuf,
    /// The file whose bytes are arriving: open, its path, and when it was last changed.
    current: Option<(fs::File, PathBuf, u64)>,
    /// The names of the entries that are not inside a sent folder.
    top: Vec<String>,
    /// Gives each name the spelling it gets on the Mac.
    landing: Landing,
    /// The folders made, and when each was last changed. Their times are set at the end, because
    /// every file written into a folder changes them.
    folders: Vec<(PathBuf, u64)>,
    /// Whether everything is in place, so that dropping this deletes nothing.
    done: bool,
    /// How many bytes were written since the free space was last checked, and how to check it.
    unchecked: u64,
    /// Returns how many bytes are free on a disk. Tests set their own.
    free: fn(&Path) -> Option<u64>,
}

/// How many bytes a send must leave free on the Mac's disk. This is checked while it writes,
/// because a check before the send can't know what else fills the disk meanwhile.
pub const MAC_RESERVE: u64 = 16 << 20;

/// After how many written bytes the free space is checked again.
const ROOM_CHECK_EVERY: u64 = 8 << 20;

impl MacSink {
    /// Starts a send into `dir`, which is made if it is missing. `tag` keeps two sends apart.
    pub fn start(dir: &Path, tag: u64) -> std::io::Result<Self> {
        Self::start_with_free(dir, tag, crate::free_bytes)
    }

    /// Starts a send as [`Self::start`] does, reading the free space with `free`.
    fn start_with_free(
        dir: &Path,
        tag: u64,
        free: fn(&Path) -> Option<u64>,
    ) -> std::io::Result<Self> {
        fs::create_dir_all(dir)?;
        let staging = dir.join(format!(".sealedoff-incoming-{tag}"));
        let _ = fs::remove_dir_all(&staging);
        fs::create_dir(&staging)?;
        Ok(Self {
            dir: dir.to_path_buf(),
            staging,
            current: None,
            top: Vec::new(),
            landing: Landing::on_the_mac(),
            folders: Vec::new(),
            done: false,
            unchecked: 0,
            free,
        })
    }

    /// Returns where in the hidden folder the entry `path` goes. Fails for a path that is not
    /// plain, or whose folder was not sent.
    fn place(&mut self, path: &[String], folder: bool) -> std::io::Result<PathBuf> {
        if !sealedoff_protocol::send_path_ok(path) {
            return Err(std::io::Error::other("not a plain path"));
        }
        let path = self
            .landing
            .of(path, folder)
            .ok_or_else(|| std::io::Error::other("its folder was not sent"))?;
        if path.len() == 1 && !self.top.contains(&path[0]) {
            self.top.push(path[0].clone());
        }
        Ok(path.iter().fold(self.staging.clone(), |p, n| p.join(n)))
    }

    /// Begins the next entry: a folder, which is made at once, or a file whose bytes follow in
    /// [`Self::data`].
    pub fn entry(&mut self, path: &[String], folder: bool, modified: u64) -> std::io::Result<()> {
        self.close_file()?;
        let at = self.place(path, folder)?;
        if folder {
            fs::create_dir(&at)?;
            quarantine(&at);
            self.folders.push((at, modified));
        } else {
            use std::os::unix::fs::OpenOptionsExt;
            let f = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o644)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&at)?;
            self.current = Some((f, at, modified));
        }
        Ok(())
    }

    /// Writes bytes to the current file. Fails when the disk is nearly full.
    pub fn data(&mut self, data: &[u8]) -> std::io::Result<()> {
        self.unchecked += data.len() as u64;
        if self.unchecked >= ROOM_CHECK_EVERY {
            self.unchecked = 0;
            if (self.free)(&self.dir).is_some_and(|f| f < MAC_RESERVE + data.len() as u64) {
                return Err(std::io::Error::other("no room on the Mac"));
            }
        }
        match &mut self.current {
            Some((f, _, _)) => f.write_all(data),
            None => Err(std::io::Error::other("no file is open")),
        }
    }

    /// Finishes the current file: writes it to the disk, sets its time, and marks it as a download.
    fn close_file(&mut self) -> std::io::Result<()> {
        if let Some((f, path, modified)) = self.current.take() {
            f.sync_all()?;
            drop(f);
            set_modified(&path, modified);
            quarantine(&path);
        }
        Ok(())
    }

    /// Moves everything into place, once all of it has arrived. Returns the names that the
    /// top-level entries got.
    pub fn commit(mut self) -> std::io::Result<Vec<String>> {
        self.close_file()?;
        for (p, m) in self.folders.iter().rev() {
            set_modified(p, *m);
        }
        // Move the top-level entries into place, one after another.
        let mut names = Vec::new();
        let mut placed: Vec<(PathBuf, PathBuf)> = Vec::new();
        for name in self.top.clone() {
            let from = self.staging.join(&name);
            match place_new(&from, &self.dir, &name) {
                Ok(to) => {
                    names.push(
                        to.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or(name),
                    );
                    placed.push((to, from));
                }
                Err(e) => {
                    // The send must arrive whole or not at all. What was already moved goes back,
                    // and is deleted with the hidden folder when this sink is dropped.
                    for (to, from) in placed.into_iter().rev() {
                        let _ = fs::rename(&to, &from);
                    }
                    return Err(e);
                }
            }
        }
        let _ = fs::remove_dir_all(&self.staging);
        self.done = true;
        Ok(names)
    }
}

/// Moves `from` into `dir` as `name`, or under the first free numbered name (see [`numbered`]).
/// Nothing is replaced: the rename itself refuses a taken name, so if another program makes the
/// same name meanwhile, the next number is tried.
fn place_new(from: &Path, dir: &Path, name: &str) -> std::io::Result<PathBuf> {
    let folder = from.is_dir();
    for _ in 0..1000 {
        let to = numbered(dir, name, folder);
        match rename_new(from, &to) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            r => return r.map(|()| to),
        }
    }
    Err(std::io::Error::other("no free name"))
}

/// Renames `from` to `to`, and fails with `AlreadyExists` instead of replacing `to`.
pub(crate) fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
    match rename_excl(from, to) {
        // Some disks (FAT, exFAT, some network shares) have no such rename.
        Err(e)
            if matches!(
                e.raw_os_error(),
                Some(libc::ENOTSUP | libc::EINVAL | libc::ENOSYS)
            ) =>
        {
            rename_over_own(from, to)
        }
        done => done,
    }
}

/// Does the same on any disk: it first makes `to`, which fails if it exists, and then replaces only
/// what it made itself. If another program fills `to` in between, what that program wrote is lost.
fn rename_over_own(from: &Path, to: &Path) -> std::io::Result<()> {
    let folder = from.is_dir();
    match folder {
        true => fs::create_dir(to)?,
        false => drop(fs::File::create_new(to)?),
    }
    fs::rename(from, to).inspect_err(|_| {
        let _ = match folder {
            true => fs::remove_dir(to),
            false => fs::remove_file(to),
        };
    })
}

/// Asks the operating system for a rename that refuses to replace `to`.
fn rename_excl(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c =
        |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes()).map_err(std::io::Error::other);
    let (f, t) = (c(from)?, c(to)?);
    #[cfg(target_vendor = "apple")]
    // SAFETY: both are C strings that live until the call returns.
    let rc = unsafe { libc::renamex_np(f.as_ptr(), t.as_ptr(), libc::RENAME_EXCL) };
    #[cfg(target_os = "linux")]
    // SAFETY: both are C strings that live until the call returns.
    let rc = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            f.as_ptr(),
            libc::AT_FDCWD,
            t.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
    let rc = {
        if fs::symlink_metadata(to).is_ok() {
            return Err(std::io::ErrorKind::AlreadyExists.into());
        }
        // SAFETY: both are C strings that live until the call returns.
        unsafe { libc::rename(f.as_ptr(), t.as_ptr()) }
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

impl Drop for MacSink {
    fn drop(&mut self) {
        if !self.done {
            self.current = None;
            let _ = fs::remove_dir_all(&self.staging);
        }
    }
}

/// Marks a file or folder from a Space the way macOS marks a download. Gatekeeper then asks before
/// an app, script or `.terminal` file from it first runs, and Finder says where it came from. A
/// disk that stores no extended attributes stores no mark either.
#[cfg(target_os = "macos")]
pub fn quarantine(path: &Path) {
    use std::os::unix::ffi::OsStrExt;
    let Ok(p) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return;
    };
    // The format that browsers write: flags, time in hexadecimal, program, event id.
    let value = format!("0083;{:08x};SealedOff;", crate::now());
    // The result is ignored, because a file without the mark is still a sent file.
    // SAFETY: the path and the attribute's name are C strings and `value` is `value.len()` bytes;
    // all live until the call returns, which copies them.
    unsafe {
        libc::setxattr(
            p.as_ptr(),
            c"com.apple.quarantine".as_ptr(),
            value.as_ptr() as *const libc::c_void,
            value.len(),
            0,
            libc::XATTR_NOFOLLOW,
        );
    }
}

/// Does nothing: only macOS has such a mark.
#[cfg(not(target_os = "macos"))]
pub fn quarantine(_path: &Path) {}

/// Sets when a file or folder was last changed. 0 leaves its time as it is.
fn set_modified(path: &Path, secs: u64) {
    if secs == 0 {
        return;
    }
    // A date that is out of range is left out. The plain addition would panic, which ends the app
    // and every Space with it.
    let Some(t) = std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(secs)) else {
        return;
    };
    if let Ok(f) = fs::File::options()
        .write(true)
        .open(path)
        .or_else(|_| fs::File::open(path))
    {
        let _ = f.set_modified(t);
    }
}

/// The hidden file in which Finder keeps a folder's own icon. The user did not put it there, so it
/// is not sent.
const FOLDER_ICON: &str = "Icon\r";

/// Lists the files and folders of the Mac to send. Each selected path is a top-level entry, and a
/// folder comes before its contents. Links and special files are left out; depth and number are
/// limited. Names are cleaned: one spelling, and no invisible characters. Each entry comes with the
/// path of its bytes on the Mac.
pub fn mac_entries(paths: &[PathBuf]) -> Result<Vec<(SendEntry, PathBuf)>, EngineError> {
    /// Adds the file or folder `at` to `out`, and then everything inside it. `rel` is its path
    /// within the send.
    fn walk(
        at: &Path,
        rel: &mut Vec<String>,
        out: &mut Vec<(SendEntry, PathBuf)>,
    ) -> Result<(), EngineError> {
        let meta = fs::symlink_metadata(at)?;
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs().min(MAX_FILE_TIME))
            .unwrap_or(0);
        if out.len() >= MAX_SEND_ENTRIES || rel.len() > MAX_SEND_DEPTH {
            return Err(EngineError::TooMany("files to send at once"));
        }
        // A folder comes before everything in it.
        if meta.is_dir() {
            out.push((
                SendEntry {
                    path: rel.clone(),
                    folder: true,
                    bytes: 0,
                    modified,
                },
                at.to_path_buf(),
            ));
            let mut names: Vec<_> = fs::read_dir(at)?
                .flatten()
                .map(|e| e.file_name())
                .filter(|n| n != FOLDER_ICON)
                .collect();
            names.sort();
            let mut given = Siblings::default();
            for raw in names {
                let Some(n) = plain_name(&raw.to_string_lossy()) else {
                    continue;
                };
                let at = at.join(&raw);
                rel.push(given.give(n, at.is_dir()));
                walk(&at, rel, out)?;
                rel.pop();
            }
        } else if meta.is_file() {
            out.push((
                SendEntry {
                    path: rel.clone(),
                    folder: false,
                    bytes: meta.len(),
                    modified,
                },
                at.to_path_buf(),
            ));
        }
        // Anything else is a link, a device, a pipe or a socket, and is left out.
        Ok(())
    }
    let mut out = Vec::new();
    let mut given = Siblings::default();
    for p in paths {
        let raw = p.file_name().unwrap_or_default().to_string_lossy();
        let Some(name) = plain_name(&raw) else {
            return Err(EngineError::NotSendable(raw.into_owned()));
        };
        let mut rel = vec![given.give(name, p.is_dir())];
        walk(p, &mut rel, &mut out)?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_date_no_clock_can_hold_is_left_out() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("a.txt");
        fs::write(&f, b"x").unwrap();
        let before = fs::metadata(&f).unwrap().modified().unwrap();
        set_modified(&f, u64::MAX);
        assert_eq!(fs::metadata(&f).unwrap().modified().unwrap(), before);
        set_modified(&f, 1_000_000_000);
        assert_ne!(fs::metadata(&f).unwrap().modified().unwrap(), before);
    }

    #[test]
    fn placing_never_replaces_a_file_that_appeared_meanwhile() {
        // Another program makes the name between the check and the rename.
        let d = tempfile::tempdir().unwrap();
        let (from, theirs) = (d.path().join("ours"), d.path().join("report.pdf"));
        fs::write(&from, b"ours").unwrap();
        fs::write(&theirs, b"theirs").unwrap();
        for rename in [rename_excl, rename_over_own, rename_new] {
            assert_eq!(
                rename(&from, &theirs).unwrap_err().kind(),
                std::io::ErrorKind::AlreadyExists
            );
        }
        let to = place_new(&from, d.path(), "report.pdf").unwrap();
        assert_eq!(to, d.path().join("report 2.pdf"));
        assert_eq!(fs::read(&theirs).unwrap(), b"theirs");
        assert_eq!(fs::read(&to).unwrap(), b"ours");
    }

    /// On a disk without an exclusive rename, files and folders arrive whole all the same.
    #[test]
    fn placing_needs_no_exclusive_rename() {
        let d = tempfile::tempdir().unwrap();
        let (file, folder) = (d.path().join("a"), d.path().join("b"));
        fs::write(&file, b"whole").unwrap();
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("in"), b"it").unwrap();
        rename_over_own(&file, &d.path().join("A 2")).unwrap();
        rename_over_own(&folder, &d.path().join("B 2")).unwrap();
        assert_eq!(fs::read(d.path().join("A 2")).unwrap(), b"whole");
        assert_eq!(fs::read(d.path().join("B 2/in")).unwrap(), b"it");
        assert!(!file.exists() && !folder.exists());
        // If the rename fails, the placeholder that was made for it is removed.
        assert!(rename_over_own(&file, &d.path().join("c")).is_err());
        assert!(!d.path().join("c").exists());
    }

    #[test]
    fn a_taken_name_gets_a_number_before_its_extension() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(
            numbered(d.path(), "invoice.pdf", false),
            d.path().join("invoice.pdf")
        );
        fs::write(d.path().join("invoice.pdf"), "").unwrap();
        assert_eq!(
            numbered(d.path(), "invoice.pdf", false),
            d.path().join("invoice 2.pdf")
        );
        fs::write(d.path().join("invoice 2.pdf"), "").unwrap();
        assert_eq!(
            numbered(d.path(), "invoice.pdf", false),
            d.path().join("invoice 3.pdf")
        );
        fs::create_dir(d.path().join("Photos")).unwrap();
        assert_eq!(
            numbered(d.path(), "Photos", true),
            d.path().join("Photos 2")
        );
        fs::write(d.path().join("a.tar.gz"), "").unwrap();
        assert_eq!(
            numbered(d.path(), "a.tar.gz", false),
            d.path().join("a.tar 2.gz")
        );
    }

    /// What a Space sends arrives on the Mac marked as a download, files and folders alike.
    #[cfg(target_os = "macos")]
    #[test]
    fn what_lands_on_the_mac_is_quarantined() {
        fn quarantined(p: &Path) -> Option<String> {
            let out = std::process::Command::new("/usr/bin/xattr")
                .args(["-p", "com.apple.quarantine"])
                .arg(p)
                .output()
                .ok()?;
            out.status
                .success()
                .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
        }
        let d = tempfile::tempdir().unwrap();
        let mut s = MacSink::start(d.path(), 1).unwrap();
        s.entry(&["Photos".into()], true, 0).unwrap();
        s.entry(&["Photos".into(), "a.jpg".into()], false, 0)
            .unwrap();
        s.data(b"jpeg").unwrap();
        s.entry(&["invoice.terminal".into()], false, 0).unwrap();
        s.data(b"<plist/>").unwrap();
        s.commit().unwrap();
        for p in ["Photos", "Photos/a.jpg", "invoice.terminal"] {
            let q = quarantined(&d.path().join(p));
            assert!(
                q.as_deref()
                    .is_some_and(|v| v.starts_with("0083;") && v.contains(";SealedOff;")),
                "{p}: {q:?}"
            );
        }
    }

    /// A send that would fill the Mac's disk stops at the reserve and leaves nothing behind.
    #[test]
    fn a_send_to_the_mac_stops_before_the_disk_is_full() {
        fn full(_: &Path) -> Option<u64> {
            Some(MAC_RESERVE)
        }
        let d = tempfile::tempdir().unwrap();
        let mut s = MacSink::start_with_free(d.path(), 1, full).unwrap();
        s.entry(&["big.bin".into()], false, 0).unwrap();
        let chunk = vec![0u8; 1 << 20];
        let stopped = (0..64).find(|_| s.data(&chunk).is_err());
        assert!(
            stopped.is_some_and(|i| i < 16),
            "stopped at {stopped:?} MiB"
        );
        drop(s);
        assert_eq!(
            fs::read_dir(d.path()).unwrap().count(),
            0,
            "nothing left behind"
        );
    }

    #[test]
    fn a_send_to_the_mac_lands_whole_or_not_at_all() {
        let d = tempfile::tempdir().unwrap();
        fs::write(d.path().join("invoice.pdf"), "old").unwrap();
        let mut s = MacSink::start(d.path(), 1).unwrap();
        s.entry(&["invoice.pdf".into()], false, 1_700_000_000)
            .unwrap();
        s.data(b"new ").unwrap();
        s.data(b"bytes").unwrap();
        s.entry(&["Photos".into()], true, 0).unwrap();
        s.entry(&["Photos".into(), "a.jpg".into()], false, 0)
            .unwrap();
        s.data(b"jpg").unwrap();
        assert!(
            s.entry(&["..".into()], true, 0).is_err(),
            "no way out of the folder"
        );
        let names = s.commit().unwrap();
        assert_eq!(names, ["invoice 2.pdf", "Photos"]);
        assert_eq!(
            fs::read(d.path().join("invoice.pdf")).unwrap(),
            b"old",
            "never overwritten"
        );
        assert_eq!(
            fs::read(d.path().join("invoice 2.pdf")).unwrap(),
            b"new bytes"
        );
        assert_eq!(fs::read(d.path().join("Photos/a.jpg")).unwrap(), b"jpg");
        let m = fs::metadata(d.path().join("invoice 2.pdf"))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(
            m.duration_since(std::time::UNIX_EPOCH).unwrap().as_secs(),
            1_700_000_000,
            "its date is kept"
        );
        let left: Vec<_> = fs::read_dir(d.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left.len(), 3, "no hidden folder left: {left:?}");
        // A cancelled send leaves nothing behind.
        let mut s = MacSink::start(d.path(), 2).unwrap();
        s.entry(&["half.bin".into()], false, 0).unwrap();
        s.data(b"half").unwrap();
        drop(s);
        assert!(!d.path().join("half.bin").exists());
        assert_eq!(fs::read_dir(d.path()).unwrap().count(), 3);
    }

    /// Names in every script go from the Mac, in Finder's spelling, and arrive on it.
    #[test]
    fn names_in_every_script_leave_the_mac_and_land_on_it() {
        let d = tempfile::tempdir().unwrap();
        let trip = d.path().join("旅行");
        fs::create_dir(&trip).unwrap();
        // 255 bytes, the longest name possible.
        let long = "請".repeat(83) + "a1.pdf";
        let list = [
            ("カ\u{3099}イト\u{3099}.pdf", "ガイド.pdf"),
            ("\u{1112}\u{1161}\u{11AB}.hwp", "한.hwp"),
            ("فاتورة.pdf", "فاتورة.pdf"),
            ("\u{200E}WhatsApp Image.jpg", "WhatsApp Image.jpg"),
            ("ใบแจ้งหนี้.pdf", "ใบแจ้งหนี้.pdf"),
            ("हिन्दी 👨‍👩‍👧 ❤️.txt", "हिन्दी 👨‍👩‍👧 ❤️.txt"),
        ];
        for (raw, _) in list {
            fs::write(trip.join(raw), raw).unwrap();
        }
        fs::write(trip.join(&long), "long").unwrap();
        fs::write(trip.join(FOLDER_ICON), "").unwrap();
        let sent = mac_entries(std::slice::from_ref(&trip)).unwrap();
        assert_eq!(sent.len(), 8, "every file, and not the folder's icon");
        assert!(sent.iter().all(|(e, _)| e.ok()));

        let to = d.path().join("Downloads");
        let mut s = MacSink::start(&to, 1).unwrap();
        for (e, at) in &sent {
            s.entry(&e.path, e.folder, 0).unwrap();
            if !e.folder {
                s.data(&fs::read(at).unwrap()).unwrap();
            }
        }
        // A Space's disk keeps two spellings, and capitals and small letters, apart. The Mac's does
        // not.
        for (n, name) in ["u\u{308}.txt", "ü.txt", "Ü.txt"].into_iter().enumerate() {
            s.entry(&[name.to_string()], false, 0).unwrap();
            s.data(&[n as u8]).unwrap();
        }
        // This name is so long that there is no room for the number.
        fs::write(to.join(&long), "there already").unwrap();
        s.entry(std::slice::from_ref(&long), false, 0).unwrap();
        let landed = s.commit().unwrap();
        assert_eq!(landed[..4], ["旅行", "ü.txt", "ü 2.txt", "Ü 3.txt"]);
        assert_eq!(landed[4], "請".repeat(83) + " 2.pdf");
        for (raw, name) in list {
            assert_eq!(
                fs::read(to.join("旅行").join(name)).unwrap(),
                raw.as_bytes()
            );
        }
        for (n, name) in landed[1..4].iter().enumerate() {
            assert_eq!(fs::read(to.join(name)).unwrap(), [n as u8]);
        }
    }

    #[test]
    fn mac_files_are_listed_plainly() {
        let d = tempfile::tempdir().unwrap();
        let top = d.path().join("Trip");
        fs::create_dir_all(top.join("day 1")).unwrap();
        fs::write(top.join("day 1/a.jpg"), "aa").unwrap();
        fs::write(top.join(".DS_Store"), "x").unwrap();
        std::os::unix::fs::symlink("/etc/passwd", top.join("link")).unwrap();
        fs::write(d.path().join("note.txt"), "hello").unwrap();
        let e = mac_entries(&[top.clone(), d.path().join("note.txt")]).unwrap();
        let shown: Vec<(String, bool, u64)> = e
            .iter()
            .map(|(x, _)| (x.path.join("/"), x.folder, x.bytes))
            .collect();
        assert_eq!(
            shown,
            [
                ("Trip".to_string(), true, 0),
                ("Trip/day 1".to_string(), true, 0),
                ("Trip/day 1/a.jpg".to_string(), false, 2),
                ("note.txt".to_string(), false, 5),
            ],
            "folders first, no hidden file, no link"
        );
        assert!(mac_entries(&[d.path().join(".hidden")]).is_err());
    }
}
