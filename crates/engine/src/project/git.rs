// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Reads what a project's Git files say about its folders.
//!
//! A folder such as `node_modules` may be left out of a copy, because a tool makes it again. That is so
//! only if the project's `.gitignore` names it and Git tracks nothing in it: a file that was added in
//! spite of `.gitignore` belongs to the project, and without it Git would show it as deleted.
//!
//! Git itself is not asked, because a repository can hold settings that make Git run programs. These
//! readers only look. Where one can't tell, the folder is copied.
//!
//! How it works:
//! - [`Ignore`] understands the plain lines of a `.gitignore`.
//! - [`Tracked`] reads the index, Git's list of the files it tracks.
//! - [`borrows`] and [`address_has_a_password`] look at two more files of a repository.
//!
//! Where it fits: used by `mod.rs` while it lists a project.

use sealedoff_spacefile::at::{self, Dir, Kind};
use std::collections::HashSet;
use std::ffi::CStr;
use std::io::{self, Read};
use std::os::fd::AsFd;

/// The folders that tools make again from the rest of a project.
pub(super) const AGAIN: &[&str] = &[
    "node_modules",
    "target",
    ".venv",
    "venv",
    "__pycache__",
    ".next",
    "dist",
    "build",
];
/// Those of them that are of use on another computer. The others hold programs for the Mac.
const ALSO_USEFUL: &[&str] = &["dist", "build"];

/// The longest `.gitignore` or `config` that is read.
const MAX_TEXT: u64 = 1 << 20;
/// The longest index that is read. One with 200,000 files has about 30 MB.
const MAX_INDEX: u64 = 128 << 20;

/// Returns whether the folder `name` is of use in a Space though it can be made again.
pub(super) fn useful(name: &[u8]) -> bool {
    ALSO_USEFUL.iter().any(|a| a.as_bytes() == name)
}

/// Reads the file `name` in `dir`, if it is a plain file of at most `most` bytes.
fn read(dir: Dir, name: &CStr, most: u64) -> Option<Vec<u8>> {
    let f = at::open_file(dir, name).ok()?;
    let m = f.metadata().ok()?;
    if !m.is_file() || m.len() > most {
        return None;
    }
    let mut out = Vec::new();
    f.take(most).read_to_end(&mut out).ok()?;
    Some(out)
}

/// The lines of a `.gitignore` that are about one of the folders in [`AGAIN`].
#[derive(Default)]
pub(super) struct Ignore(Vec<Line>);

struct Line {
    name: &'static str,
    /// Whether the line is about the folder that holds the `.gitignore` alone.
    only_here: bool,
    ignored: bool,
}

impl Ignore {
    /// Reads the `.gitignore` in `dir`. One that is a link, or far too long, says nothing.
    pub(super) fn of(dir: Dir) -> Self {
        let text = read(dir, c".gitignore", MAX_TEXT).unwrap_or_default();
        Ignore::parse(&String::from_utf8_lossy(&text))
    }

    /// Understands the plain ways to name a folder: `x`, `x/`, `/x`, `**/x`, each also with `!`. A
    /// line with any other pattern is passed over, and the folder is then copied.
    fn parse(text: &str) -> Self {
        let line = |l: &str| {
            let l = l.trim_end();
            let (l, ignored) = l.strip_prefix('!').map_or((l, true), |l| (l, false));
            let l = l.strip_suffix('/').unwrap_or(l);
            let (l, only_here) = match (l.strip_prefix("**/"), l.strip_prefix('/')) {
                (Some(l), _) => (l, false),
                (_, Some(l)) => (l, true),
                _ => (l, false),
            };
            let name = AGAIN.iter().find(|a| **a == l)?;
            Some(Line {
                name,
                only_here,
                ignored,
            })
        };
        Ignore(text.lines().filter_map(line).collect())
    }
}

/// Returns whether the folder `name` is ignored, by the `.gitignore` of each folder from the top of the
/// project to the one it is in. As in Git, the last line that names it decides, and a deeper file comes
/// after a higher one.
pub(super) fn ignored(all: &[Ignore], name: &str) -> bool {
    let here = all.len().saturating_sub(1);
    let about = |i: usize, l: &Line| l.name == name && (i == here || !l.only_here);
    let said = all.iter().enumerate();
    said.flat_map(|(i, g)| g.0.iter().filter(move |l| about(i, l)))
        .next_back()
        .is_some_and(|l| l.ignored)
}

