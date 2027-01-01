// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Says what a project may hold that the user brings from the Mac into a Space.
//!
//! Unlike a send, a project keeps its hidden files, its links, and which files may be run. The Mac
//! leaves out what these rules don't allow, and the Space's agent checks every entry again.
//!
//! Where it fits:
//! - `crates/engine/src/project/mod.rs` reads a project with these rules, and
//!   `crates/guest-agent/src/project.rs` writes it.

use super::text::{file_name_ok, sneaky, MAX_FILE_NAME};
use serde::{Deserialize, Serialize};

/// The folder in a Space's home that projects are in.
pub const PROJECTS: &str = "projects";
/// The most files, folders and links in a project.
pub const MAX_PROJECT_ENTRIES: u64 = 200_000;
/// The most bytes in a project: as many as its packer takes.
pub const MAX_PROJECT_BYTES: u64 = 8 << 30;
/// How many names a path in a project may have.
pub const MAX_PROJECT_DEPTH: usize = 64;
/// The longest path in a project, and the longest target of a link, in bytes.
pub const MAX_PROJECT_PATH: usize = 1024;

/// The ability to take a project that comes from the Mac (`ProjectStart`).
pub const ABILITY_PROJECT: &str = "project";
/// The ability to get ready for a pause and to be told the time after it (`WriteOut`, `Clock`).
pub const ABILITY_PAUSE: &str = "pause";
/// The most abilities that an agent may name.
pub const MAX_ABILITIES: usize = 32;

/// Returns whether `a` may be the name of an ability: up to 24 lower-case letters and `-`.
pub fn ability_ok(a: &str) -> bool {
    (1..=24).contains(&a.len()) && a.bytes().all(|c| c.is_ascii_lowercase() || c == b'-')
}

/// How the arrival of a project ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProjectEnd {
    /// It is in [`PROJECTS`] under this name.
    There { name: String },
    /// The home has no room for it. Nothing of it is left.
    NoRoom,
    /// It was not what was promised, or could not be written. Nothing of it is left.
    Failed,
}

impl ProjectEnd {
    /// Returns whether the name, if there is one, is plain.
    pub fn ok(&self) -> bool {
        match self {
            ProjectEnd::There { name } => file_name_ok(name),
            ProjectEnd::NoRoom | ProjectEnd::Failed => true,
        }
    }
}

/// Returns whether `n` may be a name in a project. It may begin with a dot, but is not `.` or `..`,
/// and has no slash, no control character and nothing that can't be seen.
pub fn project_name_ok(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= MAX_FILE_NAME
        && n != "."
        && n != ".."
        && !n.contains('/')
        && !n.chars().any(|c| c.is_control() || sneaky(c))
}

/// Returns whether `path` may be a path in a project: names with `/` between them.
pub fn project_path_ok(path: &str) -> bool {
    path.len() <= MAX_PROJECT_PATH
        && path.split('/').count() <= MAX_PROJECT_DEPTH
        && path.split('/').all(project_name_ok)
}

/// Returns whether a link at `path` may point to `to`: it must stay inside the project.
///
/// The target has to be relative, and may go up only at its beginning. A `..` after a name could go
/// up from wherever another link leads, so such a target can't be judged by reading it.
pub fn project_link_ok(path: &str, to: &str) -> bool {
    if to.is_empty() || to.len() > MAX_PROJECT_PATH || to.starts_with('/') {
        return false;
    }
    let (mut up, mut down) = (0, false);
    for part in to.split('/') {
        match part {
            "" | "." => {}
            ".." if down => return false,
            ".." => up += 1,
            name if project_name_ok(name) => down = true,
            _ => return false,
        }
    }
    up <= path.matches('/').count()
}

/// Returns whether an entry may be in a project: its path, and where it points if it is a link. For
/// the unpacker, which has both as bytes.
pub fn project_entry_ok(path: &[u8], to: Option<&[u8]>) -> bool {
    let Ok(path) = std::str::from_utf8(path) else {
        return false;
    };
    project_path_ok(path)
        && to.is_none_or(|to| std::str::from_utf8(to).is_ok_and(|to| project_link_ok(path, to)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_stays_inside_the_project() {
        for (path, to) in [
            ("l", "a"),
            ("l", "."),
            ("l", "a/b/"),
            ("a/b/l", "../../c"),
            ("a/l", "../.env"),
        ] {
            assert!(project_link_ok(path, to), "{path} -> {to}");
        }
        for (path, to) in [
            ("l", ""),
            ("l", "/etc/passwd"),
            ("l", ".."),
            ("l", "../x"),
            ("a/b/l", "../../../x"),
            // `a` may be a link itself, so nobody can tell where this goes.
            ("b/l", "a/../../x"),
            ("l", "a\nb"),
            ("l", "a\u{202E}b"),
        ] {
            assert!(!project_link_ok(path, to), "{path} -> {to:?}");
        }
    }

    #[test]
    fn a_leading_dot_is_all_that_is_newly_allowed() {
        for ok in [".git", "-rf", "ガイド", "a\\b", "..."] {
            assert!(project_path_ok(ok), "{ok}");
        }
        for bad in [
            "",
            ".",
            "..",
            "a//b",
            "/a",
            "a/",
            "a/../b",
            "a\0",
            "a\u{200B}",
        ] {
            assert!(!project_path_ok(bad), "{bad:?}");
        }
        assert!(project_path_ok(&["d"; MAX_PROJECT_DEPTH].join("/")));
        assert!(!project_path_ok(&["d"; MAX_PROJECT_DEPTH + 1].join("/")));
        assert!(!project_entry_ok(b"\xff", None));
    }
}
