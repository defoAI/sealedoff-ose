// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Decides which folders of the Mac are no project.
//!
//! What counts is where a folder really is, and not how its path is written: a link, or `library` for
//! `Library`, leads to the same answer.
//!
//! Where it fits: `mod.rs` asks [`allowed`] before it looks into a folder.

use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Returns whether `real`, a path without links, may be a project.
///
/// Refused are the home folder, a disk, the system's folders, `Library`, every hidden folder at the top
/// of the home folder (`.ssh`, `.aws`, `.config`), SealedOff's own folder, and whatever holds one of
/// them. What is inside these is refused too, but for the folders in which iCloud and other services
/// keep a user's documents.
pub(super) fn allowed(real: &Path, home: &Path, own: &Path) -> bool {
    let real_of = |p: PathBuf| p.canonicalize().unwrap_or(p);
    let home = real_of(home.to_path_buf());
    let library = real_of(home.join("Library"));
    let closed = [
        library.clone(),
        real_of(home.join(".ssh")),
        real_of(own.to_path_buf()),
        "/Library".into(),
        "/System".into(),
        "/bin".into(),
        "/sbin".into(),
        "/private/etc".into(),
    ];
    // These hold everybody's folders or the system's programs. A project may be in them, but is none
    // of them.
    let shared = ["/Users", "/Applications", "/usr", "/opt", "/private/var"].map(PathBuf::from);
    let holds = |p: &PathBuf| inside(p, real);
    if holds(&home) || closed.iter().chain(&shared).any(holds) {
        return false;
    }
    let documents = ["Mobile Documents", "CloudStorage"].map(|d| library.join(d));
    let in_documents = documents
        .iter()
        .any(|d| inside(real, d) && !inside(d, real));
    if closed.iter().any(|c| inside(real, c)) && !in_documents {
        return false;
    }
    !in_hidden_of(&home, real) && !is_disk(real)
}

/// Returns whether `real` is a hidden folder at the top of `home`, or in one. Programs keep keys and
/// settings there.
fn in_hidden_of(home: &Path, real: &Path) -> bool {
    let Some(home) = id(home) else {
        return false;
    };
    // The last folder that was seen on the way up is the one at the top of the home folder.
    let mut below: Option<&Path> = None;
    for p in real.ancestors() {
        if id(p) == Some(home) {
            let name = below.and_then(Path::file_name);
            return name.is_some_and(|n| n.as_bytes().starts_with(b"."));
        }
        below = Some(p);
    }
    false
}

/// Returns the disk and the number of what is at `p`.
fn id(p: &Path) -> Option<(u64, u64)> {
    std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()))
}

/// Returns whether `a` is `b` or in it, by what the folders are.
fn inside(a: &Path, b: &Path) -> bool {
    match id(b) {
        Some(b) => a.ancestors().any(|p| id(p) == Some(b)),
        None => a.starts_with(b),
    }
}

/// Returns whether `at` is the top of a disk.
fn is_disk(at: &Path) -> bool {
    match at.parent() {
        Some(up) => {
            at.as_os_str().as_bytes() == b"/Volumes" || id(up).map(|i| i.0) != id(at).map(|i| i.0)
        }
        None => true,
    }
}
