// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Changes, builds and undoes templates, and keeps them up to date by itself.
//!
//! A template is a set of apps that Spaces are built on. Every change makes a new version in a
//! builder VM, which takes minutes, so these commands put a job in line and most of them wait for
//! it. A Space gets the new version when it next starts.
//!
//! How it works:
//! - The commands check what the page sent and hand a job to `../jobs.rs`.
//! - The keeper ([`template_keeper`]) runs as long as the app. It builds what a Space waits for,
//!   updates the templates in use once a day while the Mac is on power and left alone, and keeps
//!   the list of available apps fresh.
//!
//! Where it fits:
//! - Called by the page, and `mod.rs` starts the keeper.
//! - Whether updates may run is decided in `../updates.rs`. What a build does is in
//!   `crates/engine/src/templates/`.

use super::create::{parse_color, parse_symbol};
use super::errors::{explain, Refused, Res};
use super::lifecycle::busy;
use super::onboarding::network_allowed;
use super::{engine, App};
use crate::shell::{Handle, Shared};
use crate::util::unix_now;
use sealedoff_command::command;
use sealedoff_engine::jobs::Task;
use sealedoff_engine::templates::CatalogEntry;
use sealedoff_engine::updates::UPDATE_EVERY;
use sealedoff_engine::EngineError;

/// An app the package repository offers, as the page shows it: in SealedOff's language if the
/// catalogue has it.
#[derive(serde::Serialize)]
pub(super) struct LibraryApp {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) summary: String,
    /// The English name and summary, if either is shown in another language, so that a search finds
    /// both.
    pub(super) english: Option<String>,
    pub(super) package: String,
    pub(super) categories: Vec<String>,
}

impl LibraryApp {
    /// Returns the catalogue's entry `e` in the language `lang`.
    fn of(e: CatalogEntry, lang: &str) -> Self {
        let (name, summary) = e.said_in(lang);
        let (name, summary) = (name.to_string(), summary.to_string());
        let english =
            (name != e.name || summary != e.summary).then(|| format!("{}\n{}", e.name, e.summary));
        LibraryApp {
            id: e.id,
            name,
            summary,
            english,
            package: e.package,
            categories: e.categories,
        }
    }
}

/// Returns the apps in the repository, from the list that was last fetched. Every template is built
/// from the same repository, so there is one list.
#[command]
pub(super) async fn library(app: Shared<'_>) -> Res<Vec<LibraryApp>> {
    let d = app.desktop.clone();
    crate::shell::spawn_blocking(move || {
        let all = d.engine.lock().unwrap().catalog();
        let words = sealedoff_desktop_macos::Strings::load();
        all.into_iter()
            .map(|e| LibraryApp::of(e, words.tag()))
            .collect()
    })
    .await
    .map_err(Refused::other)
}

/// Changes a template by installing or removing apps, and waits until it is built.
///
/// A builder VM downloads the apps and writes a new version, which takes minutes. With `enable_in`,
/// the installed apps are turned on in that one Space right away.
#[command]
pub(super) async fn change_template(
    app: Shared<'_>,
    template: String,
    add: Vec<String>,
    remove: Vec<String>,
    enable_in: Option<String>,
) -> Res<()> {
    // An unknown app is refused at once. Everything else is worked out when the job's turn comes.
    {
        let (t, apps) = (template.clone(), [add.clone(), remove.clone()].concat());
        engine(app, move |m| {
            match apps.iter().find(|a| m.package_of(&t, a).is_none()) {
                Some(a) => Err(EngineError::Build(format!("unknown app {a}"))),
                None => Ok(()),
            }
        })
        .await?;
    }
    let into = enable_in.clone();
    let task = Task::Change {
        add,
        remove,
        enable_in,
    };
    crate::jobs::run(app, template, task, true).await?;
    if let Some(id) = into {
        crate::addapps::added(&app.handle, id);
    }
    Ok(())
}

/// Updates every package of a template now, or builds the template for the first time.
#[command]
pub(super) async fn update_template(app: Shared<'_>, template: String) -> Res<()> {
    crate::jobs::run(app, template, Task::Update, true).await
}

/// Puts a stock template back to its stock apps.
#[command]
pub(super) async fn reset_template(app: Shared<'_>, template: String) -> Res<()> {
    let t = template.clone();
    engine(app, move |m| m.reset_request(&t).map(|_| ())).await?;
    crate::jobs::run(app, template, Task::Reset, true).await
}

