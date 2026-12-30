// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Defines what the messages about files that leave a Space carry: a send to another Space or to
//! the Mac, and a file or link that is opened in a throwaway.
//!
//! Names and paths come from a guest and become files elsewhere, so they are plain names and never
//! lead out of the folder they are meant for.
//!
//! Where it fits:
//! - `crates/guest-agent/src/files.rs` makes the offers and streams the files.
//! - `crates/desktop-macos` (`elsewhere.rs`, `sends/`) asks the user and carries them over.

use super::text::file_name_ok;
use serde::{Deserialize, Serialize};

/// Whether a send copies or moves. For a move the files are deleted only after the target has
/// everything.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SendMode {
    Copy,
    Move,
}

/// One file or folder of a send.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendEntry {
    /// Its path as names. The first is what the user selected, and the others lead down from there.
    pub path: Vec<String>,
    pub folder: bool,
    /// Its size in bytes; 0 for a folder.
    pub bytes: u64,
    /// When it was last changed, in seconds since 1970.
    pub modified: u64,
}

/// The most files and folders in one send.
pub const MAX_SEND_ENTRIES: usize = 10_000;
/// The most names in one path of a send.
pub const MAX_SEND_DEPTH: usize = 32;

/// The largest file in a send, in bytes. No real file is near it, and the sizes of
/// [`MAX_SEND_ENTRIES`] such files still add up without overflow.
pub const MAX_SEND_FILE: u64 = 1 << 44;

/// The latest date of a file in a send, in seconds since 1970. It is the last that the Mac's disks
/// can hold, in the year 2262. A date far beyond it can't be added to the start of 1970: that
/// panics, and a panic in the app would end every Space.
pub const MAX_FILE_TIME: u64 = i64::MAX as u64 / 1_000_000_000;

/// Returns whether `path` has 1 to [`MAX_SEND_DEPTH`] names, all of them plain.
pub fn send_path_ok(path: &[String]) -> bool {
    !path.is_empty() && path.len() <= MAX_SEND_DEPTH && path.iter().all(|n| file_name_ok(n))
}

impl SendEntry {
    /// Returns whether the path is plain, the size and the date are within their limits, and a
    /// folder has no size.
    pub fn ok(&self) -> bool {
        send_path_ok(&self.path)
            && (!self.folder || self.bytes == 0)
            && self.bytes <= MAX_SEND_FILE
            && self.modified <= MAX_FILE_TIME
    }
}

/// Returns whether the folder of every entry comes before it in the list, as a folder. The user is
/// shown what the list names, so nothing may arrive in a folder that it does not name.
pub fn folders_first(entries: &[SendEntry]) -> bool {
    let mut folders = std::collections::HashSet::new();
    entries.iter().all(|e| {
        let inside = match e.path.split_last() {
            Some((_, parent)) => parent.is_empty() || folders.contains(parent),
            None => false,
        };
        if e.folder {
            folders.insert(e.path.as_slice());
        }
        inside
    })
}

/// What an app of a Space asks to open in a new throwaway.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Elsewhere {
    File {
        name: String,
        mime: String,
        bytes: u64,
    },
    Link {
        url: String,
    },
}

/// How many bytes stay free on the disk that a send goes to, on the Mac and in a Space. A send that
/// would leave less is refused.
pub const SEND_RESERVE: u64 = 16 << 20;

/// The largest file that can be opened in a throwaway, in bytes.
pub const MAX_PUT_FILE: u64 = 64 << 20;
/// The most bytes of a file in one message, so that it fits a frame.
pub const MAX_FILE_CHUNK: usize = 60_000;
