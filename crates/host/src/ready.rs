// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes, changes and uses templates that hold a Space's data.
//!
//! Such a template has a whole copy of a Space's files in it, so that every Space started from it
//! begins with the tools and files that the user prepared. A template is prepared in a Space of its
//! own, its set-up; until it is saved, the template being prepared is a draft.
//!
//! How it works:
//! 1. The user begins a set-up: for a new template (`new_template`), or on a copy of one that
//!    exists (`change_ready_template`).
//! 2. Saving closes the set-up and copies its files into the template (`save_set_up`). An ordinary
//!    Space can be saved as a template too (`save_space_as_template`).
//! 3. Starting a Space from the template copies the files again, into the new Space (`start`).
//!
//! Every copy goes through `copy`. The engine's lock is held only to prepare a copy and to record
//! it. While the files are copied, which takes seconds, the page shows the steps and the user can
//! stop it.
//!
//! Where it fits:
//! - The page calls the commands, and `engine/create.rs` calls `start` when New Space uses such a
//!   template.
//! - The copying itself, and the records, are in the engine's `templates/data.rs` and
//!   `templates/data/copy.rs`. Templates without data are handled by `engine/templates.rs`.

use crate::engine::{engine, explain, open_by, parse_color, App, Res};
use crate::shell::Shared;
use crate::spaces;
use crate::util::blocking;
use sealedoff_command::command;
use sealedoff_desktop_macos::Desktop;
use sealedoff_engine::jobs::Task;
use sealedoff_engine::monitor::Steps;
use sealedoff_engine::ready::{Changing, Made, NewFrom, Secret};
use sealedoff_engine::{kits, EngineError, SpaceManager};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

/// A copy that runs now.
pub struct Copying {
    /// The number by which the page cancels it.
    id: u64,
    /// What the copy is for, in the words of [`CopyView::what`].
    what: &'static str,
    /// The template it concerns, and the Space it is made from if a template is being saved.
    template: Option<String>,
    space: Option<String>,
    /// The name of the new Space, or of the template.
    name: String,
    /// How far the copy is.
    steps: Arc<Steps>,
    /// Stops the copy when it is set.
    cancel: Arc<AtomicBool>,
}

/// A [`Copying`] as the page shows it.
#[derive(serde::Serialize)]
pub struct CopyView {
    pub id: u64,
    /// `start` (a Space from a template), `change` (a set-up on a copy of a template), `save` (a
    /// set-up as the template), `saveSpace` (a Space as a new template) or `clone` (a Space as
    /// another one).
    pub what: &'static str,
    pub template: Option<String>,
    pub space: Option<String>,
    pub name: String,
    pub steps: Vec<sealedoff_engine::monitor::Step>,
}

/// All copies that run now. The app has one of these, in its state.
#[derive(Default)]
pub struct Copies {
    /// The number for the next copy.
    next: std::sync::atomic::AtomicU64,
    list: Mutex<Vec<Copying>>,
}

impl Copies {
    /// Returns the copies that run now, for the page.
    pub fn view(&self) -> Vec<CopyView> {
        self.list
            .lock()
            .unwrap()
            .iter()
            .map(|c| CopyView {
                id: c.id,
                what: c.what,
                template: c.template.clone(),
                space: c.space.clone(),
                name: c.name.clone(),
                steps: c.steps.list(),
            })
            .collect()
    }

    /// Returns whether Space `id` is being cloned now.
    pub(crate) fn cloning(&self, id: &str) -> bool {
        let list = self.list.lock().unwrap();
        list.iter()
            .any(|c| c.what == "clone" && c.space.as_deref() == Some(id))
    }
}

/// What a copy is for, for its line on the page. The fields are those of [`Copying`].
pub(crate) struct About {
    pub(crate) what: &'static str,
    pub(crate) template: Option<String>,
    pub(crate) space: Option<String>,
    pub(crate) name: String,
}

/// Runs a copy from beginning to end, and returns what it made.
///
/// `prepare` runs with the engine's lock held and gives the job. The job then runs without the
/// lock, so this is slow and must not run on the UI thread, and the lock must not be held by the
/// caller. A template without data needs no copy; its set-up is then ready at once. If the copy
/// fails or is stopped, nothing of it is left.
pub(crate) fn copy(
    d: &Desktop,
    copies: &Copies,
    about: About,
    prepare: impl FnOnce(&mut SpaceManager) -> Result<Changing, EngineError>,
) -> Res<Made> {
    let said = |e: EngineError| explain(e.into());
    let job = match prepare(&mut d.engine.lock().unwrap()).map_err(said)? {
        Changing::Copy(job) => job,
        Changing::Ready { draft, space } => return Ok(Made::SetUp { draft, space }),
    };
    // The page shows the copy for as long as it runs.
    let id = copies.next.fetch_add(1, SeqCst);
    copies.list.lock().unwrap().push(Copying {
        id,
        what: about.what,
        template: about.template,
        space: about.space,
        name: about.name,
        steps: job.steps.clone(),
        cancel: job.cancel(),
    });
    // Copy without the lock, then record what came of it.
    let copied = job.run();
    let made = d.engine.lock().unwrap().finish_copy(copied).map_err(said);
    copies.list.lock().unwrap().retain(|c| c.id != id);
    made
}

