// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs the first run: its screens, the Spaces it offers, and the first build of their templates.
//!
//! The first run asks for Touch ID, lets the user set a master password and get a recovery key, and
//! offers a few Spaces to begin with. Their templates take minutes to build, so the user can close
//! the window meanwhile. The step the user has reached is saved, so a first run that was quit goes
//! on where it was.
//!
//! How it works:
//! 1. [`onboarding`] tells the page whether the first run is needed and which screen to show.
//! 2. [`onboarding_touch_id`] makes the key that protects the engine's records.
//! 3. [`onboarding_set_up`] makes the Vault and the Spaces the user picked, and puts their
//!    templates in the line of jobs.
//! 4. [`hide_while_setting_up`] keeps SealedOff building without its window, and notifies the user
//!    when every Space is ready.
//!
//! Where it fits:
//! - Called by the page. The master password and the recovery key are set in `../waysin.rs`.
//! - The keeper in `templates.rs` follows the same order of builds.

use super::engine;
use super::errors::Res;
use super::paths::state_dir;
use super::settings::{save_settings, Settings};
use super::templates::tokio_sleep;
use super::window::notify_ready;
use crate::shell::{Handle, Shared};
use sealedoff_command::command;
use sealedoff_engine::jobs::Task;
use sealedoff_engine::kinds::Kind as SpaceKind;
use sealedoff_engine::look::{Color, Symbol};
use sealedoff_engine::{EngineError, SpaceChoices, SpaceManager};
use std::collections::HashMap;
use std::path::Path;

/// How far the first run has got, for the page.
#[derive(serde::Serialize)]
pub(super) struct Onboarding {
    /// Whether to show the first run instead of the Spaces.
    pub(super) needed: bool,
    /// The screen to show, one of [`ONBOARDING_STEPS`] or `done` (see [`resume_step`]).
    pub(super) step: String,
    /// Whether the Mac's key store is the Secure Enclave, which asks for Touch ID or the Mac's
    /// password.
    pub(super) touch_id: bool,
    /// Whether the master password and the recovery key are set up.
    pub(super) keyring: bool,
    /// The Spaces being set up, in the order the page lists them (Vault first), each with the
    /// templates it waits for.
    pub(super) rows: Vec<SetupRow>,
    /// The appliances' templates, which the overview leaves out. The Space called Private waits for
    /// Tor's.
    pub(super) appliances: Vec<sealedoff_engine::templates::TemplateInfo>,
}

/// One Space on the *Setting up* screen.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct SetupRow {
    pub id: String,
    pub name: String,
    pub color: &'static str,
    /// The template of the Space itself, then those of its appliances (the Tor gateway for
    /// Private). Each is built only once.
    pub templates: Vec<String>,
    /// Whether all of them are built.
    pub ready: bool,
}

/// The screens of the first run, in their order.
pub(super) const ONBOARDING_STEPS: &[&str] =
    &["welcome", "touch", "password", "key", "spaces", "setup"];

/// Returns whether a state folder still needs the first run: it is not marked done, there is no
/// `first-run` marker, and there is no Space yet. Earlier versions left that marker when they made
/// the Vault at start.
pub(super) fn onboarding_needed(m: &SpaceManager, settings: &Settings, state: &Path) -> bool {
    settings.onboarding.as_deref() != Some("done")
        && !state.join("first-run").exists()
        && m.spaces().all(|r| r.throwaway)
}

/// Returns the screen to resume on, worked out from the step that was `saved` and from what exists.
///
/// The password and the recovery key are never saved for resuming, so a run that was left before
/// *Your Spaces* starts again at the password, or at Touch ID. Steps saved by earlier versions
/// (`lock`, `recovery`, `vault`, `basics`) are mapped onto today's.
pub(super) fn resume_step(saved: Option<&str>, keyring: bool, made_spaces: bool) -> &'static str {
    match saved {
        Some("done") => "done",
        Some("setup") | Some("basics") => "setup",
        _ if made_spaces => "setup",
        Some("spaces") | Some("vault") if keyring => "spaces",
        Some("password") | Some("key") | Some("recovery") => "password",
        Some("spaces") | Some("vault") | Some("lock") | Some("touch") => "touch",
        _ => "welcome",
    }
}

/// Returns where a kind of Space comes on the *Setting up* screen: the Vault, then the order of the
/// checklist.
pub(super) fn setup_rank(kind: SpaceKind) -> u8 {
    match kind {
        SpaceKind::Vault => 0,
        SpaceKind::Personal => 1,
        SpaceKind::Work => 2,
        SpaceKind::Money => 3,
        SpaceKind::Incognito => 4,
        _ => 5,
    }
}