/// Puts `template` back to the version before. Returns false if there is none or the user said no.
///
/// Refused while something is being built for the template.
#[command]
pub(super) async fn undo_template(app: Shared<'_>, template: String) -> Res<bool> {
    if app.jobs.has_job_for(&template) {
        return Err(Refused::Busy);
    }
    let t = sealedoff_desktop_macos::Strings::load();
    let own = engine(app, {
        let id = template.clone();
        move |m| Ok(m.template(&id)?.name.clone())
    })
    .await?;
    let name = own.unwrap_or_else(|| t.t(&format!("template.{template}"), &[]));
    // This is asked in a sheet the Mac draws, as on the Updates page: a script in the page could
    // press the page's own button.
    let said = crate::shell::spawn_blocking(move || {
        crate::updates::asked(
            &t.t("template.undoTitle", &[("template", &name)]),
            &t.t("template.undoBody", &[("template", &name)]),
            &t.t("template.undo", &[]),
            &t.t("cancel", &[]),
        )
    })
    .await
    .map_err(Refused::other)??;
    if said {
        engine(app, move |m| m.undo(&template)).await?;
    }
    Ok(said)
}

/// Makes a copy of template `from` called `name`, and returns its id.
#[command]
pub(super) async fn duplicate_template(app: Shared<'_>, from: String, name: String) -> Res<String> {
    engine(app, move |m| m.duplicate(&from, &name)).await
}

/// Changes the name, symbol and colour of one of the user's own templates.
#[command]
pub(super) async fn rename_template(
    app: Shared<'_>,
    template: String,
    name: String,
    symbol: Option<String>,
    color: Option<String>,
) -> Res<()> {
    let (symbol, color) = (parse_symbol(symbol)?, parse_color(color)?);
    engine(app, move |m| {
        m.set_template_look(&template, &name, symbol, color)
    })
    .await
}

/// Deletes one of the user's own templates. Spaces that use it move to the template `move_to`.
#[command]
pub(super) async fn delete_template(app: Shared<'_>, template: String, move_to: String) -> Res<()> {
    engine(app, move |m| m.delete_template(&template, &move_to)).await
}

/// Moves a Space to another template. Its files and settings stay.
#[command]
pub(super) async fn set_space_template(app: Shared<'_>, id: String, template: String) -> Res<()> {
    engine(app, move |m| m.set_space_template(&id, &template)).await
}

/// Makes a new template from the apps that are on in a Space, and returns its id. This is *Save
/// these apps as a template*.
///
/// The template exists at once. The apps that are off in the Space are removed from it in the
/// background.
#[command]
pub(super) async fn save_space_apps(app: Shared<'_>, id: String, name: String) -> Res<String> {
    let (template, remove) = engine(app, move |m| m.save_space_apps(&id, &name)).await?;
    if !remove.is_empty() {
        let task = Task::Trim { packages: remove };
        crate::jobs::send(&app.handle, template.clone(), task, true);
    }
    Ok(template)
}

/// Fetches the repository's list of apps. The page shows it as soon as it has arrived
/// (`overview.catalog`).
#[command]
pub(super) async fn fetch_catalog(app: Shared<'_>) -> Res<()> {
    fetch_catalog_now(app).await
}

/// Fetches the list of apps in a small VM of its own, without holding the engine during the
/// download. This never waits for a template to be built.
pub(super) async fn fetch_catalog_now(app: &App) -> Res<()> {
    busy(app, "catalog", "busy.fetching", None, move |d| {
        let job = d
            .engine
            .lock()
            .unwrap()
            .prepare_catalog_fetch()
            .map_err(|e| explain(e.into()))?;
        let started = std::time::Instant::now();
        let result = job.run();
        let mut m = d.engine.lock().unwrap();
        let ok = result.is_ok();
        let out = m.commit_catalog(result).map_err(|e| explain(e.into()));
        if ok {
            let (n, took) = (m.catalog().len(), started.elapsed());
            sealedoff_devlog::event!(Info, "build", "-", "the list of apps: {n} in {took:.1?}");
        }
        out
    })
    .await
}

/// How old the list of apps may get, in seconds, before it is fetched again by itself.
pub(super) const CATALOG_EVERY: u64 = 24 * 60 * 60;

/// How long the keeper waits, in seconds, before it tries again to build a template that failed.
pub(super) const RETRY_AFTER: u64 = 2 * 60;

/// Returns whether the Mac is on power and nobody has touched it for five minutes. That is the time
/// for updates, because a build uses several processors for a minute or more.
pub(super) fn quiet_on_power() -> bool {
    let (power, alone) = alone();
    power && alone > 5 * 60
}

/// Returns whether the Mac is on power, and for how many seconds nobody has touched it.
pub(crate) fn alone() -> (bool, u64) {
    use sealedoff_platform_macos::{idle_seconds, on_power};
    (on_power(), idle_seconds())
}

