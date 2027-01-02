// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Clones a Space for the page: with everything in it, or with its apps and settings only.
//!
//! How it works:
//! 1. When the page opens the card of a new clone, [`clone_about`] says how much the Space holds and
//!    when it last stopped.
//! 2. `control/sure.rs` asks the user in the engine's own window. [`clone_space`] then checks that
//!    this very clone was agreed to.
//! 3. A Space that is to be cloned as it is now is closed, and starts again as soon as a still copy of
//!    its disk is made, with the key it had. The slow copy goes on behind it.
//!
//! Where it fits:
//! - Called by the page. The copying goes through `ready.rs`, which shows its steps and stops it.
//! - What a clone gets is decided in the engine's `templates/data/clone.rs`.

use crate::engine::{explain, keyed, parse_color, App, Refused, Res};
use crate::ready::{copy, About};
use crate::shell::Shared;
use crate::util::blocking;
use sealedoff_command::command;
use sealedoff_engine::ready::{Changing, Files, Made, NewClone, NotCloned};
use sealedoff_engine::{EngineError, SpaceManager};

/// What a clone gets, as the page says it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum What {
    /// Everything, as it is now.
    Now,
    /// Everything, as it was when the Space last stopped.
    LastStop,
    /// The apps and settings only.
    Apps,
}

/// Whether a Space can be cloned, for its card: why not with its files, and why not at all.
#[derive(serde::Serialize)]
pub struct Cloning {
    pub files: Option<NotCloned>,
    pub apps: Option<NotCloned>,
    /// Whether an assistant works in it. Its files then hold whatever the assistant changed.
    pub assistant: bool,
}

impl Cloning {
    pub fn of(m: &SpaceManager, id: &str) -> Self {
        let no = |files| m.not_cloned(id, files).unwrap_or(Some(NotCloned::Legacy));
        Cloning {
            files: no(true),
            apps: no(false),
            assistant: m.space(id).is_some_and(|r| {
                let kit = |k: &String| sealedoff_engine::kits::get(k);
                r.kits.iter().filter_map(kit).any(|k| k.assistant)
            }),
        }
    }
}

/// What the card of a new clone shows of the Space it is made from.
#[derive(serde::Serialize)]
pub struct CloneAbout {
    /// How many bytes its files take.
    pub bytes: u64,
    /// When it last stopped (seconds since 1970), if a snapshot of that is kept.
    pub last_stop: Option<u64>,
}

/// What [`clone_space`] made.
#[derive(serde::Serialize)]
pub struct Cloned {
    /// The new Space's id.
    pub id: String,
    /// Whether the first Space was closed for the clone and could not be started again.
    pub left_closed: bool,
}

/// Returns which files a clone of Space `id` gets, or `None` for one without files. Fails for a
/// Space that is just being paused or resumed, if it is wanted as it is now.
pub(crate) fn files_of(
    m: &SpaceManager,
    id: &str,
    what: What,
) -> Result<Option<Files>, EngineError> {
    match what {
        What::Apps => Ok(None),
        What::Now => {
            m.settled(id)?;
            Ok(Some(Files::Now))
        }
        What::LastStop => match m.last_stop(id) {
            Some(s) => Ok(Some(Files::Snapshot(s.name))),
            None => Err(EngineError::NoSuchSnapshot("the last stop".into())),
        },
    }
}

/// Returns whether the user is asked about a clone of Space `id` without its files: when it would allow
/// more than a new Space of its kind.
pub(crate) fn asks_without_files(m: &SpaceManager, id: &str) -> Result<bool, EngineError> {
    let alone = m.space(id).is_some_and(|r| r.without_asking);
    Ok(alone || !m.clone_loosens(id)?.is_empty())
}

/// Returns how much Space `id` holds, and when it last stopped.
#[command]
pub async fn clone_about(app: Shared<'_>, id: String) -> Res<CloneAbout> {
    crate::engine::engine(app, move |m| {
        if m.space(&id).is_none() {
            return Err(EngineError::NoSuchSpace(id));
        }
        Ok(CloneAbout {
            bytes: m.volume_bytes(&id),
            last_stop: m.last_stop(&id).map(|s| s.at),
        })
    })
    .await
}

