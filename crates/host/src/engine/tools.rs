// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The commands for tools, which are packages without a window, and for services, which run in a Space
//! in the background.
//!
//! Where it fits:
//! - Called by the page. A tool is found and prepared in `crates/engine/src/templates/tools.rs`, and
//!   installed by a job as an app is.
//! - A service comes with a kit (`kits.rs`). Deleting what it kept is asked about in
//!   `control/sure.rs`.

use super::errors::{explain, Refused, Res};
use super::{engine, lifecycle::busy};
use crate::shell::Shared;
use sealedoff_command::command;
use sealedoff_engine::jobs::Task;
use sealedoff_engine::templates::{ToolEntry, TOOL};
use sealedoff_engine::EngineError;
use sealedoff_protocol::{package_ok, Service, MAX_PACKAGES};

/// Returns the packages without a window that answer `query`, the best first.
#[command]
pub(super) async fn find_tools(app: Shared<'_>, query: String) -> Res<Vec<ToolEntry>> {
    let d = app.desktop.clone();
    crate::shell::spawn_blocking(move || d.engine.lock().unwrap().find_tools(&query))
        .await
        .map_err(Refused::other)
}

/// Adds `packages` to the template of Space `id`, and waits until it is built. With `only_here` the
/// Space gets a template of its own first, if it shares the one it has.
///
/// The Space is not started again for them: it says that it has to be.
#[command]
pub(super) async fn add_tools(
    app: Shared<'_>,
    id: String,
    packages: Vec<String>,
    only_here: bool,
) -> Res<()> {
    let good = (1..=MAX_PACKAGES).contains(&packages.len());
    if let Some(p) = packages.iter().find(|p| !package_ok(p)) {
        return Err(explain(EngineError::NotAPackage(p.clone()).into()));
    }
    if !good {
        return Err("no such number of packages".into());
    }
    let template = engine(app, move |m| m.prepare_tools(&id, only_here)).await?;
    let task = Task::Change {
        add: named(&packages),
        remove: Vec::new(),
        enable_in: None,
    };
    crate::jobs::run(app, template, task, true).await
}

/// Takes the tool `package` out of the template of Space `id`, and so out of every Space on it.
#[command]
pub(super) async fn remove_tool(app: Shared<'_>, id: String, package: String) -> Res<()> {
    let p = package.clone();
    let template = engine(app, move |m| {
        // Only what the user added can go this way.
        if !m.tools_of(&id).contains(&p) {
            return Err(EngineError::NotAPackage(p));
        }
        m.prepare_tools(&id, false)
    })
    .await?;
    let task = Task::Change {
        add: Vec::new(),
        remove: named(&[package]),
        enable_in: None,
    };
    crate::jobs::run(app, template, task, true).await
}

/// Returns `packages` as a job names them.
fn named(packages: &[String]) -> Vec<String> {
    packages.iter().map(|p| format!("{TOOL}{p}")).collect()
}

/// Deletes everything `service` kept in Space `id`, which has to be open, and starts it again.
///
/// The user is asked first, and this checks the yes itself.
#[command]
pub(super) async fn empty_service(app: Shared<'_>, id: String, service: Service) -> Res<()> {
    let i = id.clone();
    busy(app, &id, "busy.emptying", None, move |d| {
        if !crate::control::sure::agreed(&crate::control::sure::emptying(&i, service)) {
            return Err(Refused::other("not agreed to"));
        }
        let gone = d.empty_service(&i, service).map_err(explain)?;
        if !gone {
            return Err(super::keyed("error.serviceNotEmptied", "", ""));
        }
        d.engine.lock().unwrap().service_emptied(&i);
        Ok(())
    })
    .await
}