/// Where a template is being set up: its draft, and the Space that the user prepares it in.
#[derive(serde::Serialize)]
pub struct SetUp {
    draft: String,
    space: String,
}

/// Begins a new template called `name`. `start` is what it begins with: `dev` (Development),
/// `everyday` or `empty`. Returns its set-up.
#[command]
pub async fn new_template(app: Shared<'_>, name: String, start: String) -> Res<SetUp> {
    let base = match start.as_str() {
        "dev" => "developer",
        "everyday" => "everyday",
        "empty" => "empty",
        _ => return Err("unknown start".into()),
    };
    let (draft, space) = engine(app, move |m| m.begin_set_up(&name, base)).await?;
    // Development gets its kit of tools; the others only need their first build.
    if start == "dev" {
        let task = Task::Change {
            add: vec![kits::entry_id("dev")],
            remove: Vec::new(),
            enable_in: None,
        };
        crate::jobs::queue(app, draft.clone(), task, true).await?;
    } else {
        crate::engine::prepare_now(&app.handle, draft.clone());
    }
    Ok(SetUp { draft, space })
}

/// Begins a set-up on a copy of a template, which the user then changes (*Change it*). The template
/// stays as it is until the set-up is saved. If its data was lost, the set-up begins empty.
#[command]
pub async fn change_ready_template(app: Shared<'_>, template: String) -> Res<SetUp> {
    let yes = data_yes(&template);
    let (d, copies) = (app.desktop.clone(), app.copies.clone());
    let made = blocking(move || {
        let about = About {
            what: "change",
            name: named(&d, &template),
            template: Some(template.clone()),
            space: None,
        };
        copy(&d, &copies, about, |m| {
            data_agreed(m, &template, yes)?;
            m.prepare_change(&template, None)
        })
    })
    .await?;
    match made {
        Made::SetUp { draft, space } => {
            crate::engine::prepare_now(&app.handle, draft.clone());
            Ok(SetUp { draft, space })
        }
        _ => Err("not a set-up".into()),
    }
}

/// Returns whether the user said yes to a Space with the files of template `t`, and uses that yes up.
pub(crate) fn data_yes(t: &str) -> bool {
    use crate::control::sure;
    sure::agreed(&sure::data_of(t))
}

/// Fails if template `t` holds data and there was no `yes` to it. The caller holds the engine's lock and
/// goes on with it, so the template can't get its data in between.
fn data_agreed(m: &SpaceManager, t: &str, yes: bool) -> Result<(), EngineError> {
    match m.template(t)?.current.data.is_some() && !yes {
        true => Err(EngineError::Build("nobody said yes to its files".into())),
        false => Ok(()),
    }
}

/// Returns the name of a template, or its id if it has no name of its own.
fn named(d: &Desktop, template: &str) -> String {
    let m = d.engine.lock().unwrap();
    m.template(template)
        .ok()
        .and_then(|t| t.name.clone())
        .unwrap_or_else(|| template.into())
}

/// Returns the id of the Space that `draft` is set up in.
fn set_up_space(d: &Desktop, draft: &str) -> Res<String> {
    let m = d.engine.lock().unwrap();
    m.set_up_of(draft)
        .map(|r| r.id.clone())
        .ok_or_else(|| "no such set-up".into())
}

/// Closes Space `id` if it runs, so that everything in it is on its disk before the disk is copied.
fn close(d: &Desktop, id: &str) -> Res<()> {
    let running = d.engine.lock().unwrap().is_running(id);
    if running {
        d.shut_down(id).map_err(|e| explain(e.into()))?;
    }
    Ok(())
}

/// Closes the set-up and opens it again (*Restart the setup*), so that it gets the tools that were
/// installed meanwhile.
#[command]
pub async fn restart_set_up(app: Shared<'_>, draft: String) -> Res<()> {
    let d = app.desktop.clone();
    let id = {
        let (d, t) = (d.clone(), draft);
        blocking(move || set_up_space(&d, &t)).await?
    };
    let i = id.clone();
    crate::engine::busy(app, &id, "busy.restarting", None, move |d| {
        close(&d, &i)?;
        open_by(&d, &i, |eng| eng.start(&i))
    })
    .await
}