/// Returns the Spaces the first run set up, in the page's order, each with the templates it waits
/// for.
pub(crate) fn setup_rows(m: &SpaceManager) -> Vec<SetupRow> {
    let built: HashMap<String, bool> = m
        .templates()
        .into_iter()
        .chain(m.appliance_templates())
        .map(|t| (t.id, !t.needs_build))
        .collect();
    let mut list: Vec<_> = m.spaces().filter(|r| !r.throwaway).collect();
    list.sort_by(|a, b| (setup_rank(a.kind), &a.name).cmp(&(setup_rank(b.kind), &b.name)));
    list.into_iter()
        .map(|r| {
            let mut templates: Vec<String> = r.template.iter().cloned().collect();
            for k in r.internet.appliances() {
                let t = k.template().to_string();
                if !templates.contains(&t) {
                    templates.push(t);
                }
            }
            let ready = templates
                .iter()
                .all(|t| built.get(t).copied().unwrap_or(false));
            SetupRow {
                id: r.id.clone(),
                name: r.name.clone(),
                color: r.color.key(),
                templates,
                ready,
            }
        })
        .collect()
}

/// Returns the templates that the rows wait for, each once, in the order of the rows.
pub(super) fn setup_order(rows: &[SetupRow]) -> Vec<String> {
    let mut order: Vec<String> = Vec::new();
    for r in rows {
        for t in &r.templates {
            if !order.contains(t) {
                order.push(t.clone());
            }
        }
    }
    order
}

/// Returns how far the first run has got, with the Spaces it has made.
#[command]
pub(super) async fn onboarding(app: Shared<'_>) -> Res<Onboarding> {
    let settings = app.settings.lock().unwrap().clone();
    let touch_id = app.touch_id;
    engine(app, move |m| {
        let state = state_dir();
        // If the folder came from another Mac, it has to be opened first. It is never set up as
        // new.
        let here = m.recovery().standing == sealedoff_engine::getback::Standing::Open;
        // Making the Vault in this first run writes the `first-run` marker too, so a saved step
        // also means that the first run is not over.
        let needed = here
            && settings.onboarding.as_deref() != Some("done")
            && (onboarding_needed(m, &settings, &state) || settings.onboarding.is_some());
        let made = m.spaces().any(|r| !r.throwaway);
        let mut step = resume_step(settings.onboarding.as_deref(), m.has_keyring(), made);
        // A password and key from a run that was left before *Your Spaces* are dropped. No Space is
        // sealed to them, and the next password makes new ones.
        if needed && matches!(step, "welcome" | "touch" | "password") && !made {
            m.drop_unused_keyring()?;
        }
        if !needed {
            step = "done";
        }
        Ok(Onboarding {
            needed,
            step: step.to_string(),
            touch_id,
            keyring: m.has_keyring(),
            rows: if step == "setup" {
                setup_rows(m)
            } else {
                Vec::new()
            },
            appliances: m.appliance_templates(),
        })
    })
    .await
}

/// Saves the step the user has reached, or `done`, so that a first run that was quit part way
/// resumes there.
#[command]
pub(super) fn onboarding_step(app: Shared<'_>, step: String) -> Res<()> {
    if step != "done" && !ONBOARDING_STEPS.contains(&step.as_str()) {
        return Err("no such step".into());
    }
    let mut s = app.settings.lock().unwrap();
    // A first run that is over does not begin again: it makes Spaces without asking.
    if s.onboarding.as_deref() == Some("done") && step != "done" {
        return Err("the first run is over".into());
    }
    s.onboarding = Some(step);
    save_settings(&app.settings_path, &s)
}

/// Makes the key of the engine's records and asks for it once, by Touch ID or the Mac's password.
/// This is the first step.
#[command]
pub(super) async fn onboarding_touch_id(app: Shared<'_>) -> Res<()> {
    let reason = sealedoff_desktop_macos::Strings::load().t("onb.touchReason", &[]);
    engine(app, move |m| {
        if !m.is_shut() {
            return m.prove_key_store(&reason);
        }
        // The key is asked for here for the first time. It is the only prompt.
        if m.terms_standing().needed() {
            return Err(EngineError::TermsRequired);
        }
        m.ask()
    })
    .await?;
    // From now on the results of checking the images can be kept.
    let desktop = app.desktop.clone();
    std::thread::spawn(move || desktop.check_images(None));
    Ok(())
}

/// The Spaces the checklist offers, in its order. `private` makes a Space of the kind Other, named
/// Private, amber, with a globe, that goes through Tor. `social` makes the first persona, Me.
pub(super) const SETUP_PICKS: &[&str] = &[
    "personal",
    "work",
    "money",
    "incognito",
    "private",
    "social",
];