/// Clones Space `id` as a new Space called `name`. The user was asked before, in the engine's window.
#[command]
pub async fn clone_space(
    app: Shared<'_>,
    id: String,
    name: String,
    color: Option<String>,
    what: What,
) -> Res<Cloned> {
    let new = NewClone {
        name,
        color: parse_color(color)?,
    };
    // One clone at a time from one Space. Everything that can be known is checked before it closes.
    if app.copies.cloning(&id) {
        return Err(keyed("error.copying", "", &named(app, &id)));
    }
    let (i, n) = (id.clone(), new.clone());
    let files = crate::engine::engine(app, move |m| {
        let files = files_of(m, &i, what)?;
        m.check_clone(&i, &n, files.is_some())?;
        let yes =
            crate::control::sure::agreed(&crate::control::sure::clone_of(&i, &n.name, &files));
        if (files.is_some() || asks_without_files(m, &i)?) && !yes {
            return Err(EngineError::Build("nobody said yes to this clone".into()));
        }
        Ok(files)
    })
    .await?;
    let made = match files {
        None => {
            let i = id.clone();
            let r = crate::engine::engine(app, move |m| m.clone_set_up(&i, &new)).await?;
            Cloned {
                id: r.id,
                left_closed: false,
            }
        }
        Some(files) => with_files(app, id, files, new).await?,
    };
    // After an update of SealedOff the template may need a build, and Tor its gateway.
    let i = made.id.clone();
    let template = crate::engine::engine(app, move |m| {
        Ok(m.space(&i).and_then(|r| r.template.clone()))
    })
    .await?;
    if let Some(t) = template {
        crate::engine::prepare_now(&app.handle, t);
    }
    crate::engine::prepare_appliances(&app, &made.id).await?;
    Ok(made)
}

/// Returns the name of Space `id`, or its id if there is no such Space.
fn named(app: &App, id: &str) -> String {
    let m = app.desktop.engine.lock().unwrap_or_else(|e| e.into_inner());
    m.space(id).map_or_else(|| id.into(), |r| r.name.clone())
}

/// Copies `files` of Space `id` into a new Space. If the Space runs and is wanted as it is now, it is
/// closed for as long as the still copy of its disk takes.
async fn with_files(app: &App, id: String, files: Files, new: NewClone) -> Res<Cloned> {
    let about = About {
        what: "clone",
        template: None,
        space: Some(id.clone()),
        name: new.name.trim().to_string(),
    };
    let d = app.desktop.clone();
    let runs = files == Files::Now && {
        let m = d.engine.lock().unwrap_or_else(|e| e.into_inner());
        m.is_running(&id)
    };
    let i = id.clone();
    let (job, left_closed) = if runs {
        // The Space is marked as busy only until it is back.
        crate::engine::busy(app, &id, "busy.cloning", None, move |d| {
            let mut job = None;
            let back = d.restart_by(&i, |eng| {
                let r = eng.restart_cloning(&i, &new);
                job = Some(r.job);
                r.back
            });
            if back.is_err() {
                // The error itself may hold the name of the Space, which a log never does.
                sealedoff_devlog::event!(Error, "space", &i, "closed for a clone, not back");
            }
            match (job, back.is_err()) {
                (Some(Ok(job)), left_closed) => Ok((job, left_closed)),
                // There is no clone, and the user has to know that the Space is closed as well.
                (_, true) => {
                    let m = d.engine.lock().unwrap_or_else(|e| e.into_inner());
                    let name = m.space(&i).map_or(i.as_str(), |r| r.name.as_str());
                    Err(keyed("error.cloneLeftClosed", "", name))
                }
                (Some(Err(e)), false) => Err(explain(e.into())),
                (None, false) => Err("nothing was cloned".into()),
            }
        })
        .await?
    } else {
        let job = blocking(move || {
            let mut m = d.engine.lock().unwrap_or_else(|e| e.into_inner());
            m.prepare_clone(&i, &files, &new)
                .map_err(|e| explain(e.into()))
        })
        .await?;
        (job, false)
    };
    let (d, copies) = (app.desktop.clone(), app.copies.clone());
    let made = blocking(move || copy(&d, &copies, about, move |_| Ok(Changing::from(job)))).await?;
    match made {
        Made::Space(r) => Ok(Cloned {
            id: r.id,
            left_closed,
        }),
        _ => Err(Refused::from("not a Space")),
    }
}