/// Closes the set-up and saves it as the template (*Save template*, *Save changes*). Returns the
/// template's id. Fails while something is still being installed for the draft.
#[command]
pub async fn save_set_up(app: Shared<'_>, draft: String) -> Res<String> {
    if app.jobs.has_job_for(&draft) {
        return Err(crate::engine::keyed("error.setupBusy", "", ""));
    }
    let (d, copies) = (app.desktop.clone(), app.copies.clone());
    let space = {
        let (d, t) = (d.clone(), draft.clone());
        blocking(move || set_up_space(&d, &t)).await?
    };
    let i = space.clone();
    let made = crate::engine::busy(app, &space, "busy.saving", None, move |d| {
        close(&d, &i)?;
        let about = About {
            what: "save",
            name: named(&d, &draft),
            template: Some(draft.clone()),
            space: Some(i.clone()),
        };
        copy(&d, &copies, about, |m| {
            m.prepare_save(&draft).map(Changing::from)
        })
    })
    .await?;
    // The set-up is saved; now the template is tidied.
    drop(d);
    finished(app, made)
}

/// Finishes a template that was just saved, and returns its id. The packages of apps that were
/// turned off in the Space it came from are removed by a job, and the template is remembered as the
/// last one used.
fn finished(app: &App, made: Made) -> Res<String> {
    let Made::Template { id, trim } = made else {
        return Err("not a template".into());
    };
    if !trim.is_empty() {
        let task = Task::Trim { packages: trim };
        crate::jobs::send(&app.handle, id.clone(), task, true);
    }
    app.keep_last_template(&id);
    Ok(id)
}

/// Deletes a set-up with its data (*Throw away*), and cancels what was being installed for it.
#[command]
pub async fn throw_away_set_up(app: Shared<'_>, draft: String) -> Res<()> {
    // Builds for the draft are cancelled first.
    let now = app.jobs.snapshot();
    for j in now.running.iter().chain(&now.waiting) {
        if j.template == draft {
            app.jobs.cancel(j.id, false);
        }
    }
    // Then the set-up's Space is stopped, and removed with the draft.
    let (d, jobs) = (app.desktop.clone(), app.jobs.clone());
    let space = {
        let (d, t) = (d.clone(), draft.clone());
        blocking(move || set_up_space(&d, &t)).await?
    };
    let i = space.clone();
    crate::engine::busy(app, &space, "busy.deleting", None, move |d| {
        // A build that was cancelled takes a moment to end. It gets 30 seconds.
        let asked = Instant::now();
        while jobs.has_job_for(&draft) && asked.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(100));
        }
        if d.engine.lock().unwrap().is_running(&i) {
            d.stop(&i).map_err(|e| explain(e.into()))?;
        }
        let mut m = d.engine.lock().unwrap();
        m.throw_away_set_up(&draft).map_err(|e| explain(e.into()))
    })
    .await
}

/// Reads a GitHub project as people write it: `owner/name`, or an address on GitHub. Returns it as
/// `owner/name`, or `None` if it is not one.
pub fn project(said: &str) -> Option<String> {
    // Take away what comes before the owner's name, and what follows the project's.
    let s = said.trim();
    let s = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .unwrap_or(s);
    let s = s.strip_prefix("www.").unwrap_or(s);
    let s = s
        .strip_prefix("git@github.com:")
        .or_else(|| s.strip_prefix("github.com/"))
        .unwrap_or(s);
    let s = s.split(['?', '#']).next()?;
    // Any further parts of the address, such as a pull request, are left out.
    let mut parts = s.split('/').filter(|p| !p.is_empty());
    let (owner, name) = (parts.next()?, parts.next()?);
    let p = format!("{owner}/{}", name.strip_suffix(".git").unwrap_or(name));
    sealedoff_protocol::project_ok(&p).then_some(p)
}

/// Starts a new Space from a template that holds data, and returns its id. The page then opens it.
///
/// `project` is a GitHub project to begin with. With `recovery`, the master
/// password or the recovery key is asked for, and `None` is returned if the user cancels.
#[command]
#[allow(clippy::too_many_arguments)] // each is a field of the page's sheet, by its name
pub async fn start_from_template(
    app: Shared<'_>,
    template: String,
    name: String,
    color: Option<String>,
    project: Option<String>,
    // Whether to ask for the master password (`false`) or the recovery key (`true`), for when Touch ID
    // can't be used.
    recovery: Option<bool>,
) -> Res<Option<String>> {
    // The yes to its files is taken now, because typing the secret may take long.
    let yes = data_yes(&template);
    let secret = match recovery {
        None => None,
        Some(by_key) => match crate::secrets::one_secret(app.handle, by_key).await? {
            Some(s) => Some(s),
            None => return Ok(None),
        },
    };
    let project = match project.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(p) => {
            Some(self::project(p).ok_or_else(|| crate::engine::keyed("error.notAProject", "", p))?)
        }
    };
    let new = NewFrom {
        name,
        color: parse_color(color)?,
        project,
        ..Default::default()
    };
    start(app, template, new, secret, recovery.unwrap_or(false), yes)
        .await
        .map(Some)
}

