// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Plans the `dscl` commands that make and delete a hidden macOS user for each Space.
//!
//! **The app does not use this and does not ship it.** In the app every VM process runs as the
//! signed-in user. What keeps it from another Space's disk is its sandbox, the secret name of the
//! disk, and the check of who connects.
//!
//! This is for the developer's CLI run as root. Each Space's VM process then runs as a user of its
//! own, and its disk sockets belong to that user, so another Space's process can't open them even
//! after an escape from the VM.
//!
//! How it works:
//! 1. [`Directory`] holds which users and groups the Mac has already.
//! 2. [`plan_create`], [`undo_create`] and [`plan_delete`] return commands and run nothing, so they
//!    can be tested without changing the Mac.
//!
//! Where it fits:
//! - `main.rs` is the program `sealedoff-helper`, which reads the directory and runs or prints the
//!   commands.
//! - `crates/engine/src/accounts.rs` looks the users up, with the same names as [`user_name`].

/// macOS's tool for users and groups, by its full path: a program that runs as root must not look
/// for it in `PATH`.
pub const DSCL: &str = "/usr/bin/dscl";

/// The user ids for Spaces. macOS keeps ids below 500 for system accounts, and macOS 27 leaves
/// these unused.
pub const UID_RANGE: std::ops::RangeInclusive<u32> = 460..=499;
/// The group that all Spaces' users belong to. Their names begin with it too.
pub const GROUP: &str = "_sealedoff";
/// The id of [`GROUP`].
pub const GID: u32 = 460;

/// Why no commands could be planned.
#[derive(Debug, PartialEq, Eq)]
pub enum PlanError {
    BadSpaceId(String),
    NoFreeUid,
    /// The Space's user is there already.
    Exists(String),
    /// The Space has no user to delete.
    NotFound(String),
}

impl std::fmt::Display for PlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PlanError::BadSpaceId(id) => write!(
                f,
                "space id {id:?}: lower-case letters, digits and dashes, 1–24 characters"
            ),
            PlanError::NoFreeUid => write!(
                f,
                "no free uid in {}–{}",
                UID_RANGE.start(),
                UID_RANGE.end()
            ),
            PlanError::Exists(u) => write!(f, "{u} already exists"),
            PlanError::NotFound(u) => write!(f, "{u} does not exist"),
        }
    }
}

/// Returns the name of a Space's user: `_sealedoff_<id>`, with underscores for the dashes. Fails if
/// the id has other characters than a Space's id may have, because it becomes part of a command and
/// a path.
pub fn user_name(space_id: &str) -> Result<String, PlanError> {
    let ok = !space_id.is_empty()
        && space_id.len() <= 24
        && space_id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !space_id.starts_with('-');
    if !ok {
        return Err(PlanError::BadSpaceId(space_id.into()));
    }
    Ok(format!("{GROUP}_{}", space_id.replace('-', "_")))
}

/// The users (name and id) that this Mac has, and whether it has the group [`GROUP`].
#[derive(Debug, Default, Clone)]
pub struct Directory {
    pub users: Vec<(String, u32)>,
    pub group_exists: bool,
}

impl Directory {
    /// Reads the output of `dscl . -list /Users UniqueID`. Lines without a name and a number are
    /// skipped.
    pub fn parse_users(text: &str) -> Vec<(String, u32)> {
        text.lines()
            .filter_map(|l| {
                let mut f = l.split_whitespace();
                Some((f.next()?.to_string(), f.next()?.parse().ok()?))
            })
            .collect()
    }

    /// Returns whether the output of `dscl . -list /Groups` contains [`GROUP`].
    pub fn has_group(text: &str) -> bool {
        text.lines().any(|l| l.trim() == GROUP)
    }
}

/// Returns one `dscl` command for this Mac's own directory.
fn dscl(args: &[&str]) -> Vec<String> {
    [DSCL, "."]
        .iter()
        .chain(args)
        .map(|s| s.to_string())
        .collect()
}

/// Returns the lowest id in [`UID_RANGE`] that no user has.
pub fn free_uid(dir: &Directory) -> Result<u32, PlanError> {
    UID_RANGE
        .clone()
        .find(|uid| !dir.users.iter().any(|(_, u)| u == uid))
        .ok_or(PlanError::NoFreeUid)
}

/// Returns the name and the id of the new user for a Space, and the commands that make it. The
/// first time they also make the group.
pub fn plan_create(
    space_id: &str,
    dir: &Directory,
) -> Result<(String, u32, Vec<Vec<String>>), PlanError> {
    let name = user_name(space_id)?;
    if dir.users.iter().any(|(n, _)| *n == name) {
        return Err(PlanError::Exists(name));
    }
    let uid = free_uid(dir)?;
    let path = format!("/Users/{name}");
    // The group, if this is the first Space.
    let mut cmds = Vec::new();
    if !dir.group_exists {
        let g = format!("/Groups/{GROUP}");
        cmds.push(dscl(&["-create", &g]));
        cmds.push(dscl(&["-create", &g, "PrimaryGroupID", &GID.to_string()]));
        cmds.push(dscl(&["-create", &g, "RealName", "SealedOff Spaces"]));
    }
    // The user: hidden, without a shell, a home folder or a password.
    let uid_s = uid.to_string();
    let gid_s = GID.to_string();
    let real = format!("SealedOff Space {space_id}");
    for args in [
        vec!["-create", &path],
        vec!["-create", &path, "UniqueID", &uid_s],
        vec!["-create", &path, "PrimaryGroupID", &gid_s],
        vec!["-create", &path, "UserShell", "/usr/bin/false"],
        vec!["-create", &path, "NFSHomeDirectory", "/var/empty"],
        vec!["-create", &path, "RealName", &real],
        vec!["-create", &path, "IsHidden", "1"],
        vec!["-create", &path, "Password", "*"],
    ] {
        cmds.push(dscl(&args));
    }
    Ok((name, uid, cmds))
}

/// Returns the commands that remove what a failed creation left behind. A user that was made only
/// in part might be able to log in, and would count as existing. `dir` is the directory before the
/// creation: a group that was there then stays.
pub fn undo_create(space_id: &str, dir: &Directory) -> Result<Vec<Vec<String>>, PlanError> {
    let name = user_name(space_id)?;
    let mut cmds = vec![dscl(&["-delete", &format!("/Users/{name}")])];
    if !dir.group_exists {
        cmds.push(dscl(&["-delete", &format!("/Groups/{GROUP}")]));
    }
    Ok(cmds)
}

/// Returns the commands that delete a Space's user. The group stays for the other Spaces.
pub fn plan_delete(space_id: &str, dir: &Directory) -> Result<Vec<Vec<String>>, PlanError> {
    let name = user_name(space_id)?;
    if !dir.users.iter().any(|(n, _)| *n == name) {
        return Err(PlanError::NotFound(name));
    }
    Ok(vec![dscl(&["-delete", &format!("/Users/{name}")])])
}
