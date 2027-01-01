// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The commands for snapshots, for Spaces that forget their files, and for throwaways.
//!
//! A snapshot is a copy of a Space's files from an earlier moment. It can only be taken or put back
//! while the Space's disk is closed, so a running Space is stopped first.
//!
//! Where it fits:
//! - Called by the page. [`snapshot_now`] and [`restore_now`] are also used by `kits.rs` and by
//!   `control/acts/doing.rs`.
//! - The copies are made in `crates/engine/src/snapshots.rs`.

use super::engine;
use super::errors::{explain, Refused, Res};
use super::lifecycle::busy;
use crate::shell::Shared;
use crate::util::blocking;
use sealedoff_command::command;
use sealedoff_desktop_macos::Desktop;
use std::sync::Arc;

/// Returns a Space's snapshots, newest first, each with the reason it was taken.
#[command]
pub(super) async fn snapshots(
    app: Shared<'_>,
    id: String,
) -> Res<Vec<sealedoff_engine::snapshots::SnapshotInfo>> {
    let d = app.desktop.clone();
    crate::shell::spawn_blocking(move || d.engine.lock().unwrap().snapshots(&id))
        .await
        .map_err(Refused::other)
}

/// Takes a snapshot of a Space. This is *Take a snapshot*. An open Space is stopped, and the
/// snapshot is taken as it stops.
#[command]
pub(super) async fn take_snapshot(app: Shared<'_>, id: String) -> Res<()> {
    let i = id.clone();
    busy(app, &id, "busy.stopping", None, move |d| {
        snapshot_now(&d, &i)
    })
    .await
}

/// Saves a copy of Space `id`'s files as they are now. A running Space is stopped for it.
pub(crate) fn snapshot_now(d: &Arc<Desktop>, id: &str) -> Res<()> {
    use sealedoff_engine::snapshots::Reason;
    if d.space(id).is_some() {
        return d
            .lock_with(id, Some(Reason::Manual))
            .map_err(|e| explain(e.into()));
    }
    d.engine
        .lock()
        .unwrap()
        .take_snapshot(id, Reason::Manual)
        .map(|_| ())
        .map_err(|e| explain(e.into()))
}

/// Puts a snapshot back. The Space is stopped, and what it holds now is kept as a snapshot first.
#[command]
pub(super) async fn restore_snapshot(app: Shared<'_>, id: String, name: String) -> Res<()> {
    let i = id.clone();
    busy(app, &id, "busy.restoring", None, move |d| {
        restore_now(&d, &i, &name)
    })
    .await
}

/// Stops Space `id` if it is open, and puts its snapshot `name` back.
pub(crate) fn restore_now(d: &Arc<Desktop>, id: &str, name: &str) -> Res<()> {
    if d.space(id).is_some() {
        d.lock_with(id, None).map_err(|e| explain(e.into()))?;
    }
    d.engine
        .lock()
        .unwrap()
        .restore_snapshot(id, name)
        .map(|_| ())
        .map_err(|e| explain(e.into()))
}

/// Pins a snapshot, so that it is not deleted with age, or unpins it.
#[command]
pub(super) async fn pin_snapshot(
    app: Shared<'_>,
    id: String,
    name: String,
    pinned: bool,
) -> Res<()> {
    engine(app, move |m| m.pin_snapshot(&id, &name, pinned)).await
}

/// Sets how many snapshots Space `id` keeps by the hour, the day and the week. Those that are no
/// longer kept are deleted at once.
#[command]
pub(super) async fn set_retention(
    app: Shared<'_>,
    id: String,
    hours: u32,
    days: u32,
    weeks: u32,
) -> Res<()> {
    let r = sealedoff_engine::snapshots::Retention { hours, days, weeks };
    engine(app, move |m| m.set_retention(&id, r)).await
}

/// Opens a new throwaway with `app_id` open in it, and returns its id. This needs no Touch ID.
#[command]
pub(super) async fn new_throwaway(app: Shared<'_>, app_id: Option<String>) -> Res<String> {
    let d = app.desktop.clone();
    blocking(move || {
        d.throwaway(app_id.as_deref(), None).map_err(|e| {
            eprintln!(
                "SealedOff: a throwaway did not open: {}",
                sealedoff_desktop_macos::for_log(&e)
            );
            explain(e)
        })
    })
    .await
}

/// Stops a Space that forgets, which closes every window and erases its files. This is *Forget
/// now*.
#[command]
pub(super) async fn forget_now(app: Shared<'_>, id: String) -> Res<()> {
    let d = app.desktop.clone();
    blocking(move || d.stop(&id).map_err(|e| explain(e.into()))).await
}

/// Turns *Erase its files each time it stops* on or off (SP-3). Turning it on deletes the Space's
/// snapshots.
#[command]
pub(super) async fn set_forgets(app: Shared<'_>, id: String, on: bool) -> Res<()> {
    let d = app.desktop.clone();
    let i = id.clone();
    engine(app, move |m| m.set_forgets(&id, on).map(|_| ())).await?;
    d.restyle(&i);
    Ok(())
}

/// Turns *Open links in a new throwaway* on or off (PO-3). A running Space is told at once.
#[command]
pub(super) async fn set_links_to_throwaway(app: Shared<'_>, id: String, on: bool) -> Res<()> {
    let d = app.desktop.clone();
    let i = id.clone();
    engine(app, move |m| m.set_links_to_throwaway(&id, on)).await?;
    crate::shell::spawn_blocking(move || d.link_rule(&i))
        .await
        .map_err(Refused::other)
}