/// Which of the folders in [`AGAIN`] have a file in them that Git tracks.
pub(super) enum Tracked {
    /// The paths of these folders, from the top of the repository.
    These(HashSet<String>),
    /// It can't be told, so each may have one.
    Unknown,
}

impl Tracked {
    /// Reads the index of the repository in the folder `dir`. Without a repository nothing is tracked.
    pub(super) fn of(dir: Dir) -> Self {
        match at::look(dir, c".git") {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Tracked::These(HashSet::new()),
            Ok(l) if l.kind == Kind::Folder => {}
            _ => return Tracked::Unknown,
        }
        let Ok(git) = at::open_folder(dir, c".git") else {
            return Tracked::Unknown;
        };
        // A new repository has no index before the first file is added.
        if at::look(git.as_fd(), c"index").is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
            return Tracked::These(HashSet::new());
        }
        read(git.as_fd(), c"index", MAX_INDEX)
            .and_then(|b| in_index(&b))
            .map_or(Tracked::Unknown, Tracked::These)
    }

    /// Returns whether a file may be tracked in the folder `path`.
    pub(super) fn has(&self, path: &str) -> bool {
        match self {
            Tracked::These(all) => all.contains(path),
            Tracked::Unknown => true,
        }
    }
}

/// Returns the folders named in [`AGAIN`] that have a file in the index `b`. `None` for an index that
/// this doesn't understand: another version than 2 and 3, hashes that are not SHA-1, or one that is
/// split or leaves files out.
fn in_index(b: &[u8]) -> Option<HashSet<String>> {
    /// What an entry has before its path: times, numbers, a hash and flags.
    const HEAD: usize = 62;
    const HASH: usize = 20;
    let number = |at: usize| Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?));
    if b.get(..4)? != b"DIRC" || !matches!(number(4)?, 2 | 3) {
        return None;
    }
    let mut found = HashSet::new();
    let mut at = 12usize;
    for _ in 0..number(8)? {
        let flags = u16::from_be_bytes(b.get(at + 60..at + HEAD)?.try_into().ok()?);
        // Version 3 has two more bytes of flags where this one says so.
        let head = HEAD + if flags & 0x4000 != 0 { 2 } else { 0 };
        let rest = b.get(at + head..)?;
        let len = rest.iter().take(1 << 16).position(|c| *c == 0)?;
        // The length in the flags has to agree, or this is no index of the kind it seems to be.
        let said = usize::from(flags & 0x0fff);
        if len == 0 || (said < 0x0fff && said != len) {
            return None;
        }
        let path = &rest[..len];
        for (i, _) in path.iter().enumerate().filter(|(_, c)| **c == b'/') {
            let folder = &path[..i];
            let name = folder.rsplit(|c| *c == b'/').next().unwrap_or(folder);
            if AGAIN.iter().any(|a| a.as_bytes() == name) {
                found.insert(String::from_utf8(folder.to_vec()).ok()?);
            }
        }
        // Each entry is filled up with zeros to a multiple of eight, with one zero at least.
        at += (head + len + 8) & !7;
    }
    // Then come extensions, and a hash at the end. Two of them mean that files are missing above.
    while at + HASH < b.len() {
        if matches!(b.get(at..at + 4)?, b"link" | b"sdir") {
            return None;
        }
        at = at.checked_add(8)?.checked_add(number(at + 4)? as usize)?;
    }
    (at + HASH == b.len()).then_some(found)
}

/// Returns whether the repository in `dir` takes some of its content from another one on the Mac, as
/// `git clone --shared` makes it.
pub(super) fn borrows(dir: Dir) -> bool {
    let into = |d: Dir, n: &CStr| at::open_folder(d, n).ok();
    (|| {
        let git = into(dir, c".git")?;
        let objects = into(git.as_fd(), c"objects")?;
        let info = into(objects.as_fd(), c"info")?;
        at::look(info.as_fd(), c"alternates").ok()
    })()
    .is_some_and(|l| l.size > 0)
}

