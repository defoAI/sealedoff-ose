// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Reads and writes the files of a command: new files, a maker's folder, and packed Space files.
//!
//! A command that fails must leave nothing half done. So a new file or folder is removed again
//! unless the command finishes, and a file that is replaced stays as it was until the new one is
//! complete.
//!
//! How it works:
//! 1. `New` writes one file. When it replaces another, it is written beside it and renamed at the
//!    end.
//! 2. `Made` stands for a new folder and removes it, with everything in it, unless `Made::kept` is
//!    called.
//! 3. `folder_packed` packs a maker's folder, and `opened` opens a Space file and checks it.
//!
//! Where it fits:
//! - Used by every command in `commands/` that reads or writes a file.
//! - The format is read and written by `crates/spacefile`; this file handles only paths and errors.

use crate::args::Args;
use crate::say::{at, one, refused, usage, Fail};
use sealedoff_spacefile::archive::{self, Hashing};
use sealedoff_spacefile::card::{Card, PartKind};
use sealedoff_spacefile::code::{Code, Refusal};
use sealedoff_spacefile::container::{self, Session};
use sealedoff_spacefile::source::{self, Found};
use std::fs::File;
use std::io::{BufWriter, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Writes a new file at `path`, and removes it again if writing fails. Fails if there is a file
/// already. With `private`, only the file's owner can read it.
pub(crate) fn write_new(path: &Path, bytes: &[u8], private: bool) -> Result<(), Fail> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(if private { 0o600 } else { 0o644 })
        .open(path)
        .map_err(at("the file", path))?;
    f.write_all(bytes).and_then(|_| f.sync_all()).map_err(|e| {
        let _ = std::fs::remove_file(path);
        at("the file", path)(e)
    })
}

/// A file that is being written. It is complete once [`New::done`] succeeds; dropping it before
/// that removes what was written.
pub(crate) struct New {
    /// The open file, which also counts and hashes what is written.
    file: Hashing<BufWriter<File>>,
    /// Where the bytes are written: the final path, or a path beside it when a file is replaced.
    at: PathBuf,
    /// The path of the file that is replaced at the end.
    over: Option<PathBuf>,
    done: bool,
}

impl New {
    /// Begins a file for `path`. With `replace` it may take the place of a file that is there;
    /// without it, an existing file is an error.
    pub(crate) fn begin(path: &Path, replace: bool) -> Result<New, Fail> {
        let (at_, over) = if replace {
            let mut beside = path.as_os_str().to_owned();
            beside.push(".writing");
            let beside = PathBuf::from(beside);
            // An earlier run that was stopped may have left this file. Usually there is none.
            let _ = std::fs::remove_file(&beside);
            (beside, Some(path.to_path_buf()))
        } else {
            (path.to_path_buf(), None)
        };
        let file = File::create_new(&at_).map_err(|e| {
            let there = !replace && e.kind() == std::io::ErrorKind::AlreadyExists;
            let mut f = at("the file", &at_)(e);
            if there {
                f.says.push_str(". With --replace it is written over.");
            }
            f
        })?;
        Ok(New {
            file: Hashing::new(BufWriter::new(file)),
            at: at_,
            over,
            done: false,
        })
    }

    /// Finishes the file and puts it in its place. Returns its size and its SHA-256.
    pub(crate) fn done(mut self) -> Result<(u64, String), Fail> {
        let path = self.over.clone().unwrap_or_else(|| self.at.clone());
        self.file
            .flush()
            .and_then(|_| self.file.out.get_ref().sync_all())
            .and_then(|_| match &self.over {
                Some(over) => std::fs::rename(&self.at, over),
                None => Ok(()),
            })
            .map_err(at("the file", &path))?;
        self.done = true;
        Ok((self.file.size, self.file.sha256()))
    }
}

impl Write for New {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.file.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

impl Drop for New {
    fn drop(&mut self) {
        if !self.done {
            // The command already reports what went wrong, so a failure here is not reported.
            let _ = std::fs::remove_file(&self.at);
        }
    }
}

/// A folder made by this run. Dropping it removes the folder and all that is in it, unless
/// [`Made::kept`] was called.
pub(crate) struct Made<'a>(Option<&'a Path>);

impl<'a> Made<'a> {
    /// Makes the folder. Fails if there is one already.
    pub(crate) fn folder(path: &'a Path) -> Result<Made<'a>, Fail> {
        std::fs::create_dir(path).map_err(at("the new folder", path))?;
        Ok(Made(Some(path)))
    }

    /// Keeps the folder, because the command succeeded.
    pub(crate) fn kept(mut self) {
        self.0 = None;
    }
}

impl Drop for Made<'_> {
    fn drop(&mut self) {
        /// Makes `dir` and every folder in it writable. Programs are unpacked read-only, and a
        /// folder can be emptied only if it is writable.
        fn writable(dir: &Path) {
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    writable(&e.path());
                }
            }
        }
        if let Some(path) = self.0 {
            writable(path);
            if let Err(e) = std::fs::remove_dir_all(path) {
                eprintln!(
                    "{} was begun, and could not be taken away: {e}.",
                    path.display()
                );
            }
        }
    }
}

/// Returns every symbolic link among the files of a maker's folder, sorted: its path within the
/// files, and its target.
pub(crate) fn folder_links(folder: &Path) -> Vec<(String, String)> {
    /// Adds the links in `dir` and in the folders below it to `out`.
    fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, String)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let p = e.path();
            match std::fs::symlink_metadata(&p) {
                Ok(m) if m.file_type().is_symlink() => {
                    if let (Ok(rel), Ok(to)) = (p.strip_prefix(root), std::fs::read_link(&p)) {
                        out.push((
                            rel.to_string_lossy().into_owned(),
                            to.to_string_lossy().into_owned(),
                        ));
                    }
                }
                Ok(m) if m.is_dir() => walk(&p, root, out),
                _ => {}
            }
        }
    }
    let root = folder.join(source::FILES);
    let mut out = Vec::new();
    walk(&root, &root, &mut out);
    out.sort();
    out
}

