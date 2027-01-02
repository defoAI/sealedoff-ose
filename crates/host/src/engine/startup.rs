// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The commands for a Space's start-up script.
//!
//! The user chooses the folder in the Mac's own chooser, which the engine opens, so the app can't name
//! one. The script is off until the user said yes in the engine's own window (`startup_allow` in
//! `control/sure.rs`), and that yes is for the very folder that was kept.
//!
//! Where it fits:
//! - Called by the General section of a Space's page.
//! - The folder, the yes and the runs are in `crates/engine/src/startup.rs`, and
//!   `crates/desktop-macos/src/startup.rs` runs the script as the Space opens.

use super::engine;
use super::errors::{keyed, Res};
use crate::control::sure;
use crate::shell::Shared;
use crate::util::on_main;
use sealedoff_command::command;
use sealedoff_engine::startup::{read_folder, Ran};
use sealedoff_platform_macos::files;

/// What a Space's page shows about its start-up script.
#[derive(Debug, serde::Serialize)]
pub struct About {
    /// Whether the Space can have one at all.
    can: bool,
    /// Whether it has one, and whether that may run.
    has: bool,
    allowed: bool,
    /// The names that are the Space's own.
    names: Vec<String>,
    /// How it last ran, with what it printed.
    last: Option<Ran>,
}

/// Returns what is known about the start-up script of Space `id`.
#[command]
pub(super) async fn startup_about(app: Shared<'_>, id: String) -> Res<About> {
    engine(app, move |m| {
        let kept = m.startup(&id)?.cloned();
        Ok(About {
            can: m.takes_startup(&id),
            has: kept.is_some(),
            allowed: kept.as_ref().is_some_and(|k| k.may_run()),
            names: kept.map(|k| k.names).unwrap_or_default(),
            last: m.startup_runs(&id).pop(),
        })
    })
    .await
}

/// Shows the Mac's folder chooser, and keeps the folder as the start-up script of Space `id`,
/// switched off. Returns whether one was chosen.
#[command]
pub(super) async fn startup_choose(app: Shared<'_>, id: String) -> Res<bool> {
    let space = id.clone();
    let (can, name) = engine(app, move |m| {
        let name = m.space(&space).map(|r| r.name.clone());
        Ok((m.takes_startup(&space), name.unwrap_or_default()))
    })
    .await?;
    if !can {
        return Err(keyed("error.startup.notHere", "", &name));
    }
    let message = app.desktop.strings.t("startup.folder", &[]);
    let chosen = match crate::journeys::pretend_folder() {
        Some(chosen) => chosen,
        None => on_main(app, move || files::ask_for_folder(&message)).await?,
    };
    let Some(folder) = chosen else {
        return Ok(false);
    };
    engine(app, move |m| {
        let files = read_folder(&folder)?;
        m.set_startup(&id, files, &[]).map(|_| true)
    })
    .await
}

/// Lets the start-up script of Space `id` run at each start from now on, once the user said yes.
#[command]
pub(super) async fn startup_allow(app: Shared<'_>, id: String) -> Res<()> {
    let done = engine(app, move |m| {
        // The yes was for the folder that was kept when the question was asked.
        let sha = m.startup(&id)?.map(|k| k.sha256.clone());
        if !sha.is_some_and(|sha| sure::agreed(&sure::starting_up(&id, &sha))) {
            return Ok(false);
        }
        m.allow_startup(&id).map(|()| true)
    })
    .await?;
    match done {
        true => Ok(()),
        false => Err(keyed("error.cancelled", "", "")),
    }
}

/// Turns the start-up script of Space `id` off. Its names stay the Space's own.
#[command]
pub(super) async fn startup_stop(app: Shared<'_>, id: String) -> Res<()> {
    engine(app, move |m| m.stop_startup(&id)).await
}

/// Takes the start-up script out of Space `id`. Its names are the internet's again, so the engine has
/// asked before this.
#[command]
pub(super) async fn startup_remove(app: Shared<'_>, id: String) -> Res<()> {
    engine(app, move |m| m.remove_startup(&id)).await
}