/// Makes a Space from `template` with everything that New Space lets the user choose, and returns
/// its id.
///
/// `secret` and `recovery` are as in [`start_from_template`], and `yes` is what [`data_yes`] returned. Its data is copied first and the
/// Space is recorded afterwards, so a copy that fails leaves no Space behind.
pub(crate) async fn start(
    app: &App,
    template: String,
    new: NewFrom,
    secret: Option<Zeroizing<String>>,
    recovery: bool,
    yes: bool,
) -> Res<String> {
    // A recovery key is checked for typing mistakes before anything is copied.
    let key = match &secret {
        Some(s) if recovery => Some(
            sealedoff_keyring::RecoveryKey::parse(s)
                .map_err(|_| crate::engine::keyed("error.recoveryTypo", "", ""))?,
        ),
        _ => None,
    };
    let (d, copies, t) = (app.desktop.clone(), app.copies.clone(), template.clone());
    let made = blocking(move || {
        let about = About {
            what: "start",
            name: new.name.trim().to_string(),
            template: Some(t.clone()),
            space: None,
        };
        let with = match (&key, &secret) {
            (Some(k), _) => Some(Secret::Recovery(k)),
            (None, Some(p)) => Some(Secret::MasterPassword(p)),
            _ => None,
        };
        copy(&d, &copies, about, |m| {
            data_agreed(m, &t, yes)?;
            m.prepare_from(&t, new, with).map(Changing::from)
        })
    })
    .await?;
    let Made::Space(r) = made else {
        return Err("not a Space".into());
    };
    app.keep_last_template(&template);
    // After an update of SealedOff, the template may still need its first build.
    crate::engine::prepare_now(&app.handle, template);
    Ok(r.id)
}

/// Saves an ordinary Space as a new template called `name` (*Save as template…*), and returns the
/// template's id. The Space is closed first.
#[command]
pub async fn save_space_as_template(app: Shared<'_>, id: String, name: String) -> Res<String> {
    // A Space that can't be a template, or a name that is taken, is refused before the Space is
    // closed.
    let (i, n) = (id.clone(), name.clone());
    engine(app, move |m| {
        if let Some(why) = m.not_a_template(&i)? {
            return Err(EngineError::Build(format!("not a template: {why:?}")));
        }
        m.template_name_free(&n)
    })
    .await?;
    let copies = app.copies.clone();
    let i = id.clone();
    let made = crate::engine::busy(app, &id, "busy.saving", None, move |d| {
        close(&d, &i)?;
        let about = About {
            what: "saveSpace",
            name: name.trim().to_string(),
            template: None,
            space: Some(i.clone()),
        };
        copy(&d, &copies, about, |m| {
            m.prepare_save_space(&i, &name).map(Changing::from)
        })
    })
    .await?;
    finished(app, made)
}

/// Stops copy `id`. Nothing of it is left.
#[command]
pub fn cancel_copy(app: Shared<'_>, id: u64) {
    for c in app.copies.list.lock().unwrap().iter() {
        if c.id == id {
            c.cancel.store(true, SeqCst);
        }
    }
}

/// Puts templates into the form that the page draws, each with the work that is being done on it.
/// `list` holds the finished templates or the drafts.
pub fn templates_of(
    list: Vec<sealedoff_engine::templates::TemplateInfo>,
    work: &sealedoff_engine::jobs::Snapshot,
) -> Vec<spaces::Template> {
    list.into_iter()
        .map(|info| spaces::Template {
            busy: crate::jobs::busy_with(work, &info.id),
            info,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::project;

    /// A project may be given as a name, as an address in a browser, or as an address for git.
    /// Anything that is not one is refused.
    #[test]
    fn a_project_is_taken_as_people_give_it() {
        for said in [
            "acme/billing",
            " acme/billing ",
            "https://github.com/acme/billing",
            "https://github.com/acme/billing.git",
            "https://github.com/acme/billing/pull/12?x=1#top",
            "github.com/acme/billing/",
            "www.github.com/acme/billing",
            "git@github.com:acme/billing.git",
        ] {
            assert_eq!(project(said).as_deref(), Some("acme/billing"), "{said}");
        }
        for said in [
            "",
            "billing",
            "https://example.com/a/b",
            "a/b;c",
            "../..",
            "-x/y",
            "a/ b",
        ] {
            assert_eq!(project(said), None, "{said}");
        }
    }
}