/// Returns whether the address of another repository in `.git/config` has a password or a token in it.
pub(super) fn address_has_a_password(dir: Dir) -> bool {
    let config = at::open_folder(dir, c".git")
        .ok()
        .and_then(|git| read(git.as_fd(), c"config", MAX_TEXT))
        .unwrap_or_default();
    String::from_utf8_lossy(&config).lines().any(|l| {
        let Some((key, url)) = l.split_once('=') else {
            return false;
        };
        if !matches!(key.trim().to_ascii_lowercase().as_str(), "url" | "pushurl") {
            return false;
        }
        let url = url.trim().trim_matches('"');
        let Some((scheme, rest)) = url.split_once("://") else {
            return false;
        };
        let who = rest.split('/').next().and_then(|h| h.rsplit_once('@'));
        // With SSH the name before the @ is no secret, and a key is used.
        scheme.starts_with("http") && who.is_some_and(|(who, _)| !who.is_empty())
    })
}

/// Returns whether a file of this name usually holds a password or a key.
pub(super) fn may_hold_a_secret(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    if n == ".env" || n.starts_with(".env.") {
        // These are for others to see how the real one looks.
        return ![".example", ".sample", ".template", ".dist"]
            .iter()
            .any(|e| n.ends_with(e));
    }
    matches!(
        n.as_str(),
        ".npmrc"
            | ".netrc"
            | ".pypirc"
            | ".pgpass"
            | "id_rsa"
            | "id_dsa"
            | "id_ecdsa"
            | "id_ed25519"
    ) || [".pem", ".key", ".p12", ".pfx", ".keystore", ".jks"]
        .iter()
        .any(|e| n.ends_with(e))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An index as Git writes it, with these paths and what follows them.
    fn index(version: u32, paths: &[&str], after: &[u8]) -> Vec<u8> {
        let mut b = b"DIRC".to_vec();
        b.extend(version.to_be_bytes());
        b.extend((paths.len() as u32).to_be_bytes());
        for p in paths {
            let begin = b.len();
            b.extend([1; 60]);
            b.extend((p.len().min(0xfff) as u16).to_be_bytes());
            b.extend(p.as_bytes());
            b.push(0);
            while !(b.len() - begin).is_multiple_of(8) {
                b.push(0);
            }
        }
        b.extend(after);
        b.extend([9; 20]);
        b
    }

    #[test]
    fn the_index_tells_which_folders_have_tracked_files() {
        let long = format!("{}/dist/x", "d".repeat(5000));
        let b = index(2, &["a", "dist/app.js", "web/build/x/y", &long], b"");
        let mut got: Vec<_> = in_index(&b).unwrap().into_iter().collect();
        got.sort_by_key(String::len);
        assert_eq!(got[..2], ["dist", "web/build"]);
        assert_eq!(got.len(), 3);
        // An extension that means nothing here is passed over.
        let b = index(2, &["dist/a"], b"TREE\0\0\0\x03abc");
        assert_eq!(in_index(&b).unwrap().len(), 1);
    }

    /// Whatever it can't be sure of, it says so, and never reads past the end.
    #[test]
    fn an_index_that_is_not_understood_is_unknown() {
        assert!(in_index(&index(4, &["a"], b"")).is_none());
        assert!(in_index(&index(2, &["a"], b"link\0\0\0\0")).is_none());
        assert!(in_index(&index(2, &["a"], b"TREE\xff\xff\xff\xff")).is_none());
        let good = index(2, &["dist/a", "b"], b"");
        for cut in 0..good.len() {
            assert!(in_index(&good[..cut]).is_none(), "cut at {cut}");
        }
    }

    #[test]
    fn names_that_hold_secrets() {
        for yes in [".env", ".env.local", "server.PEM", "id_ed25519", ".npmrc"] {
            assert!(may_hold_a_secret(yes), "{yes}");
        }
        for no in [".env.example", "env", "id_rsa.pub", "keys.md", ".envrc"] {
            assert!(!may_hold_a_secret(no), "{no}");
        }
    }
}
