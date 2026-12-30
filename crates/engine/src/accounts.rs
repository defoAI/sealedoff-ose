// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Finds the system account of a Space.
//!
//! When the engine runs as root, each Space has an account of its own, `_sealedoff_<id>`. The
//! Space's VM process runs as that account, and no other account may open the Space's disk sockets.
//! When the engine runs as the user, as in the app, there are no such accounts.
//!
//! Where it fits:
//! - The accounts are created by the privileged helper, `crates/helper-apple`.
//! - `start.rs`, `macs.rs` and `appliances/chain.rs` look them up before they serve a disk.

/// Returns the name of the account for a Space id. The privileged helper uses the same names:
/// dashes become underscores.
pub fn name(space_id: &str) -> String {
    format!("_sealedoff_{}", space_id.replace('-', "_"))
}

/// Returns the id of the Space that a VM belongs to. A Space's own VM has the Space's id; an
/// appliance's VM is named `<space>.<kind>` and runs as that Space's account.
pub fn space_of(vm: &str) -> &str {
    vm.split('.').next().unwrap_or(vm)
}

/// Returns the uid and gid of the Space's account, if the helper has created it.
pub fn lookup(space_id: &str) -> Option<(u32, u32)> {
    lookup_user(&name(space_id))
}

/// Returns the uid and gid of the account called `user`, if there is one.
pub fn lookup_user(user: &str) -> Option<(u32, u32)> {
    crate::host::account_named(user).map(|a| (a.uid, a.gid))
}

/// Returns whether this program runs as root. Only then does each Space have an account of its own.
pub fn running_as_root() -> bool {
    // SAFETY: `geteuid` takes no arguments and always succeeds.
    unsafe { libc::geteuid() == 0 }
}
