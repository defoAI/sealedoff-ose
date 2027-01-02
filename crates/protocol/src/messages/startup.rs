// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Defines what the messages about a Space's start-up script carry.
//!
//! A start-up script is a small folder of files that the Mac keeps for a Space. At a start the Mac
//! hands the folder to the agent, which runs its file `run` as root before the Space's apps open.
//! The folder may also hold a file `check`, which the agent runs as the Space's ordinary user when
//! asked, so that whoever wrote the script can see that what it set up works. The Mac never sends a
//! command line: it names one of these two files by [`StartupWhat`].
//!
//! What a script prints is the Space's own word. It is shown to whoever asks for it, and nothing
//! rests on it.
//!
//! Where it fits:
//! - `crates/guest-agent/src/startup.rs` keeps the folder, runs the two files and answers.
//! - `crates/engine/src/startup.rs` keeps the folder on the Mac and decides whether it may run, and
//!   `crates/engine/src/session.rs` sends these messages.

use super::project::project_path_ok;
use serde::{Deserialize, Serialize};

/// The ability to take and run a start-up script (`StartupFile`, `StartupRun`, `StartupAsk`).
pub const ABILITY_STARTUP: &str = "startup";

/// The ability to take a start-up folder as a Space file brought it, packed (`StartupPacked`).
pub const ABILITY_STARTUP_PACKED: &str = "startup-packed";

/// The name under which a packed folder is handed over, as the one file there is.
pub const STARTUP_PACKED: &str = "packed";

/// The file of the folder that is run as root at a start.
pub const STARTUP_RUN: &str = "run";

/// The file of the folder that is run as the ordinary user, when asked.
pub const STARTUP_CHECK: &str = "check";

/// The most files a start-up folder may hold.
pub const MAX_STARTUP_FILES: usize = 256;

/// The most bytes the files of a start-up folder may have together. A server that is one program
/// fits; a set of images does not, and is fetched or built by the script.
pub const MAX_STARTUP_BYTES: u64 = 16 << 20;

/// The most of what one run prints that is kept. What comes after it is dropped, and the answer says
/// so.
pub const MAX_STARTUP_OUTPUT: usize = 1 << 20;

/// The longest a run may be given, in seconds.
pub const MAX_STARTUP_WITHIN: u32 = 3600;

/// Which file of the folder a message is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StartupWhat {
    /// `run`, as root.
    Script,
    /// `check`, as the ordinary user.
    Check,
}

/// How a run is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum StartupState {
    /// It was not asked for since the Space started.
    NotRun,
    Running,
    /// It ended by itself; `exit` has its status.
    Ended,
    /// It took longer than it was given, and everything it had started was ended.
    TimedOut,
    /// It could not be started: the file is missing, or may not be run, or the folder is not there.
    NotStarted,
}

/// Returns whether `path` may be a file of a start-up folder: names with `/` between them.
pub fn startup_path_ok(path: &str) -> bool {
    project_path_ok(path)
}

/// Returns whether `mode` is one a file of a start-up folder may have: read by all, and run or not.
pub fn startup_mode_ok(mode: u32) -> bool {
    mode == 0o644 || mode == 0o755
}