/// Makes the Vault and the Spaces that were picked, and begins to build their templates. Returns
/// the rows of the *Setting up* screen. This is *Set up* on *Your Spaces*.
///
/// If one of the Spaces could not be made, pressing again makes those that are missing. Once this
/// step is done, it makes nothing more.
#[command]
pub(super) async fn onboarding_set_up(app: Shared<'_>, picks: Vec<String>) -> Res<Vec<SetupRow>> {
    use sealedoff_engine::appliances::{ApplianceKind, Internet};
    let words = app.desktop.strings.clone();
    if app.settings_now().onboarding.as_deref() == Some("done") {
        return Err("the first run is over".into());
    }
    let behind = matches!(app.settings_now().onboarding.as_deref(), Some("setup"));
    let made = engine(app, move |m| {
        let found = m
            .spaces()
            .find(|r| r.airgapped() && r.kind == SpaceKind::Vault)
            .map(|r| r.id.clone());
        // The Vault comes first. It is found again if an earlier try made it.
        let vault = match found {
            Some(v) => v,
            None => match m.first_run()? {
                Some(v) => v.id,
                None => m.create_space(SpaceChoices::of(SpaceKind::Vault))?.id,
            },
        };
        let mut made = vec![vault];
        if !behind {
            for p in SETUP_PICKS.iter().filter(|p| picks.iter().any(|x| x == *p)) {
                let there = m
                    .spaces()
                    .find(|r| !r.throwaway && picked_as(r) == Some(*p))
                    .cloned();
                let r = match *p {
                    // Private counts as made unless an earlier try ended before its internet was set. A
                    // Space that has none, or its own way, is left as it is.
                    _ if there
                        .as_ref()
                        .is_some_and(|r| *p != "private" || r.internet != Internet::Normal) =>
                    {
                        continue
                    }
                    "personal" => m.create(SpaceKind::Personal, None)?,
                    "work" => m.create(SpaceKind::Work, None)?,
                    "money" => m.create(SpaceKind::Money, None)?,
                    "incognito" => m.create(SpaceKind::Incognito, None)?,
                    "social" => m.create_persona(
                        &words.t("social.who.me.name", &[]),
                        sealedoff_engine::personas::Who::Me,
                        None,
                        &[],
                        None,
                    )?,
                    _ => {
                        let r = match there {
                            Some(r) => r,
                            None => m.create_space(SpaceChoices {
                                name: Some(&words.t("name.private", &[])),
                                color: Some(Color::Amber),
                                symbol: Some(Symbol::Globe),
                                ..SpaceChoices::of(SpaceKind::Other)
                            })?,
                        };
                        m.set_internet(&r.id, Internet::Through(vec![ApplianceKind::Tor]))?;
                        r
                    }
                };
                made.push(r.id);
            }
        }
        // The journeys build without the network, so their Spaces are put on the template Empty.
        crate::journeys::first_run_templates(m, &made)
            .map_err(sealedoff_engine::EngineError::Protocol)?;
        Ok(setup_rows(m))
    })
    .await?;
    {
        let mut s = app.settings.lock().unwrap();
        // The step is saved before the builds begin, so that a resume goes on with *Setting up*.
        s.onboarding = Some("setup".into());
        save_settings(&app.settings_path, &s)?;
    }
    first_run_builds(app.handle);
    Ok(made)
}

/// Returns which of [`SETUP_PICKS`] Space `r` was made for.
fn picked_as(r: &sealedoff_engine::SpaceRecord) -> Option<&'static str> {
    match r.kind {
        _ if r.is_persona() => Some("social"),
        SpaceKind::Personal => Some("personal"),
        SpaceKind::Work => Some("work"),
        SpaceKind::Money => Some("money"),
        SpaceKind::Incognito => Some("incognito"),
        SpaceKind::Other => Some("private"),
        _ => None,
    }
}

/// Starts the builds that are still needed, for *Try again* and for a resume on *Setting up*.
#[command]
pub(super) fn onboarding_build(app: Shared<'_>) {
    first_run_builds(app.handle);
}

/// Returns whether builds may use the network. In the journeys they may only if that was asked for.
pub(super) fn network_allowed() -> bool {
    !crate::journeys::enabled() || std::env::var("SEALEDOFF_UI_TEST_NETWORK").as_deref() == Ok("1")
}

/// Builds `template` now if it was never built, because a Space waits for it. The keeper would do
/// so within 15 seconds.
pub(crate) fn prepare_now(handle: &Handle, template: String) {
    let h = *handle;
    crate::shell::spawn_blocking(move || {
        let app = h.state();
        let wanted = {
            let m = app.desktop.engine.lock().unwrap();
            m.never_built(&template)
                && (network_allowed() || m.template(&template).is_ok_and(|t| t.recipe.is_empty()))
        };
        if wanted {
            crate::jobs::send(&h, template, Task::Prepare, true);
        }
    });
}

