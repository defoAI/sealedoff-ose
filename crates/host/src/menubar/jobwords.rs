// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Puts SealedOff's own work into words for the menu bar panel.
//!
//! The app's page makes the same sentences in the Mac app. The Mac draws the panel
//! without the page, so the choice of words is made here a second time, from the same lines of the
//! app's language files.
//!
//! Where it fits:
//! - [`own_work`], [`unfinished`] and [`app_name`] are called by `look.rs` when it reads what the
//!   panel shows.
//! - The jobs come from `../jobs.rs`, and the names of Spaces and templates from the overview
//!   (`../spaces.rs`).

use crate::engine::and_list;
use crate::jobs::{About, Activity};
use crate::spaces::Overview;
use sealedoff_desktop_macos::Strings;
use sealedoff_engine::monitor::StepState;

/// Returns the app's text for `key`, or `else_` if it has none.
pub(super) fn or(t: &Strings, key: &str, else_: &str) -> String {
    let s = t.t(key, &[]);
    if s == key {
        else_.into()
    } else {
        s
    }
}

/// Returns the name of the app `id`, as the templates that have it call it. An unknown app is
/// called by its id.
pub(super) fn app_name(o: &Overview, t: &Strings, id: &str) -> String {
    let known = o
        .templates
        .iter()
        .flat_map(|x| x.info.apps.iter().flatten())
        .find(|a| a.id == id);
    match known {
        // SealedOff's own text for an app goes before the name in its template.
        Some(a) => or(t, &format!("app.{id}"), &a.name),
        None if id.is_empty() => String::new(),
        None => or(t, &format!("app.{id}"), id),
    }
}

/// Returns the name of the template `id`: its own, else the app's text for it, else its id.
pub(super) fn template_name(o: &Overview, t: &Strings, id: &str) -> String {
    // A template that is still being set up is among the drafts.
    let own = o
        .templates
        .iter()
        .chain(&o.drafts)
        .find(|x| x.info.id == id);
    own.and_then(|x| x.info.name.clone())
        .unwrap_or_else(|| or(t, &format!("template.{id}"), id))
}

/// Returns the names of the Spaces a job is for.
pub(super) fn job_spaces(o: &Overview, j: &About) -> Vec<String> {
    o.spaces
        .iter()
        .filter(|s| j.spaces.contains(&s.id))
        .map(|s| s.name.clone())
        .collect()
}

/// Returns the name of the app or kit that a job is about.
pub(super) fn job_thing(o: &Overview, t: &Strings, j: &About) -> String {
    let id = j.item.as_deref().unwrap_or_default();
    match (&j.label, j.kind) {
        (_, "kit" | "kitOut") => or(t, &format!("kits.{id}.name"), id),
        (Some(l), _) => l.clone(),
        _ => app_name(o, t, id),
    }
}

/// Returns what a job does, as one line, as `title` in the Mac app does for the
/// page. A language job has no words of its own here and is called a check.
pub(super) fn job_title(o: &Overview, t: &Strings, j: &About) -> String {
    // Up to three Spaces are named; more are counted.
    let names = job_spaces(o, j);
    let list = match names.len() {
        0..=3 => and_list(t, &names),
        n => t.plural("act.spaces", n as u64, &[]),
    };
    let template = template_name(o, t, &j.template);
    // A job asked for in a Space names that Space, any other job its template.
    let at = if j.space.is_some() && !names.is_empty() {
        &list
    } else {
        &template
    };
    // A Space's first build is always called getting it ready, whatever the job installs for it.
    if (j.first || j.kind == "prepare") && !names.is_empty() {
        return t.t("act.do.ready", &[("name", &list)]);
    }
    let item = job_thing(o, t, j);
    match j.kind {
        "prepare" => t.t("act.do.ready", &[("name", at)]),
        "kit" | "install" => t.t("act.do.add", &[("item", &item), ("where", at)]),
        "kitOut" | "remove" => t.t("act.do.remove", &[("item", &item), ("where", at)]),
        "update" if !j.asked && !names.is_empty() => t.t("act.do.updateApps", &[("name", &list)]),
        "update" => t.t("act.do.update", &[("where", at)]),
        "reset" => t.t("act.do.reset", &[("where", at)]),
        "trim" => t.t("act.do.trim", &[("where", at)]),
        _ => t.t("act.do.check", &[("where", at)]),
    }
}

/// Returns SealedOff's own work as one line, or an empty text if there is none.
///
/// A running job comes first, with the time it still needs or the reason it waits. Without one it
/// is the installing of macOS in a Mac Space, or the fetching of the list of apps.
pub(super) fn own_work(o: &Overview, t: &Strings) -> String {
    if let Some(j) = &o.activity.now {
        // The state of a job that is stuck or waits matters more than the time it has left.
        let title = job_title(o, t, &j.about);
        let more = match j.state {
            "slow" => Some(t.t("act.slow", &[])),
            "offline" => Some(t.t("act.offline", &[])),
            "disk" => Some(t.t("act.disk", &[])),
            _ => j
                .steps
                .iter()
                .find(|s| s.state == StepState::Running)
                .and_then(|s| s.eta)
                .map(|secs| match secs {
                    0..60 => t.t("act.left.soon", &[]),
                    _ => t.plural("act.left", secs.div_ceil(60), &[]),
                }),
        };
        return match more {
            Some(m) => t.t("panel.work", &[("what", &title), ("how", &m)]),
            None => title,
        };
    }
    // No job runs, so the work that has no place in the line of jobs is looked at.
    let mac = o.spaces.iter().find(|s| {
        s.mac
            .as_ref()
            .is_some_and(|m| m.steps.is_some() && !m.ready && !m.failed)
    });
    match mac {
        Some(s) => t.t("act.do.mac", &[("name", &s.name)]),
        None if o.catalog.fetching => t.t("act.do.catalog", &[]),
        // Nothing is going on, so the panel leaves the line out.
        None => String::new(),
    }
}

/// Returns the names of what the user asked for and is not ready yet, each only once. *Quit* asks
/// about them.
pub(super) fn unfinished(o: &Overview, t: &Strings) -> Vec<String> {
    let Activity { now, waiting, .. } = &o.activity;
    let mut all: Vec<String> = Vec::new();
    for j in now.iter().chain(waiting).map(|j| &j.about) {
        if !j.asked {
            continue;
        }
        let names = job_spaces(o, j);
        // A first build is named by its Spaces, any other job by its app or kit, or else by its
        // template.
        let about = if (j.first || j.kind == "prepare") && !names.is_empty() {
            names
        } else if j.item.is_some() {
            vec![job_thing(o, t, j)]
        } else {
            vec![template_name(o, t, &j.template)]
        };
        for a in about {
            if !all.contains(&a) {
                all.push(a);
            }
        }
    }
    all
}
