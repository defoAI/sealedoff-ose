// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Starts programs for the Space's user: an app by its id, a kit's entry, or the app for a file or
//! a link.
//!
//! The host sends ids, never a command. What runs is the command in the image's own `.desktop` file
//! for that id, as the Space's ordinary user and with the Space's display and home.
//!
//! How it works:
//! 1. [`app`], [`kit`], [`open_file`] and [`open_link`] each find the command for one message.
//! 2. [`spawn_with`] starts it. Every app of a Space goes through this function.
//!
//! Where it fits:
//! - Called by `agent.rs` for the host's messages, and by `sends.rs`, which opens Files and files
//!   for the user.
//! - `apps.rs` reads the `.desktop` files, and `elsewhere.rs` chooses the app for a file or a link.

use crate::children::Start;
use crate::elsewhere;
use crate::opener::openings;
use crate::sys::{Done, PATH};
use crate::user::{as_user, HOME};
use std::fs;
use std::process::Command;

/// The variables every app is started with: the Space's Wayland display, its home, and settings
/// that make toolkits use Wayland, because a Space has no X server.
pub(crate) const APP_ENV: &[(&str, &str)] = &[
    ("XDG_RUNTIME_DIR", "/run"),
    ("WAYLAND_DISPLAY", "wayland-0"),
    ("HOME", HOME),
    ("PATH", PATH),
    ("MOZ_ENABLE_WAYLAND", "1"),
    ("GDK_BACKEND", "wayland"),
    // Where Docker is, if this Space has it. Without it the variable changes nothing.
    ("DOCKER_HOST", "unix:///run/docker.sock"),
    ("QT_QPA_PLATFORM", "wayland"),
    ("SAL_USE_VCLPLUGIN", "gtk3"),
    // Without this, Chromium opens with a welcome window, in which signing in to Google can end on
    // an empty page. With it a browser window opens at once, and signing in happens in an ordinary
    // tab.
    ("CHROMIUM_USER_FLAGS", "--no-first-run"),
];

/// Carries out `Launch`: starts an app by the image's own `.desktop` entry for it.
pub(crate) fn app(app_id: &str) -> Done {
    #[cfg(feature = "checks")]
    if let Some(argv) = crate::checks::argv(app_id) {
        return started(app_id, spawn_app(&argv));
    }
    // "In a throwaway" opens files and links, and is not an app that can be started.
    if app_id == crate::apps::THROWAWAY_ID {
        return Err(format!("not installed: {app_id}"));
    }
    started(app_id, spawn_app(&entry(app_id)?))
}

/// Carries out `LaunchKit`: starts a kit's entry.
///
/// `without_asking` says whether the kit may work without asking the user. The host keeps that in
/// the Space's sealed record. The kit's own start script reads it from `SEALEDOFF_WITHOUT_ASKING`,
/// never from anything in the home. `project` is the project the Space was started for; both sides
/// check it.
pub(crate) fn kit(app_id: &str, without_asking: bool, project: Option<&str>) -> Done {
    if !app_id.starts_with(crate::apps::KIT_ENTRY) {
        return Err(format!("not a kit: {app_id}"));
    }
    let env = [
        (
            "SEALEDOFF_WITHOUT_ASKING",
            if without_asking { "1" } else { "0" },
        ),
        ("SEALEDOFF_PROJECT", project.unwrap_or("")),
    ];
    started(app_id, spawn_with(&entry(app_id)?, &env))
}

/// Carries out `Install`: installs what a self-test needs. Fails in an image without the feature
/// `checks`.
pub(crate) fn install_check(app_id: &str) -> Done {
    #[cfg(feature = "checks")]
    return crate::checks::install(app_id);
    #[cfg(not(feature = "checks"))]
    Err(format!("not a development app: {app_id}"))
}

/// Returns the command of the `.desktop` entry `app_id`.
fn entry(app_id: &str) -> Result<Vec<String>, String> {
    fs::read_to_string(format!("{}/{app_id}.desktop", crate::apps::APPLICATIONS))
        .ok()
        .and_then(|t| crate::apps::parse_desktop(&t))
        .map(|d| crate::apps::exec_argv(&d.exec))
        .ok_or_else(|| format!("not installed: {app_id}"))
}

/// Turns the result of a start into the answer for the host.
fn started(app_id: &str, r: Result<(), String>) -> Done {
    match r {
        Ok(()) => Ok(format!("started {app_id}")),
        Err(e) => Err(format!("could not start {app_id}: {e}")),
    }
}

/// Starts `argv` as every app is started: as the Space's user, with the Space's display and home.
/// While links go to a throwaway, `BROWSER` is set too.
pub(crate) fn spawn_app(argv: &[String]) -> Result<(), String> {
    spawn_with(argv, &[])
}

/// Does the same as [`spawn_app`], with the variables `env` added.
fn spawn_with(argv: &[String], env: &[(&str, &str)]) -> Result<(), String> {
    let Some((prog, args)) = argv.split_first() else {
        return Err("no command".into());
    };
    // What the Space's start-up script sets up is there before an app looks for it.
    crate::startup::wait();
    let mut cmd = Command::new(prog);
    cmd.args(args)
        .envs(APP_ENV.iter().copied())
        .envs(crate::language::env())
        .current_dir(HOME)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if openings().links {
        cmd.env("BROWSER", elsewhere::BROWSER);
    }
    cmd.envs(env.iter().copied());
    if crate::user::has_home() {
        // Before the first app of a run, the home gets the folders a home has. A VM that only packs
        // or unpacks a home, and an appliance, start no app, and their disks stay as they are. The
        // user may have put a link where a folder belongs, so it is done with the user's rights.
        static FURNISHED: std::sync::Once = std::sync::Once::new();
        FURNISHED.call_once(|| {
            let _ = as_user(|| sealedoff_protocol::guest::furnish(std::path::Path::new(HOME)));
        });
        crate::user::run_as_user(&mut cmd);
    }
    cmd.start_alone().map_err(|e| e.to_string())
}

/// Carries out `OpenFile`: opens a file that `PutFile` saved, with the first app for its type.
pub(crate) fn open_file(name: &str) -> Done {
    let path = format!("{}/{name}", elsewhere::DOWNLOADS);
    let is_file = || fs::symlink_metadata(&path).is_ok_and(|m| m.is_file());
    if !as_user(is_file).unwrap_or(false) {
        return Err(format!("no file {name}"));
    }
    let mime = elsewhere::mime_for(name);
    let entries = elsewhere::read_entries(crate::apps::APPLICATIONS);
    match elsewhere::handler_for_type(&entries, mime) {
        Some((id, exec)) => run_handler(&id, &exec, &path),
        None => Err(format!("no app for {mime}")),
    }
}

/// Carries out `OpenLink`: opens a link with the app for `https` links, or else with the first web
/// browser.
pub(crate) fn open_link(url: &str) -> Done {
    let entries = elsewhere::read_entries(crate::apps::APPLICATIONS);
    match elsewhere::handler_for_link(&entries) {
        Some((id, exec)) => run_handler(&id, &exec, url),
        None => Err("no app for x-scheme-handler/https".into()),
    }
}

/// Starts the app `id` with `target`, a file or a link, in the place its `Exec` line gives it.
pub(crate) fn run_handler(id: &str, exec: &str, target: &str) -> Done {
    match spawn_app(&elsewhere::exec_with(exec, target)) {
        Ok(()) => Ok(format!("opened {id}")),
        Err(e) => Err(format!("could not open with {id}: {e}")),
    }
}