/// Puts the templates that the first run's Spaces wait for in the line of jobs, in the order of the
/// rows. Any that are built or in line already are skipped.
pub(super) fn first_run_builds(handle: Handle) {
    crate::shell::spawn_blocking(move || {
        let app = handle.state();
        let (order, needed, recipes) = {
            let m = app.desktop.engine.lock().unwrap();
            let order = setup_order(&setup_rows(&m));
            let recipes: HashMap<String, bool> = m
                .templates()
                .into_iter()
                .map(|t| (t.id, t.recipe.is_empty()))
                .collect();
            (order, m.templates_to_build(), recipes)
        };
        *app.build_order.lock().unwrap() = order.clone();
        let ids: Vec<u64> = order
            .into_iter()
            .filter(|t| {
                needed.contains(t)
                    && (network_allowed() || recipes.get(t).copied().unwrap_or(false))
            })
            .filter_map(|t| crate::jobs::enqueue(&handle, &t, Task::Prepare, true).ok())
            .collect();
        for id in ids {
            crate::jobs::go(&handle, id);
        }
    });
}

/// Closes the window while SealedOff goes on building. This is *Close and notify me*.
#[command]
pub(super) fn onboarding_hide(app: Shared<'_>) {
    hide_while_setting_up(&app.handle);
}

/// Hides the window but keeps SealedOff running, and notifies the user once, when every Space is
/// ready.
///
/// Nothing is posted if the window is opened again or the first run ends before that.
pub(crate) fn hide_while_setting_up(handle: &Handle) {
    use std::sync::atomic::Ordering;
    handle.window().hide();
    let app = handle.state();
    if app.watching_setup.swap(true, Ordering::SeqCst) {
        return;
    }
    let h = *handle;
    crate::shell::spawn(async move {
        loop {
            tokio_sleep(2).await;
            let app = h.state();
            let visible = h.window().seen().visible;
            let setting_up = app.settings.lock().unwrap().onboarding.as_deref() == Some("setup");
            if visible || !setting_up {
                break;
            }
            let rows = setup_rows(&app.desktop.engine.lock().unwrap());
            if !rows.is_empty() && rows.iter().all(|r| r.ready) {
                let names: Vec<String> = rows.iter().map(|r| r.name.clone()).collect();
                notify_ready(&h, &names);
                break;
            }
        }
        h.state().watching_setup.store(false, Ordering::SeqCst);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The page a first run resumes on, also from a step that an earlier version saved.
    #[test]
    fn the_first_run_resumes_on_the_right_screen() {
        assert_eq!(resume_step(None, false, false), "welcome");
        assert_eq!(resume_step(Some("welcome"), false, false), "welcome");
        // Left before *Your Spaces*: the password and key are made again.
        assert_eq!(resume_step(Some("touch"), false, false), "touch");
        assert_eq!(resume_step(Some("password"), true, false), "password");
        assert_eq!(resume_step(Some("key"), true, false), "password");
        assert_eq!(resume_step(Some("spaces"), true, false), "spaces");
        assert_eq!(resume_step(Some("spaces"), false, false), "touch");
        assert_eq!(resume_step(Some("setup"), true, true), "setup");
        assert_eq!(resume_step(Some("done"), true, true), "done");
        // These steps were saved by earlier versions.
        assert_eq!(resume_step(Some("lock"), true, false), "touch");
        assert_eq!(resume_step(Some("recovery"), true, false), "password");
        assert_eq!(resume_step(Some("vault"), true, false), "spaces");
        for step in ["vault", "spaces", "basics", "key"] {
            assert_eq!(resume_step(Some(step), true, true), "setup");
        }
    }

    /// A template that two Spaces share is built once, and the Vault's comes first.
    #[test]
    fn the_first_run_builds_each_template_once_in_row_order() {
        let row = |name: &str, t: &[&str]| SetupRow {
            id: name.to_lowercase(),
            name: name.into(),
            color: "teal",
            templates: t.iter().map(|x| x.to_string()).collect(),
            ready: false,
        };
        let rows = [
            row("Vault", &["passwords"]),
            row("Personal", &["everyday"]),
            row("Incognito", &["everyday"]),
            row("Private", &["everyday", "tor-gateway"]),
        ];
        assert_eq!(setup_order(&rows), ["passwords", "everyday", "tor-gateway"]);
        assert_eq!(setup_rank(SpaceKind::Vault), 0);
        assert!(setup_rank(SpaceKind::Incognito) < setup_rank(SpaceKind::Other));
    }
}
