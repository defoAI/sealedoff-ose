// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The commands for sending files from one Space to another, or to the Mac.
//!
//! A send begins in a Space or in Finder, and waits until the user picks where it goes in the send
//! sheet. These commands are the buttons of that sheet.
//!
//! Where it fits:
//! - Called by the page. `mod.rs` brings the window forward when a send begins.
//! - The sends themselves are in `crates/desktop-macos/src/sends/`.

use super::errors::{explain, Res};
use crate::shell::Shared;
use crate::util::blocking;
use sealedoff_command::command;

/// Sets whether the place and time are removed from pictures before they are sent. The sheet offers
/// this when the target is a persona.
#[command]
pub(super) fn send_clean(app: Shared<'_>, id: u64, clean: bool) -> Res<()> {
    app.desktop.send_clean(id, clean).map_err(explain)
}

/// Returns the sends the sheet shows.
#[command]
pub(super) fn sends(app: Shared<'_>) -> Vec<sealedoff_desktop_macos::sends::SendView> {
    app.desktop.sends()
}

/// Returns the places send `id` could go to, each with what the policy says about it.
#[command]
pub(super) async fn send_targets(
    app: Shared<'_>,
    id: u64,
) -> Res<Vec<sealedoff_desktop_macos::sends::Check>> {
    let d = app.desktop.clone();
    blocking(move || d.send_targets(id).map_err(explain)).await
}

/// Sends `id` to `target`, which the user picked and, where asked, said yes to. With `always`, this
/// pair of source and target is not asked about again.
///
/// Returns at once: the sheet follows the send with [`sends`].
#[command]
pub(super) fn send_go(
    app: Shared<'_>,
    id: u64,
    target: sealedoff_desktop_macos::sends::Target,
    always: bool,
) {
    let d = app.desktop.clone();
    std::thread::spawn(move || {
        let agreed =
            crate::control::sure::agreed(&crate::control::sure::sending(id, &target, always));
        if let Err(e) = d.send_go(id, target, always, agreed) {
            eprintln!("SealedOff: send {id}: {e}");
        }
    });
}

/// Drops send `id` before anything was read. This is *Don't copy*, or closing the sheet.
#[command]
pub(super) fn send_decline(app: Shared<'_>, id: u64) {
    app.desktop.send_decline(id)
}

/// Cancels send `id` while it is under way. The target keeps nothing, the source everything.
#[command]
pub(super) fn send_cancel(app: Shared<'_>, id: u64) {
    app.desktop.send_cancel(id)
}

/// Sets whether files from the Mac are copied or moved, before they are sent.
#[command]
pub(super) fn send_mode(app: Shared<'_>, id: u64, mode: sealedoff_protocol::SendMode) -> Res<()> {
    app.desktop.send_mode(id, mode).map_err(explain)
}

/// Shows the files of a finished send, in the Space's Files or in Finder.
#[command]
pub(super) async fn send_show(app: Shared<'_>, id: u64) -> Res<()> {
    let d = app.desktop.clone();
    blocking(move || d.send_show(id).map_err(explain)).await
}