/// Opens the packed Space file `path`. For a folder, the error names the commands that take one.
pub(crate) fn open_file(path: &str) -> Result<File, Fail> {
    if is_folder(path) {
        return Err(usage(format!(
            "{path} is a folder, and this command reads a packed Space file. `sealedoff pack {path}` makes one; `sealedoff check {path}` checks the folder."
        )));
    }
    File::open(path).map_err(at("the Space file", Path::new(path)))
}

/// Returns whether `path` is a folder.
pub(crate) fn is_folder(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|m| m.is_dir())
}

/// Packs a maker's folder. A file that this user may not read is reported first, by its path,
/// because that is not a broken rule.
pub(crate) fn folder_packed(folder: &str) -> Result<source::Folder, Fail> {
    if let Some((path, e)) = source::unreadable(Path::new(folder)) {
        return Err(at("the file", &path)(e));
    }
    source::read_folder(Path::new(folder)).map_err(refused)
}

/// Opens the Space file `path` and checks it. The password is read only if one was given. Returns
/// the file, what is needed to read its parts, and its card.
pub(crate) fn opened(a: &Args, path: &str) -> Result<(File, Session, container::Opened), Fail> {
    // Nobody edits a packed file, so a card that cannot be read means the file was damaged. The
    // usual hint, which is about space.toml, would not help.
    let one = |r: Refusal| {
        let hint = (r.code == Code::CardNotRead).then(|| {
            "This packed file was changed or damaged since it was packed, and cannot be mended: get it again, or pack it again from its folder.".to_string()
        });
        refused(vec![Found {
            hint: hint.or_else(|| source::hint(&r)),
            refusal: r,
            line: None,
        }])
    };
    let mut f = open_file(path)?;
    let password = a.password(false)?;
    let session = Session::begin(&mut f, password).map_err(one)?;
    let o = session.check(&mut f).map_err(one)?;
    Ok((f, session, o))
}

/// Returns every entry of every part of an opened Space file.
pub(crate) fn entries(f: &File, session: &Session, card: &Card) -> Result<Vec<Listed>, Fail> {
    let unread = |e: std::io::Error| usage(format!("The Space file could not be read: {e}."));
    let mut out = Vec::new();
    for part in &card.parts {
        let bytes = || -> Result<_, Fail> {
            session
                .part(f.try_clone().map_err(unread)?, card, part.kind)
                .map_err(unread)
        };
        let listed = archive::list(bytes()?, part).map_err(one)?;
        let mut links = std::collections::BTreeMap::new();
        if listed.iter().any(|(what, ..)| *what == 'l') {
            links.extend(archive::links(bytes()?, part).map_err(one)?);
        }
        for (what, mode, bytes, path) in listed {
            out.push(Listed {
                part: part.kind,
                what,
                mode,
                bytes,
                to: links.get(&path).cloned(),
                path,
            });
        }
    }
    Ok(out)
}

/// One entry of a Space file, as `show --list` prints it.
pub(crate) struct Listed {
    pub(crate) part: PartKind,
    /// The kind of entry: `d` for a folder, `f` for a file, `l` for a link.
    pub(crate) what: char,
    /// The permissions, as on Unix.
    pub(crate) mode: u32,
    pub(crate) bytes: u64,
    pub(crate) path: String,
    /// The target of a link.
    pub(crate) to: Option<String>,
}

/// Returns the name of the folder that a part is packed from.
pub(crate) fn part_name(kind: PartKind) -> &'static str {
    match kind {
        PartKind::Programs => source::PROGRAMS,
        PartKind::Files => source::FILES,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder that was not finished is removed, even with read-only folders in it, and one that
    /// was there before is left alone.
    #[test]
    fn a_folder_begun_and_not_finished_goes_with_what_is_in_it() {
        let d = tempfile::tempdir().unwrap();
        let at = d.path().join("space");
        let made = Made::folder(&at).ok().unwrap();
        // The unpacker leaves folders of programs like this one: nothing can be removed from a
        // folder with mode 0555.
        std::fs::create_dir(at.join("bin")).unwrap();
        std::fs::write(at.join("bin/run"), "x").unwrap();
        std::fs::set_permissions(at.join("bin"), std::fs::Permissions::from_mode(0o555)).unwrap();
        drop(made);
        assert!(!at.exists());
        // A folder that was there before belongs to somebody, so it is not used and not removed.
        std::fs::create_dir(&at).unwrap();
        assert!(Made::folder(&at).is_err() && at.exists());
    }

    /// A file that was not finished leaves nothing behind and changes nothing; a finished one takes
    /// the old one's place.
    #[test]
    fn a_file_let_go_of_is_not_there_and_what_it_would_replace_is() {
        let d = tempfile::tempdir().unwrap();
        let at = d.path().join("a");
        std::fs::write(&at, "was").unwrap();
        let mut n = New::begin(&at, true).ok().unwrap();
        n.write_all(b"half").unwrap();
        drop(n);
        assert_eq!(std::fs::read(&at).unwrap(), b"was");
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1);
        let mut n = New::begin(&at, true).ok().unwrap();
        n.write_all(b"new").unwrap();
        let (size, sha) = n.done().ok().unwrap();
        assert_eq!((size, sha), (3, sealedoff_spacefile::sha256_hex(b"new")));
        assert_eq!(std::fs::read(&at).unwrap(), b"new");
    }
}
