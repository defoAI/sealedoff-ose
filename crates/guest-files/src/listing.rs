// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Reads a folder and sorts its entries for the list.
//!
//! Only plain files and folders are listed, because only they can be opened and sent. Hidden names
//! (those that begin with a dot), symbolic links, devices, sockets and pipes are left out. What is
//! known of an entry comes from `lstat`, so a link is seen as a link and never followed.
//!
//! How it works:
//! 1. [`list`] reads the folder.
//! 2. [`sort`] puts the entries in the order of the Space's language.
//! 3. [`stamp`] tells later whether the folder has changed, without reading it again.
//!
//! Where it fits:
//! - Called by `app.rs` when a folder is opened, and when it has changed.
//! - `names.rs` makes each name safe to show.

use std::ffi::{OsStr, OsString};
use std::path::Path;

use crate::language::Language;
use crate::names;

/// What an entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Folder,
    File,
}

/// One file or folder of the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The name's exact bytes, with which the file is opened and sent.
    pub name: OsString,
    /// The name to show ([`names::shown`]). `app.rs` replaces it for the home's own folders.
    pub shown: String,
    pub kind: Kind,
    /// Size in bytes; 0 for a folder.
    pub size: u64,
    /// When it was last changed, in Unix seconds, if the filesystem tells.
    pub modified: Option<i64>,
}

impl Entry {
    /// Makes an entry, with the name to show and no size for a folder.
    pub fn new(name: OsString, kind: Kind, size: u64, modified: Option<i64>) -> Self {
        let shown = names::shown(&name);
        Entry {
            name,
            shown,
            kind,
            size: if kind == Kind::Folder { 0 } else { size },
            modified,
        }
    }

    pub fn is_folder(&self) -> bool {
        self.kind == Kind::Folder
    }
}

/// Checks that a name is not hidden: it does not begin with a dot.
pub fn visible(name: &OsStr) -> bool {
    !name.as_encoded_bytes().starts_with(b".")
}

/// Returns the folder's entries, unsorted (see [`sort`]). An entry that cannot be read is left out;
/// fails when the folder itself cannot be read.
pub fn list(dir: &Path) -> std::io::Result<Vec<Entry>> {
    let mut out = Vec::new();
    for item in std::fs::read_dir(dir)? {
        let Ok(item) = item else { continue };
        let name = item.file_name();
        if !visible(&name) {
            continue;
        }
        // `DirEntry::metadata` is an `lstat`: it does not follow a link.
        let Ok(meta) = item.metadata() else { continue };
        let ft = meta.file_type();
        let kind = if ft.is_dir() {
            Kind::Folder
        } else if ft.is_file() {
            Kind::File
        } else {
            continue;
        };
        out.push(Entry::new(name, kind, meta.len(), modified_secs(&meta)));
    }
    Ok(out)
}

/// Returns when a file was last changed, in Unix seconds; negative before 1970.
fn modified_secs(meta: &std::fs::Metadata) -> Option<i64> {
    let t = meta.modified().ok()?;
    Some(match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => -(e.duration().as_secs() as i64),
    })
}

/// Sorts folders first, then by the name shown, in the language's order. Names that are equal there
/// are sorted by their bytes, so the order is always the same.
pub fn sort(entries: &mut [Entry], language: &Language) {
    entries.sort_by(|a, b| {
        (b.is_folder())
            .cmp(&a.is_folder())
            .then_with(|| language.compare(&a.shown, &b.shown))
            .then_with(|| a.name.cmp(&b.name))
    });
}

/// What tells that a folder's list has changed: the folder's modification time and its inode.
/// `app.rs` compares it every [`crate::app::POLL`]. A change inside a file does not show in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stamp {
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    inode: u64,
}

/// Returns the folder's stamp, or `None` when it is gone or is not a folder.
pub fn stamp(dir: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(dir).ok()?;
    if !meta.is_dir() {
        return None;
    }
    Some(Stamp {
        modified: meta.modified().ok(),
        #[cfg(unix)]
        inode: std::os::unix::fs::MetadataExt::ino(&meta),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;

    fn english() -> Language {
        Language::of("en-GB", None)
    }

    /// The names shown, in order.
    fn names(e: &[Entry]) -> Vec<&str> {
        e.iter().map(|e| e.shown.as_str()).collect()
    }

    /// Numbers in a name are sorted by their value, too.
    #[test]
    fn folders_first_then_names_ignoring_case() {
        let mut v = vec![
            Entry::new("b.txt".into(), Kind::File, 1, None),
            Entry::new("Zeta".into(), Kind::Folder, 0, None),
            Entry::new("A.txt".into(), Kind::File, 1, None),
            Entry::new("alpha".into(), Kind::Folder, 0, None),
            Entry::new("a10.txt".into(), Kind::File, 1, None),
            Entry::new("a9.txt".into(), Kind::File, 1, None),
        ];
        sort(&mut v, &english());
        assert_eq!(
            names(&v),
            ["alpha", "Zeta", "A.txt", "a9.txt", "a10.txt", "b.txt"]
        );
    }

    /// Hidden names and symbolic links are left out, and a missing folder is an error.
    #[test]
    fn lists_plain_files_and_folders_only() {
        let d = TestDir::new();
        std::fs::create_dir(d.path().join("Reports")).unwrap();
        std::fs::write(d.path().join("invoice.pdf"), vec![0u8; 1234]).unwrap();
        std::fs::write(d.path().join(".hidden"), b"x").unwrap();
        std::fs::create_dir(d.path().join(".config")).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc", d.path().join("link to etc")).unwrap();
            std::os::unix::fs::symlink("invoice.pdf", d.path().join("link.pdf")).unwrap();
        }
        let mut v = list(d.path()).unwrap();
        sort(&mut v, &english());
        assert_eq!(names(&v), ["Reports", "invoice.pdf"]);
        assert_eq!(v[1].size, 1234);
        assert_eq!(v[0].size, 0);
        assert!(v[1].modified.is_some());
        assert!(list(&d.path().join("missing")).is_err());
    }

    /// A name that is not valid UTF-8 is shown with a replacement character and keeps its bytes.
    #[cfg(target_os = "linux")]
    #[test]
    fn invalid_utf8_is_shown_replaced_and_kept_real() {
        use std::os::unix::ffi::OsStrExt;
        let d = TestDir::new();
        let raw = OsStr::from_bytes(b"caf\xe9.txt");
        std::fs::write(d.path().join(raw), b"x").unwrap();
        let v = list(d.path()).unwrap();
        assert_eq!(v[0].name, raw);
        assert_eq!(v[0].shown, "caf\u{fffd}.txt");
    }

    /// A new file changes the folder's stamp, and only a folder has one.
    #[test]
    fn stamps_change_with_the_list() {
        let d = TestDir::new();
        let a = stamp(d.path()).unwrap();
        assert_eq!(stamp(d.path()), Some(a));
        // Some filesystems keep only whole seconds, so the test waits for the next one.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(d.path().join("new"), b"x").unwrap();
        assert_ne!(stamp(d.path()), Some(a));
        assert_eq!(stamp(&d.path().join("new")), None);
        assert_eq!(stamp(&d.path().join("missing")), None);
    }
}
