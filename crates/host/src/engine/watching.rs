// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The commands that show what runs now: the windows of each Space, and how much of the Mac each VM
//! uses.
//!
//! What is open in a Space can be private. Titles, sites and pictures are handed to the page only
//! if [`may_name`] allows it.
//!
//! Where it fits:
//! - Called by the page, for *What's running* and for the *Now* section of a Space's page. The menu
//!   bar panel uses [`may_name`] too.
//! - `mod.rs` starts the [`sampler`]. The samples are kept by `crates/engine/src/monitor.rs`.

use super::engine;
use super::errors::{explain, Refused, Res};
use crate::shell::Shared;
use crate::spaces;
use crate::util::blocking;
use sealedoff_command::command;
use sealedoff_engine::SpaceManager;
use std::collections::HashMap;
use std::sync::Arc;

/// Returns what runs now: the last minute of every VM, as sampled by [`sampler`], and the windows
/// and apps of the open Spaces. Nothing read here has to wait for a build.
#[command]
pub(super) async fn running(app: Shared<'_>) -> Res<spaces::Running> {
    let d = app.desktop.clone();
    let monitor = app.monitor.clone();
    let hide = app.settings_now().hide_details;
    crate::shell::spawn_blocking(move || {
        let vms = monitor.snapshot();
        let mut windows = HashMap::new();
        let mut launched = HashMap::new();
        for v in &vms {
            if v.kind == sealedoff_engine::monitor::Kind::Space {
                if let Some(view) = d.space(&v.subject) {
                    let named = may_name(&d.engine.lock().unwrap(), &v.subject, hide);
                    windows.insert(
                        v.subject.clone(),
                        spaces::RunningWindows::of(view.window_titles(), named),
                    );
                    launched.insert(v.subject.clone(), view.launched());
                }
            }
        }
        spaces::Running {
            cores: sealedoff_hypervisor::usage::cores(),
            memory: sealedoff_hypervisor::usage::host_memory(),
            vms,
            windows,
            launched,
        }
    })
    .await
    .map_err(Refused::other)
}

/// Returns whether the windows and sites of Space `id` may be named and pictured on its own page
/// now. They may not while details are hidden or the Space is paused, and never for a Space that
/// may not be remembered.
pub(crate) fn may_name(m: &SpaceManager, id: &str, hide: bool) -> bool {
    !hide && !m.is_paused(id) && m.space(id).is_some_and(spaces::can_remember)
}

/// Returns what the *Now* section of Space `id`'s page shows: its open windows, and the sites it is
/// connected to. The page asks for this only while that section is on the screen.
#[command]
pub(super) async fn space_now(app: Shared<'_>, id: String) -> Res<spaces::Now> {
    let d = app.desktop.clone();
    let hide = app.settings_now().hide_details;
    blocking(move || {
        let (named, net) = {
            let m = d.engine.lock().unwrap();
            let net = m.connections(&id).map_err(|e| explain(e.into()))?;
            (may_name(&m, &id, hide), net)
        };
        let windows = d.space(&id).map(|v| v.open_windows()).unwrap_or_default();
        Ok(spaces::Now {
            named,
            windows: spaces::now_windows(windows, named),
            sites: spaces::now_sites(&net.connections, named),
            id,
        })
    })
    .await
}

/// Returns a small picture of one open window: its width and height, then the bare pixels. Fails if
/// the window may not be named. The app keeps no copy.
#[command]
pub(super) async fn window_picture(
    app: Shared<'_>,
    id: String,
    window: u32,
) -> Res<crate::call::Bytes> {
    let d = app.desktop.clone();
    let hide = app.settings_now().hide_details;
    crate::shell::spawn_blocking(move || picture_of(&d, &id, window, hide))
        .await
        .map_err(Refused::other)?
        .map(crate::call::Bytes)
        .ok_or_else(|| "none".into())
}

/// Returns the picture of window `window` of Space `id`, or `None` if it may not be named or has
/// closed.
pub(crate) fn picture_of(
    d: &sealedoff_desktop_macos::Desktop,
    id: &str,
    window: u32,
    hide: bool,
) -> Option<Vec<u8>> {
    if !may_name(&d.engine.lock().unwrap(), id, hide) {
        return None;
    }
    Some(d.space(id)?.picture(window)?.to_bytes())
}

/// Brings one open window of Space `id` to the front. Returns false if it has just closed.
#[command]
pub(super) async fn show_window(app: Shared<'_>, id: String, window: u32) -> Res<bool> {
    let d = app.desktop.clone();
    crate::shell::spawn_blocking(move || d.focus_window(&id, window))
        .await
        .map_err(Refused::other)
}

/// Starts the thread that samples every running VM's processors, memory, disk and network once a
/// second. The monitor has a lock of its own, so this never waits for the engine.
pub(super) fn sampler(monitor: Arc<sealedoff_engine::monitor::Monitor>) {
    std::thread::Builder::new()
        .name("monitor".into())
        .spawn(move || loop {
            monitor.sample();
            std::thread::sleep(std::time::Duration::from_secs(1));
        })
        .expect("the monitor thread");
}

/// Tells the user, with a notification, when a Space begins to wait because the Mac's disk is full. Its
/// windows stand still then, and nothing in them could say why.
pub(super) fn room_watch(desktop: &Arc<sealedoff_desktop_macos::Desktop>) {
    let d = desktop.clone();
    let watch = move || {
        let mut told = std::collections::HashSet::new();
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let waits: Vec<(String, String)> = {
                let m = d.engine.lock().unwrap();
                let all = m
                    .running_ids()
                    .into_iter()
                    .filter(|id| m.waits_for_room(id));
                all.filter_map(|id| m.space(&id).map(|r| (id.clone(), r.name.clone())))
                    .collect()
            };
            told.retain(|id| waits.iter().any(|(w, _)| w == id));
            for (id, name) in waits {
                if told.insert(id.clone()) {
                    let vars = [("space", name.as_str())];
                    crate::notify::show(
                        &format!("sealedoff.room.{id}"),
                        &d.strings.t("room.title", &[]),
                        &d.strings.t("room.body", &vars),
                        "",
                    );
                }
            }
        }
    };
    if let Err(e) = std::thread::Builder::new().name("room".into()).spawn(watch) {
        eprintln!("SealedOff: nobody is told when the Mac's disk is full: {e}");
    }
}

/// Gives a Space that is short of memory the next larger size. This is *Give it more*.
#[command]
pub(super) async fn give_more_memory(app: Shared<'_>, id: String) -> Res<()> {
    engine(app, move |m| m.give_more_memory(&id)).await
}

/// Marks the notice about a Space's memory as read.
#[command]
pub(super) async fn memory_read(app: Shared<'_>, id: String) -> Res<()> {
    engine(app, move |m| {
        m.memory_read(&id);
        Ok(())
    })
    .await
}