/// Starts the keeper, which does the templates' own work in the background until the app ends.
///
/// It is two tasks: one keeps the list of apps fresh, the other looks every 15 seconds for
/// templates to build or update. In the journeys only builds that need no network run, unless the
/// network was asked for.
pub(super) fn template_keeper(handle: Handle) {
    // The list of apps is fetched at start if there is none or it is a day old, so that the store
    // has it without waiting for a template to be built.
    let h = handle;
    crate::shell::spawn(async move {
        loop {
            let network = network_allowed();
            let app = h.state();
            let due = network && {
                let m = app.desktop.engine.lock().unwrap();
                // Nothing is fetched before the terms are agreed to.
                !m.terms_standing().needed() && m.catalog_due(CATALOG_EVERY)
            };
            if due {
                let _ = fetch_catalog_now(app).await;
            }
            tokio_sleep(if due { 60 } else { 15 * 60 }).await;
        }
    });
    crate::shell::spawn(async move {
        // The second task: what to build, and what to update.
        let mut last_update_check = 0u64;
        let mut carried_on = false;
        // The templates that were in use at the last look. `None` before the first look.
        let mut in_use: Option<std::collections::BTreeSet<String>> = None;
        loop {
            let app = handle.state();
            let test = crate::journeys::enabled();
            let network = network_allowed();
            // Nothing is built before the terms are agreed to.
            let waiting = app.desktop.engine.lock().unwrap().terms_standing().needed();
            if waiting {
                tokio_sleep(5).await;
                continue;
            }
            // Jobs that the user asked for before SealedOff was last quit come first.
            if !std::mem::replace(&mut carried_on, true) {
                let h = handle;
                let _ = crate::shell::spawn_blocking(move || crate::jobs::carry_on(&h)).await;
            }
            let (needed, recipes) = {
                let m = app.desktop.engine.lock().unwrap();
                let recipes: std::collections::HashMap<String, bool> = m
                    .templates()
                    .into_iter()
                    .map(|t| (t.id, t.recipe.is_empty()))
                    .collect();
                // A template that was never built comes with `true`, because the user waits for it.
                let needed: Vec<(String, bool)> = m
                    .templates_to_build()
                    .into_iter()
                    .map(|t| (t.clone(), m.never_built(&t)))
                    .collect();
                (needed, recipes)
            };
            // The templates of the first run come in its order, then the rest.
            let mut needed = needed;
            {
                let order = app.build_order.lock().unwrap();
                needed
                    .sort_by_key(|(t, _)| order.iter().position(|o| o == t).unwrap_or(usize::MAX));
            }
            let mut line: Vec<(String, Task, bool)> = needed
                .into_iter()
                .filter(|(t, _)| network || recipes.get(t).copied().unwrap_or(false))
                .filter(|(t, _)| !app.jobs.failed_lately(t, RETRY_AFTER))
                .map(|(t, waits)| (t, Task::Prepare, waits))
                .collect();
            let now = unix_now();
            // Without the internet an update waits. That is not a failure, and no builder VM is
            // started just to find it out. Nothing is fetched by itself while updates are off or
            // paused, or while the record of updates can't be trusted (UP-20).
            let fetch = !test && crate::jobs::online() && crate::updates::by_itself(&app.desktop);
            // A template that has just come into use with old apps is updated as soon as a Space
            // uses it. The Space doesn't wait for that (TP-8).
            let used = app.desktop.engine.lock().unwrap().templates_used();
            if let (Some(before), true) = (&in_use, fetch) {
                let m = app.desktop.engine.lock().unwrap();
                line.extend(
                    used.difference(before)
                        .filter(|t| m.template_stale(t, UPDATE_EVERY))
                        .map(|t| (t.clone(), Task::Update, false)),
                );
            }
            in_use = Some(used);
            // Every half hour the keeper checks whether the daily updates can run.
            if fetch && now.saturating_sub(last_update_check) > 30 * 60 {
                last_update_check = now;
                let overdue = app
                    .desktop
                    .engine
                    .lock()
                    .unwrap()
                    .longest_overdue(UPDATE_EVERY);
                // They run while the Mac is on power and left alone, or anyway after three days
                // without such a time.
                if sealedoff_engine::updates::moment(quiet_on_power(), overdue) {
                    let due = app
                        .desktop
                        .engine
                        .lock()
                        .unwrap()
                        .templates_due(UPDATE_EVERY);
                    line.extend(due.into_iter().map(|t| (t, Task::Update, false)));
                }
            }
            let h = handle;
            let _ = crate::shell::spawn_blocking(move || {
                // Everything that was found goes into the line of jobs. A template that has a job
                // already is skipped.
                for (t, task, asked) in line {
                    if let Ok(id) = crate::jobs::enqueue_quietly(&h, &t, task, asked) {
                        crate::jobs::go(&h, id);
                    }
                }
            })
            .await;
            tokio_sleep(15).await;
        }
    });
}

/// Waits for `secs` seconds without holding up one of the async runtime's worker threads.
pub(crate) async fn tokio_sleep(secs: u64) {
    let _ = crate::shell::spawn_blocking(move || {
        std::thread::sleep(std::time::Duration::from_secs(secs))
    })
    .await;
}
