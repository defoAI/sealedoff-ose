// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Installs, removes and updates Alpine's packages in a builder VM, and reports how far it is.
//!
//! Whether a package may be installed is not decided here. apk checks each package against Alpine's
//! keys in the signed base image, and the builder's network reaches only what its build names.
//!
//! How it works:
//! 1. [`change`], [`upgrade`] and [`translations`] each carry out one message of the host.
//! 2. They run apk through [`apk_with`], which stops a download that has stalled and tries it once
//!    more.
//! 3. [`Reporter`] sends the progress to the Mac, a few times a second at most.
//!
//! Where it fits:
//! - Called by `agent.rs` for `SystemChange`, `SystemUpgrade` and `Translations`, which the engine
//!   sends while it builds a template.
//! - `watch.rs` runs the command and notices a stall. `language.rs` knows which translations are
//!   needed, and `mirror.rs` may put a developer's cache in front.

use crate::agent::{send, with_heartbeat, Out};
use crate::sys::{Done, PATH};
use sealedoff_protocol::{GuestMsg, PackageChange, Stage};
use std::fs;
use std::process::Command;
use std::time::{Duration, Instant};

/// The fonts that come with the first app of every system image. Apps draw no text without a font.
const BASE_FONTS: &str = "font-dejavu";

/// How long nothing may happen before an install counts as stalled.
const INSTALL_STALL: Duration = Duration::from_secs(90);

/// Runs apk with `args`.
///
/// A stalled download is stopped and tried once more, so this always ends with an answer: `Ok`, or
/// apk's own words about what went wrong.
pub(crate) fn apk(args: &[&str]) -> Result<(), String> {
    apk_with(args, &mut |_, _| {})
}

/// Does the same as [`apk`], and calls `step` for each of apk's "(i/n)" lines.
fn apk_with(args: &[&str], step: &mut dyn FnMut(u64, u64)) -> Result<(), String> {
    use crate::watch::{self, Outcome};
    let mut tries = 2;
    loop {
        let mut cmd = Command::new("apk");
        // In a development run, Alpine's repositories may be read through the host's cache.
        if let Some(file) = crate::mirror::repositories_file() {
            cmd.args(["--repositories-file", file]);
        }
        cmd.args(args).env("PATH", PATH);
        tries -= 1;
        match watch::run(
            cmd,
            watch::install_progress,
            INSTALL_STALL,
            Duration::from_secs(1),
            &mut |line| {
                if let Some((done, total)) = watch::apk_step(line) {
                    step(done, total);
                }
            },
        ) {
            Outcome::Done { success: true, .. } => return Ok(()),
            Outcome::Done { stderr, .. } => {
                // Pass on enough of apk's own words to act on. The first lines name what could not
                // be fetched, the last ones the result.
                let lines: Vec<&str> = stderr.lines().collect();
                let head = lines.iter().take(3).copied();
                let tail = lines.iter().skip(3).rev().take(2).rev().copied();
                let shown: Vec<&str> = head.chain(tail).collect();
                return Err(shown.join(" | "));
            }
            Outcome::Stalled if tries > 0 => {}
            Outcome::Stalled => {
                return Err(format!(
                    "the install stopped (no progress for {} s, twice)",
                    INSTALL_STALL.as_secs()
                ))
            }
            Outcome::Failed(e) => return Err(e.to_string()),
        }
    }
}

/// apk's database of installed packages.
const INSTALLED: &str = "/lib/apk/db/installed";

/// Reads apk's database of installed packages. Returns an empty text when there is none.
fn installed() -> String {
    fs::read_to_string(INSTALLED).unwrap_or_default()
}

/// Fetches the package index, which apk checks. A new image has none.
fn update_index(report: &mut Reporter) -> Result<(), String> {
    report.send(Stage::Index, 0, 1);
    apk(&["update", "--no-progress"])?;
    report.send(Stage::Index, 1, 1);
    Ok(())
}

/// Runs `apk <what> <names>`, and reports each of its steps.
fn packages(what: &str, names: &[&str], report: &mut Reporter) -> Result<(), String> {
    let args = [&[what, "--no-progress"], names].concat();
    apk_with(&args, &mut |d, t| report.send(Stage::Packages, d, t))
}

