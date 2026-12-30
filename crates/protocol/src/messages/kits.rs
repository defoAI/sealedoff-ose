// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Defines what a kit gives to a builder: the small files it writes and the downloads it pins. It
//! also checks the name of the GitHub project that a kit is started for.
//!
//! A kit is a ready set of apps and tools. The engine holds the list of kits, and the agent checks
//! again that a file or a download stays in the folders a kit may use.
//!
//! Where it fits:
//! - `crates/engine/src/kits.rs` and `pins.rs` say what each kit needs.
//! - `crates/guest-agent/src/kits.rs` writes the files and fetches the downloads.

use super::appliance::host_name_ok;
use super::text::{file_name_ok, url_ok};
use serde::{Deserialize, Serialize};

/// The most files in one `KitFiles`, written and removed together. A kit's files are few and small:
/// the line for a repository, its key, some settings, and the entry that opens a tool.
pub const MAX_KIT_FILES: usize = 16;
/// The largest file of a kit, in bytes.
pub const MAX_KIT_FILE: usize = 8 * 1024;

/// The only folders of a builder in which a kit may write files.
pub const KIT_DIRS: &[&str] = &[
    "/etc/apk/repositories.d",
    "/etc/apk/keys",
    "/usr/share/applications",
    "/etc/claude-code",
    "/etc/sealedoff/kits",
];

/// Returns whether `path` is a plain name directly inside one of the [`KIT_DIRS`].
pub fn kit_path_ok(path: &str) -> bool {
    let Some((dir, name)) = path.rsplit_once('/') else {
        return false;
    };
    KIT_DIRS.contains(&dir)
        && file_name_ok(name)
        && name.len() <= 96
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-_@".contains(c))
}

/// A file that a kit writes in a builder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KitFile {
    /// Its whole path, which [`kit_path_ok`] accepts.
    pub path: String,
    /// Its permissions: 0644, or 0755 for a program.
    pub mode: u32,
    pub data: Vec<u8>,
}

impl KitFile {
    /// Returns whether its path, its permissions and its size are allowed.
    pub fn ok(&self) -> bool {
        kit_path_ok(&self.path)
            && (self.mode == 0o644 || self.mode == 0o755)
            && self.data.len() <= MAX_KIT_FILE
    }
}

/// The folder for the downloads of kits. Each has a folder of its own in it.
pub const KIT_FETCH_DIR: &str = "/opt/sealedoff-kits";
/// The largest download of a kit, in bytes.
pub const MAX_KIT_FETCH: u64 = 512 * 1024 * 1024;
/// The most downloads in one `KitFetch`, added and removed together.
pub const MAX_KIT_FETCHES: usize = 4;

/// Returns whether `n` can be the name of a download's folder: up to 32 lower-case letters, digits
/// and `-`, beginning with a letter.
pub fn kit_fetch_name_ok(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 32
        && n.starts_with(|c: char| c.is_ascii_lowercase())
        && n.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// What is done with a download once its size and hash are right.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum FetchForm {
    /// It is a `.tar.gz`, and is unpacked into its folder.
    Archive,
    /// It is one program, and is kept as `<folder>/<name>` and made executable.
    Program,
    /// It is one file to read, and is kept as `<folder>/<name>`.
    Data,
}

/// A file that a kit downloads in a builder.
///
/// Its address, size and SHA-256 are part of the signed app, so nothing else can take its place.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KitFetch {
    /// The name of its folder in [`KIT_FETCH_DIR`].
    pub name: String,
    /// Its one exact address, over HTTPS.
    pub url: String,
    /// Its SHA-256 in lower-case hexadecimal.
    pub sha256: String,
    /// Its size in bytes.
    pub size: u64,
    pub form: FetchForm,
}

impl KitFetch {
    /// Returns whether every field has its form: an HTTPS address without quotation marks, dollar
    /// signs or backslashes, a whole hash, and a size within the limit.
    pub fn ok(&self) -> bool {
        let host = self
            .url
            .strip_prefix("https://")
            .and_then(|r| r.split('/').next())
            .unwrap_or("");
        kit_fetch_name_ok(&self.name)
            && host_name_ok(host)
            && url_ok(&self.url)
            && !self.url.contains(['\'', '"', '`', '$', '\\'])
            && self.sha256.len() == 64
            && self
                .sha256
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
            && (1..=MAX_KIT_FETCH).contains(&self.size)
    }
}

/// Returns whether `p` names a GitHub project as `owner/name`.
///
/// Only GitHub's own characters are allowed, and nothing that a shell, a path or git could take for
/// something else. The function `project_ok` in `crates/spacefile/src/card.rs` is a copy: that
/// crate has another licence, so it uses nothing from this one. A test checks that the two agree.
pub fn project_ok(p: &str) -> bool {
    let owner = |s: &str| {
        (1..=39).contains(&s.len())
            && !s.starts_with('-')
            && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    let name = |s: &str| {
        (1..=100).contains(&s.len())
            && !s.starts_with(['-', '.'])
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    p.split_once('/').is_some_and(|(o, n)| owner(o) && name(n))
}
