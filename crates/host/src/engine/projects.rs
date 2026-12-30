// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The commands for bringing a project from the Mac into a Space.
//!
//! The user chooses the folder in the Mac's own chooser, which the engine opens, so the app can't name
//! one, and never learns where it is. Nothing is copied before the user said yes in the engine's own
//! window, which says what was counted (`project_go` in `control/sure.rs`).
//!
//! Where it fits:
//! - Called by the page, which asks for [`projects`] while one is on its way.
//! - The copy is in `crates/desktop-macos/src/projects.rs`.

use super::errors::{explain, keyed, Res};
use super::{engine, state_dir};
use crate::control::sure;
use crate::shell::Shared;
use crate::util::{blocking, on_main};
use sealedoff_command::command;
use sealedoff_desktop_macos::projects::View;
use sealedoff_platform_macos::files;

/// Returns the projects on their way, each with how far it is.
#[command]
pub(super) fn projects(app: Shared<'_>) -> Vec<View> {
    app.desktop.projects()
}

/// Shows the Mac's folder chooser, and counts what is in the folder, for Space `id`. This is *Bring a
/// project from your Mac*. Returns the project's number, or nothing if the user cancelled.
#[command]
pub(super) async fn project_choose(app: Shared<'_>, id: String) -> Res<Option<u64>> {
    let space = id.clone();
    let (takes, name) = engine(app, move |m| {
        let name = m.space(&space).map(|r| r.name.clone());
        Ok((m.takes_project(&space), name.unwrap_or_default()))
    })
    .await?;
    if !takes {
        return Err(keyed("project.notHere", "", &name));
    }
    let d = app.desktop.clone();
    let message = d.strings.t("kits.bring.mac", &[]);
    let chosen = on_main(app, move || files::ask_for_folder(&message)).await?;
    let Some(folder) = chosen else {
        return Ok(None);
    };
    blocking(move || {
        d.project_look(&id, folder, &sealedoff_engine::home(), &state_dir())
            .map(Some)
            .map_err(explain)
    })
    .await
}

/// Counts project `project` again, with the folders that can be made again (`on`) or without them.
/// This is *Copy them too*.
#[command]
pub(super) async fn project_all(app: Shared<'_>, project: u64, on: bool) -> Res<()> {
    let d = app.desktop.clone();
    blocking(move || {
        d.project_all(project, &sealedoff_engine::home(), &state_dir(), on)
            .map_err(explain)
    })
    .await
}

/// Copies project `project` into its Space, once the user said yes to what was counted. Returns at
/// once: the page follows it with [`projects`].
#[command]
pub(super) async fn project_go(app: Shared<'_>, project: u64) -> Res<()> {
    let d = app.desktop.clone();
    engine(app, move |_| {
        // The yes was for these very numbers. The project is taken in the same step, so that the app
        // can't have it counted again in between.
        let taken = d.project_take(project, |v| sure::agreed(&sure::bringing(v)));
        Ok(taken.map(|t| (d, t)))
    })
    .await?
    .map(|(d, taken)| {
        std::thread::spawn(move || d.project_go(taken));
    })
    .ok_or_else(|| keyed("error.cancelled", "", ""))
}

/// Stops project `project`, or puts it away before it began. Nothing of it stays in the Space.
#[command]
pub(super) fn project_stop(app: Shared<'_>, project: u64) {
    app.desktop.project_stop(project)
}