/// Carries out `SystemChange`: removes the packages in `remove`, and installs those in `add`.
pub(crate) fn change(out: &Out, add: &[String], remove: &[String]) -> Done {
    let mut report = Reporter::new(out);
    with_heartbeat(out, || {
        if !remove.is_empty() {
            let names: Vec<&str> = remove.iter().map(String::as_str).collect();
            packages("del", &names, &mut report).map_err(|e| format!("could not remove: {e}"))?;
        }
        install(add, &mut report).map_err(|e| format!("could not install: {e}"))?;
        report.flush();
        crate::sys::sync();
        Ok("changed".into())
    })
}

/// Installs the packages in `add`, and whatever the image's apps need besides them.
fn install(add: &[String], report: &mut Reporter) -> Result<(), String> {
    if !add.is_empty() {
        update_index(report)?;
        let mut names = vec![BASE_FONTS];
        names.extend(add.iter().map(String::as_str));
        packages("add", &names, report)?;
    }
    // A Qt app draws through Qt's Wayland plugin, which is a package of its own that no app asks
    // for. Without it Qt finds no display, because there is no X server, and the app quits at once.
    let db = installed();
    let mut missing = crate::apps::wayland_plugins_missing(&db);
    // Firefox plays sound reliably only through a sound server.
    missing.extend(crate::apps::sound_missing(&db));
    if missing.is_empty() {
        return Ok(());
    }
    packages("add", &missing, report)
}

/// Carries out `SystemUpgrade`: brings every package up to date. Returns the packages that changed,
/// by name.
pub(crate) fn upgrade(out: &Out) -> Result<Vec<PackageChange>, String> {
    let mut report = Reporter::new(out);
    let before = installed();
    with_heartbeat(out, || {
        update_index(&mut report)?;
        let r = apk_with(&["upgrade", "--no-progress"], &mut |d, t| {
            report.send(Stage::Upgrade, d, t)
        });
        report.flush();
        r
    })
    .map_err(|e| format!("could not update: {e}"))?;
    crate::sys::sync();
    Ok(crate::apps::package_changes(&before, &installed()))
}

/// Carries out `Translations`: makes this image's apps speak `languages`.
pub(crate) fn translations(out: &Out, languages: &[String]) -> Done {
    let mut report = Reporter::new(out);
    with_heartbeat(out, || {
        // The same reporter is used for the packages and then for Mozilla's language packs.
        let report = std::cell::RefCell::new(&mut report);
        let send = |d, t| report.borrow_mut().send(Stage::Languages, d, t);
        let r = apk(&["update", "--no-progress"]).and_then(|_| {
            crate::language::translate(
                languages,
                &mut |args| apk_with(args, &mut |d, t| send(d, t)),
                &mut |d, t| send(d, t),
            )
        });
        report.borrow_mut().flush();
        r
    })
    .map(|()| "changed".into())
    .map_err(|e| format!("could not get translations: {e}"))
}

/// Sends a builder's progress to the host: at most four messages a second for a stage that goes on,
/// and always the last one.
pub(crate) struct Reporter {
    out: Out,
    last: Option<Instant>,
    /// The newest progress that has not been sent.
    pending: Option<(Stage, u64, u64)>,
}

impl Reporter {
    /// Makes a reporter that sends on the connection `out`.
    pub(crate) fn new(out: &Out) -> Self {
        Reporter {
            out: out.clone(),
            last: None,
            pending: None,
        }
    }

    /// Notes that `done` of `total` steps of `stage` are finished, and sends it if the last message
    /// was long enough ago or the stage is complete.
    pub(crate) fn send(&mut self, stage: Stage, done: u64, total: u64) {
        self.pending = Some((stage, done, total));
        let due = self
            .last
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(250));
        if due || done == total {
            self.flush();
        }
    }

    /// Sends the progress that is still waiting, if there is any.
    pub(crate) fn flush(&mut self) {
        if let Some((stage, done, total)) = self.pending.take() {
            // A failure is ignored, because progress is only for the screen. If the host has gone,
            // sending the answer will show it.
            let _ = send(&mut self.out, &GuestMsg::Progress { stage, done, total });
            self.last = Some(Instant::now());
        }
    }
}
