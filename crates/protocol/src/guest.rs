// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Names the paths and answers that several programs inside a Space share.
//!
//! The paths are on the disk of every template and every Space, so they are part of the format:
//! changing one would stop existing Spaces from working.
//!
//! Where it fits:
//! - Used by the agent (`crates/guest-agent`), Files (`crates/guest-files`) and the test window
//!   (`crates/guest-check`).

/// The home of the Space's user, on the Space's own disk.
///
/// The user is not root, although the path is root's usual home: they have the uid 1000. The path
/// stays because the apps of existing Spaces have written it into their files.
pub const HOME: &str = "/root";

/// The agent's program. Apps start it too, as the Space's user, to open a file or link elsewhere or
/// to send a file.
pub const AGENT: &str = "/sbin/sealedoff-agent";

/// What `sealedoff-agent send` prints when it refuses a selection of more than
/// [`crate::MAX_SEND_ENTRIES`] files and folders. When the send was offered, it prints how many
/// things were left out, as a number.
pub const TOO_MANY: &str = "too-many";
/// What `sealedoff-agent send` prints when nothing in the selection can be sent, because it holds
/// only links or files that can't be read.
pub const NOTHING_TO_SEND: &str = "nothing-to-send";
