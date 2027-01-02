// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Serves the Updates page, and restarts Spaces so that they run on their updated apps.
//!
//! An update is built into a Space's template, but a running Space stays on its older apps until it
//! starts again. A restart closes the Space's windows. So where the user could lose something, the
//! Mac draws a sheet that names each Space and what becomes of it, and nothing closes without a
//! yes.
//!
//! How it works:
//! 1. The page asks for `updates` and draws it. Its buttons update the Spaces now, pause, switch
//!    updates off, or undo one.
//! 2. *Finish updating…* (`updates_finish`) shows the sheet. The user can choose to do it now, or
//!    *Tonight*.
//! 3. `carry_out` closes each Space that was chosen and, where the plan says so, starts it again
//!    with the apps that were open in it.
//! 4. Once a minute, and when the Mac locks, `look` does what needs no question: *Tonight*, if its
//!    moment has come, and the restart of a Space with no window open while nobody uses the Mac.
//!
//! Questions that protect something are drawn by the Mac, because a page could be made to press its
//! own button.
//!
//! Where it fits:
//! - The page (the Mac app) calls the commands, `engine/mod.rs` starts `watch`, and the
//!   menu bar panel shows `told`.
//! - What may happen when is decided in the engine's `updates.rs`. The updates themselves are built
//!   as jobs, in `jobs.rs`.
//! - The restart of a Space for an app that was just added is in `addapps.rs`.
//! - SealedOff's own version is `newer.rs`'s, which this file calls and shows.

use crate::engine::{busy, engine, explain, keyed, open_staged, App, Refused, Res};
use crate::shell::{Handle, Shared};
use crate::util::{blocking, unix_now};
use sealedoff_command::command;
use sealedoff_desktop_macos::{sends, Desktop, Strings};
use sealedoff_engine::jobs::Task;
use sealedoff_engine::updates::{After, Busy, PlanLine, Tonight, ALONE_FOR, UNTIL_I_SAY};
use sealedoff_platform_macos::apps::{answer, ask_ticks, Tick, TickWords, Ticked};
use sealedoff_platform_macos::tomac;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// A day, in seconds.
const DAY: u64 = 24 * 60 * 60;

/// The user's yes to *Tonight*. It is kept in memory only: if SealedOff quits, it is forgotten and
/// nothing closes.
static TONIGHT: Mutex<Option<Tonight>> = Mutex::new(None);

/// Returns, for every running Space, whether it has a window open and whether a file is on its way
/// out of it.
///
/// It takes the engine's lock for a moment, so the caller must not hold it.
pub(crate) fn live(d: &Desktop) -> HashMap<String, (bool, bool)> {
    let ids = d.engine.lock().unwrap().running_ids();
    let sending: Vec<String> = d
        .sends()
        .into_iter()
        .filter(|s| {
            matches!(
                s.state,
                sends::State::Unlocking | sends::State::Sending { .. }
            )
        })
        .map(|s| s.from)
        .collect();
    ids.into_iter()
        .map(|id| {
            let windows = d.space(&id).is_some_and(|v| !v.windows().is_empty());
            let sends = sending.contains(&id);
            (id, (windows, sends))
        })
        .collect()
}

/// Returns what the Updates page shows: where updates stand, the heading, a row for each Space that
/// needs something, and what changed lately.
#[command]
pub(crate) async fn updates(app: Shared<'_>) -> Res<serde_json::Value> {
    let d = app.desktop.clone();
    let updating = app.jobs.updating();
    blocking(move || {
        // The marks on the Spaces' windows are brought up to date along with the page.
        d.chips_shown_everywhere();
        let live = live(&d);
        let (view, working, own) = {
            let m = d.engine.lock().unwrap();
            let view = m.updates_view(&|id| live.get(id).is_some_and(|l| l.0));
            let working = updating.map(|u| {
                let names: Vec<String> = u
                    .job
                    .spaces
                    .iter()
                    .filter_map(|id| m.space(id).map(|r| r.name.clone()))
                    .collect();
                serde_json::json!({
                    "is": crate::jobs::state_of(&u.job),
                    "names": names,
                    "at": u.at,
                    "of": u.of,
                })
            });
            let own = crate::newer::view(m.newer_seen(), !m.paused_ids().is_empty());
            (view, working, own)
        };
        // The app adds what the engine does not know.
        let mut v = serde_json::to_value(view).map_err(Refused::other)?;
        let tonight = TONIGHT
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|t| t.stands(unix_now()));
        v["tonight"] = tonight.into();
        v["working"] = working.into();
        v["version"] = env!("CARGO_PKG_VERSION").into();
        v["own"] = own;
        Ok(v)
    })
    .await
}

/// Starts an update of every set of apps in use (*Update now*). Returns how many there are. It runs
/// even if updates are off or paused, because the user asked for it. It does not look for a newer
/// SealedOff, which never waits for these (`newer.rs`).
#[command]
pub(crate) async fn updates_check(app: Shared<'_>) -> Res<usize> {
    let due = engine(app, |m| m.updates_to_check()).await?;
    let n = due.len();
    for t in due {
        crate::jobs::send(&app.handle, t, Task::Update, true);
    }
    Ok(n)
}

/// Asks the user a yes-or-no question in a sheet that the Mac draws. Returns true for yes, and fails
/// with `error.resting` while the user can't be asked because they said no too often. This
/// waits for the answer, so it must not run on the UI thread. In the journeys, the tests that click
/// through the app, a test may have given the answer.
pub(crate) fn asked(title: &str, body: &str, yes: &str, no: &str) -> Res<bool> {
    if let Some(a) = crate::journeys::updates_answer() {
        return Ok(a == Ticked::Yes);
    }
    use crate::control::sure;
    sure::may_ask()?;
    let said = answer(title, body, yes, no);
    // A question that ended because the Mac locked says nothing about the user.
    if let Some(said) = said {
        sure::answered(said);
    }
    Ok(said == Some(true))
}

/// Asks as [`asked`] does, but the answer is not counted, and earlier ones don't keep the question
/// from being asked. Only for a button that the user has to be able to press again at once, and
/// whose yes makes nothing less protected.
pub(crate) fn asked_each_time(title: &str, body: &str, yes: &str, no: &str) -> bool {
    match crate::journeys::updates_answer() {
        Some(a) => a == Ticked::Yes,
        None => answer(title, body, yes, no) == Some(true),
    }
}

/// Brings the question that the Mac shows to the front again, if there is one. The app calls it
/// when the user presses its icon in the Dock.
#[command]
pub(crate) fn question_show() {
    sealedoff_platform_macos::apps::show_question();
}

/// Turns *Keep the apps in my Spaces up to date* on or off. Returns false if the user kept it on
/// after all.
///
/// Turning it off is asked in a sheet that the Mac draws, because a page could be made to press its
/// own button.
#[command]
pub(crate) async fn updates_set(app: Shared<'_>, on: bool) -> Res<bool> {
    if !on {
        let said = crate::shell::spawn_blocking(|| {
            let t = Strings::load();
            asked(
                &t.t("updates.off.ask", &[]),
                &t.t("updates.off.askBody", &[]),
                &t.t("updates.off.yes", &[]),
                &t.t("updates.keepOn", &[]),
            )
        })
        .await
        .map_err(Refused::other)??;
        if !said {
            return Ok(false);
        }
    }
    engine(app, move |m| m.set_updates(on)).await?;
    app.handle.emit("updates-changed", ());
    Ok(true)
}

/// Pauses updates, or ends a pause. Returns false if the user decided against it.
///
/// `how` is `day`, `week`, `always` (until the user says otherwise) or `end`. A pause without an
/// end is asked in a sheet that the Mac draws.
#[command]
pub(crate) async fn updates_pause(app: Shared<'_>, how: String) -> Res<bool> {
    let until = match how.as_str() {
        "day" => Some(unix_now() + DAY),
        "week" => Some(unix_now() + 7 * DAY),
        "always" => Some(UNTIL_I_SAY),
        "end" => None,
        _ => return Err("how".into()),
    };
    if until == Some(UNTIL_I_SAY) {
        let said = crate::shell::spawn_blocking(|| {
            let t = Strings::load();
            asked(
                &t.t("updates.pause.ask", &[]),
                &t.t("updates.pause.askBody", &[]),
                &t.t("updates.pause.yes", &[]),
                &t.t("updates.keepOn", &[]),
            )
        })
        .await
        .map_err(Refused::other)??;
        if !said {
            return Ok(false);
        }
    }
    engine(app, move |m| m.pause_updates(until)).await?;
    app.handle.emit("updates-changed", ());
    Ok(true)
}

/// Returns a Space's line in the sheet: its name, what becomes of it, and what is going on in it
/// now.
fn line(t: &Strings, l: &PlanLine) -> String {
    let after = match l.after {
        After::Reopens | After::ReopensAsking | After::StartsItself => "updates.sheet.reopens",
        After::StaysClosed => "updates.sheet.stays",
        After::Erased => "updates.sheet.erased",
    };
    let mut said = t.t(after, &[("name", &l.name)]);
    for b in &l.busy {
        said = t.t("list.sentences", &[("a", &said), ("b", &busy_line(t, b))]);
    }
    said
}

/// Returns the sentence for one thing that is going on in a Space, such as sound that plays.
pub(crate) fn busy_line(t: &Strings, b: &Busy) -> String {
    let key = match b {
        Busy::Sound => "updates.sheet.sound",
        Busy::Microphone => "updates.sheet.microphone",
        Busy::Device => "updates.sheet.device",
        Busy::Sending => "updates.sheet.sending",
        Busy::Service => "updates.sheet.service",
    };
    t.t(key, &[])
}

/// The words of the sheet for *Finish updating*, with a line and a tick for each Space.
struct Sheet {
    title: String,
    body: String,
    ticks: Vec<Tick>,
    yes: String,
    /// The yes that is shown if closing a ticked Space erases something.
    yes_erasing: String,
    /// *Tonight*.
    later: String,
    no: String,
}

impl Sheet {
    /// Puts the plan's lines into the user's language. Every Space is ticked at first.
    fn of(t: &Strings, lines: &[PlanLine]) -> Sheet {
        let names: Vec<&str> = lines.iter().map(|l| l.name.as_str()).collect();
        Sheet {
            title: t.t("updates.sheet.title", &[("names", &t.list(&names))]),
            body: t.t("updates.sheet.body", &[]),
            ticks: lines
                .iter()
                .map(|l| Tick {
                    line: line(t, l),
                    on: true,
                    fixed: false,
                    erases: l.after == After::Erased,
                })
                .collect(),
            yes: t.t("updates.sheet.yes", &[]),
            yes_erasing: t.t("updates.sheet.yesErasing", &[]),
            later: t.t("updates.sheet.tonight", &[]),
            no: t.t("updates.sheet.notNow", &[]),
        }
    }

    /// Returns the words of the buttons, as the Mac's sheet takes them.
    fn words(&self) -> TickWords<'_> {
        TickWords {
            yes: &self.yes,
            yes_erasing: &self.yes_erasing,
            later: &self.later,
            no: &self.no,
        }
    }
}

/// Draws the sheet that *Finish updating* would show now into a PNG at `path`, for the journeys.
/// The sheet is not shown. Returns false if no Space is open on older apps, or if no picture could
/// be made.
#[cfg(feature = "ui-test")]
pub(crate) fn sheet_picture(d: &Arc<Desktop>, path: &std::path::Path) -> bool {
    let live = live(d);
    let plan = {
        let m = d.engine.lock().unwrap();
        m.update_plan(&|id| live.get(id).copied().unwrap_or_default())
    };
    if plan.lines.is_empty() {
        return false;
    }
    let sheet = Sheet::of(&Strings::load(), &plan.lines);
    sealedoff_platform_macos::apps::ask_ticks_picture(
        &sheet.title,
        &sheet.body,
        &sheet.ticks,
        &sheet.words(),
        path,
    )
}

/// What came of *Finish updating*, for the page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Finished {
    /// No Space is open on older apps.
    Nothing,
    /// The user said no, or ticked no Space.
    NotNow,
    /// The user chose *Tonight*.
    Tonight,
    /// The Spaces were closed and started again.
    Done,
}

/// Restarts the Spaces that run on older apps, after the user has chosen in one sheet (*Finish
/// updating…*, or a row's *Restart*).
///
/// The Mac draws the sheet, with a line and a tick for each such Space. `only` limits it to one
/// row's Space. With a yes, each ticked Space is closed, started on its new apps, and gets the apps
/// back that were open in it. Fails with the names of the Spaces for which that did not work.
#[command]
pub(crate) async fn updates_finish(app: Shared<'_>, only: Option<String>) -> Res<Finished> {
    let d = app.desktop.clone();
    // The sheet waits for the user, so it is asked on a thread that may wait.
    let choice: Res<(Finished, Vec<PlanLine>)> = crate::shell::spawn_blocking(move || {
        let live = live(&d);
        let mut plan = {
            let m = d.engine.lock().unwrap();
            m.update_plan(&|id| live.get(id).copied().unwrap_or_default())
        };
        if let Some(only) = &only {
            plan.lines.retain(|l| &l.space == only);
        }
        if plan.lines.is_empty() {
            return Ok((Finished::Nothing, Vec::new()));
        }
        let t = Strings::load();
        let sheet = Sheet::of(&t, &plan.lines);
        let (answer, ticked) = match crate::journeys::updates_answer() {
            Some(a) => (a, vec![true; sheet.ticks.len()]),
            None => {
                crate::control::sure::may_ask()?;
                let a = ask_ticks(&sheet.title, &sheet.body, &sheet.ticks, &sheet.words());
                if a.0 != Ticked::Ended {
                    crate::control::sure::answered(a.0 != Ticked::No);
                }
                a
            }
        };
        // Only the Spaces that are ticked are closed.
        let chosen: Vec<String> = plan
            .lines
            .iter()
            .zip(&ticked)
            .filter(|(_, on)| **on)
            .map(|(l, _)| l.space.clone())
            .collect();
        let lines: Vec<PlanLine> = plan.ticked(&chosen).into_iter().cloned().collect();
        Ok(match answer {
            _ if lines.is_empty() => (Finished::NotNow, Vec::new()),
            Ticked::No | Ticked::Ended => (Finished::NotNow, Vec::new()),
            Ticked::Later => {
                *TONIGHT.lock().unwrap() = Some(Tonight {
                    spaces: chosen,
                    asked: unix_now(),
                });
                (Finished::Tonight, Vec::new())
            }
            Ticked::Yes => (Finished::Done, lines),
        })
    })
    .await
    .map_err(Refused::other)?;
    let (finished, lines) = choice?;
    if finished == Finished::Done {
        // The user has decided now, so an earlier *Tonight* ends, also for Spaces that are not
        // among these.
        *TONIGHT.lock().unwrap() = None;
        let unfinished = carry_out(app, lines, "feed.update.restarted").await;
        app.handle.emit("updates-changed", ());
        return match not_finished(&Strings::load(), &unfinished) {
            Some(said) => Err(said),
            None => Ok(finished),
        };
    }
    app.handle.emit("updates-changed", ());
    Ok(finished)
}

/// Returns the message that names the Spaces whose update did not finish, or `None` if all did.
fn not_finished(t: &Strings, spaces: &[String]) -> Option<Refused> {
    let names: Vec<&str> = spaces.iter().map(String::as_str).collect();
    (!names.is_empty()).then(|| keyed("error.updateNotFinished", "", &t.list(&names)))
}

/// Posts that message as a notification, for when nobody is at the window. A Space that was open
/// may be closed now, so the user should learn of it.
fn notify_not_finished(app: &App, spaces: &[String]) {
    let t = Strings::load();
    if let Some(said) = not_finished(&t, spaces) {
        let names = said.field("space").and_then(|v| v.as_str());
        let body = t.t(said.key(), &[("space", names.unwrap_or_default())]);
        let title = t.t("nav.updates", &[]);
        crate::notify::post(
            &app.handle,
            "sealedoff.updates",
            &title,
            &body,
            "",
            crate::notify::Click::Nothing,
        );
    }
}

/// Takes back the yes to *Tonight*.
#[command]
pub(crate) fn updates_not_tonight(app: Shared<'_>) {
    *TONIGHT.lock().unwrap() = None;
    app.handle.emit("updates-changed", ());
}

/// Closes each Space of the plan and, where the plan says so, starts it again on its new apps with
/// the apps that were open in it.
///
/// `key` is the sentence for the activity feed. A Space that fails is left as it is, and the others
/// go on. Returns the names of the Spaces that did not close, did not start again, or did not get
/// an app back.
#[must_use]
async fn carry_out(app: &App, lines: Vec<PlanLine>, key: &'static str) -> Vec<String> {
    let mut unfinished = Vec::new();
    for l in lines {
        let id = l.space.clone();
        // Close the Space, or restart it and note which apps were open.
        let done: Res<Vec<String>> = match l.after {
            After::Erased | After::StaysClosed => {
                let i = id.clone();
                busy(app, &id, "busy.stopping", None, move |d| {
                    d.stop(&i).map_err(|e| explain(e.into()))
                })
                .await
                .map(|_| Vec::new())
            }
            After::Reopens | After::ReopensAsking | After::StartsItself => {
                let i = id.clone();
                busy(app, &id, "busy.restarting", None, move |d| {
                    // What was open is read from memory, and it is never written down.
                    let open = crate::addapps::open_in(&d, &i);
                    d.restart(&i).map_err(explain)?;
                    Ok(open)
                })
                .await
            }
        };
        // Note it in the feed, and open those apps again.
        match done {
            Ok(open) => {
                let i = id.clone();
                let _ = engine(app, move |m| {
                    m.note_update(key, Some(&i));
                    Ok(())
                })
                .await;
                let mut all = true;
                for a in open {
                    if let Err(e) = open_staged(app, id.clone(), a).await {
                        eprintln!(
                            "SealedOff: an app was not opened again after an update: {}",
                            e.for_log()
                        );
                        all = false;
                    }
                }
                if !all {
                    unfinished.push(l.name);
                }
            }
            Err(e) => {
                eprintln!(
                    "SealedOff: a Space was not started again for its update: {}",
                    e.for_log()
                );
                unfinished.push(l.name);
            }
        }
        app.handle.emit("spaces-changed", ());
    }
    unfinished
}

/// Takes back the last update of the apps in Space `id` (*Undo update*). Returns false if the user
/// decided against it.
///
/// The Mac draws the question, which names every other Space that shares these apps. The update
/// that was undone is not installed again by itself. Fails if the apps are being changed at the
/// moment.
#[command]
pub(crate) async fn updates_undo(app: Shared<'_>, id: String) -> Res<bool> {
    let i = id.clone();
    // Which apps, and who else has them.
    let (template, name, others) = engine(app, move |m| {
        let r = m
            .space(&i)
            .ok_or_else(|| sealedoff_engine::EngineError::NoSuchSpace(i.clone()))?;
        Ok((
            r.template.clone().unwrap_or_default(),
            r.name.clone(),
            m.shares_apps_with(&i),
        ))
    })
    .await?;
    if app.jobs.has_job_for(&template) {
        return Err(Refused::Busy);
    }
    let said = crate::shell::spawn_blocking(move || {
        let t = Strings::load();
        let title = t.t("updates.undo.ask", &[("name", &name)]);
        let rest = t.t("updates.undo.askBody", &[]);
        let body = if others.is_empty() {
            rest
        } else {
            let names: Vec<&str> = others.iter().map(String::as_str).collect();
            let also = t.t("updates.undo.also", &[("names", &t.list(&names))]);
            t.t("list.sentences", &[("a", &also), ("b", &rest)])
        };
        asked(
            &title,
            &body,
            &t.t("updates.undo.yes", &[]),
            &t.t("cancel", &[]),
        )
    })
    .await
    .map_err(Refused::other)??;
    if !said {
        return Ok(false);
    }
    engine(app, move |m| m.undo(&template)).await?;
    app.handle.emit("updates-changed", ());
    Ok(true)
}

/// Answers what a row of the page asks, and starts the update.
///
/// `what` is `again`, to install an update that was undone or kept back, or `without`, to update
/// although some apps go. Both move the apps forward, so the page may ask by itself. Keeping apps
/// as they are would hold them back, so it has no button until the Mac draws that question (UP-23).
#[command]
pub(crate) async fn updates_row(app: Shared<'_>, id: String, what: String) -> Res<()> {
    let again = match what.as_str() {
        "again" => true,
        "without" => false,
        _ => return Err("unknown answer".into()),
    };
    let template = engine(app, move |m| {
        let template = m
            .space(&id)
            .and_then(|r| r.template.clone())
            .ok_or_else(|| sealedoff_engine::EngineError::NoSuchSpace(id.clone()))?;
        if again {
            m.release_template(&template)?;
        } else {
            m.answer_asks(&template)?;
        }
        Ok(template)
    })
    .await?;
    crate::jobs::send(&app.handle, template, Task::Update, true);
    app.handle.emit("updates-changed", ());
    Ok(())
}

/// Copies the page's report to the Mac's clipboard (*Copy report*).
#[command]
pub(crate) async fn updates_copy(text: String) -> Res<()> {
    // A random number marks the copy as SealedOff's own.
    let mut mark = [0u8; 8];
    getrandom::fill(&mut mark).map_err(Refused::other)?;
    tomac::put(text.as_bytes(), u64::from_le_bytes(mark))
        .map(|_| ())
        .ok_or_else(|| crate::engine::keyed("error.notCopied", "", ""))
}

/// Does what may be done now without a question: *Tonight*, and the restart of Spaces that nobody
/// is looking at.
///
/// `alone` is for how many seconds nobody has used the Mac, `on_power` whether it is plugged in,
/// and `locked` whether it was locked just now. Nothing happens before the terms are agreed.
pub(crate) async fn look(handle: &Handle, alone: u64, on_power: bool, locked: bool) {
    let app = handle.state();
    let d: Arc<Desktop> = app.desktop.clone();
    let needed = crate::engine::engine(app, |m| Ok(m.terms_standing().needed())).await;
    if needed.unwrap_or(true) {
        return;
    }
    // *Tonight*: the yes stands for a day, and is used once.
    let tonight = {
        let mut t = TONIGHT.lock().unwrap();
        if t.as_ref().is_some_and(|x| !x.stands(unix_now())) {
            *t = None;
        }
        t.clone()
            .filter(|x| x.moment(locked, on_power.then_some(alone), unix_now()))
    };
    if let Some(t) = tonight {
        *TONIGHT.lock().unwrap() = None;
        let lines = plan_for(&d, &t.spaces).await;
        let unfinished = carry_out(app, lines, "feed.update.restarted").await;
        notify_not_finished(app, &unfinished);
        handle.emit("updates-changed", ());
    }
    if alone < ALONE_FOR || locked {
        return;
    }
    // A running Space with no window open is restarted on its own, once the Mac has been left alone
    // (UP-12). If it is not known whether a Space has a window, it counts as having one.
    let d2 = d.clone();
    let ids = crate::shell::spawn_blocking(move || {
        let live = live(&d2);
        let m = d2.engine.lock().unwrap();
        m.restart_by_themselves(&|id| live.get(id).copied().unwrap_or((true, true)))
    })
    .await
    .unwrap_or_default();
    if ids.is_empty() {
        return;
    }
    let lines = plan_for(&d, &ids).await;
    // Time has passed since the choice was made, so each Space is checked again: it must still be
    // one that opens again by itself, with nothing going on in it.
    let lines = lines
        .into_iter()
        .filter(|l| l.after == After::Reopens && l.busy.is_empty())
        .collect();
    let unfinished = carry_out(app, lines, "feed.update.restartedItself").await;
    notify_not_finished(app, &unfinished);
    handle.emit("updates-changed", ());
}

/// Returns the plan's lines for those of `spaces` that still run on older apps, as things are now.
async fn plan_for(d: &Arc<Desktop>, spaces: &[String]) -> Vec<PlanLine> {
    let (d, spaces) = (d.clone(), spaces.to_vec());
    crate::shell::spawn_blocking(move || {
        let live = live(&d);
        let m = d.engine.lock().unwrap();
        let plan = m.update_plan(&|id| live.get(id).copied().unwrap_or_default());
        plan.ticked(&spaces).into_iter().cloned().collect()
    })
    .await
    .unwrap_or_default()
}

/// Starts the background checks: `look` once a minute, and when the Mac locks.
///
/// It also sets what a press on the update mark of a Space's window does. In the journeys the
/// checks do not run; a test calls `look` when it wants one.
pub(crate) fn watch(handle: Handle) {
    // A press on the mark opens the Updates page at that Space. It restarts nothing.
    let h = handle;
    handle.state().desktop.on_update_mark(move |id| {
        let h2 = h;
        h.run_on_main_thread(move || crate::engine::show_main(&h2));
        h.emit("panel-go", ("updates", id));
    });
    crate::pause::watch(&handle);
    if crate::journeys::enabled() {
        return;
    }
    let h = handle;
    crate::shell::spawn(async move {
        let d = h.state().desktop.clone();
        let _ = crate::shell::spawn_blocking(move || crate::newer::started(&d)).await;
        loop {
            crate::engine::tokio_sleep(60).await;
            let (on_power, alone) = crate::engine::alone();
            let d = h.state().desktop.clone();
            let _ = crate::shell::spawn_blocking(move || d.chips_shown_everywhere()).await;
            look(&h, alone, on_power, false).await;
            look_for_newer(&h, false);
        }
    });
    // A thread of its own waits for the Mac to lock.
    std::thread::spawn(move || {
        for e in sealedoff_platform_macos::watch_locks() {
            if e != sealedoff_platform_macos::LockEvent::ScreenLocked {
                continue;
            }
            // The app's own work at the lock, which closes Spaces, gets five seconds to finish
            // first.
            std::thread::sleep(std::time::Duration::from_secs(5));
            // Any program can send this message, so nothing is done unless the Mac says that it is
            // locked.
            if !sealedoff_platform_macos::screen_is_locked() {
                continue;
            }
            let h = handle;
            crate::shell::block_on(async move { look(&h, 0, false, true).await });
        }
    });
}

/// Looks for a newer SealedOff, if it is time or the user `asked`, on a thread of its own.
///
/// Whoever has not agreed to the terms is not looked after, nor whoever turned updates off, unless
/// they ask.
pub(crate) fn look_for_newer(handle: &Handle, asked: bool) {
    if crate::journeys::enabled() {
        return;
    }
    let h = *handle;
    crate::shell::spawn_blocking(move || {
        let d = h.state().desktop.clone();
        let may = asked || by_itself(&d);
        if may && !d.engine.lock().unwrap().terms_standing().needed() {
            crate::newer::look(&d, asked, || h.emit("updates-changed", ()));
        }
    });
}

/// Returns whether updates may be fetched without the user asking: they are switched on and not
/// paused, and the record of that choice can be trusted.
pub(crate) fn by_itself(d: &Desktop) -> bool {
    d.engine.lock().unwrap().updates_standing().by_itself()
}

/// Returns the line about updates for the menu bar panel, or `None` if there is nothing to tell.
///
/// The panel must never wait for the engine. If the engine is busy, the line is left out this time.
pub(crate) fn told(d: &Arc<Desktop>, t: &Strings) -> Option<String> {
    use sealedoff_engine::updates::Told;
    if crate::newer::asking() {
        let page = t.t("nav.updates", &[]);
        let what = t.t("updates.told.asking", &[]);
        return Some(t.t("updates.side", &[("page", &page), ("what", &what)]));
    }
    if let Some(line) = crate::newer::told(t) {
        return Some(line);
    }
    // The panel never waits for the engine: busy now, it says nothing this time.
    let ids = d.engine.try_lock().ok()?.running_ids();
    let open: Vec<String> = ids
        .into_iter()
        .filter(|id| d.space(id).is_some_and(|v| !v.windows().is_empty()))
        .collect();
    let view = d
        .engine
        .try_lock()
        .ok()?
        .updates_view(&|id| open.iter().any(|o| o == id));
    let what = match view.told? {
        Told::Untrusted => t.t("updates.told.untrusted", &[]),
        Told::Off => t.t("updates.told.off", &[]),
        Told::Paused => t.t("updates.told.paused", &[]),
        Told::Finish => t.t("updates.told.finish", &[]),
        Told::Look => t.t("updates.told.look", &[]),
        Told::Undone => t.t("updates.told.undone", &[]),
    };
    let page = t.t("nav.updates", &[]);
    Some(t.t("updates.side", &[("page", &page), ("what", &what)]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each Space has a line, ticked at first, that says what is going on in it and whether its
    /// files are erased.
    #[test]
    fn the_sheet_names_each_space_and_what_is_lost() {
        let t = Strings::of("en", None);
        let of = |name: &str, after, busy| PlanLine {
            space: name.to_lowercase(),
            name: name.into(),
            after,
            busy,
        };
        let s = Sheet::of(
            &t,
            &[
                of("Work", After::Reopens, vec![Busy::Sound]),
                of("Once", After::Erased, vec![]),
            ],
        );
        assert!(s.title.contains("Work") && s.title.contains("Once"));
        assert_eq!(s.ticks.len(), 2);
        assert!(s.ticks.iter().all(|k| k.on && !k.fixed));
        assert_eq!((s.ticks[0].erases, s.ticks[1].erases), (false, true));
        assert!(s.ticks[0].line.contains(&busy_line(&t, &Busy::Sound)));
        // The button for a yes that erases files says so.
        assert_ne!(s.yes, s.yes_erasing);
    }

    /// The message names every Space whose update did not finish, and there is none if all did.
    #[test]
    fn an_update_that_failed_somewhere_is_never_said_to_be_done() {
        let t = Strings::of("en", None);
        assert!(not_finished(&t, &[]).is_none());
        let said = not_finished(&t, &["Work".into(), "Money".into()]).unwrap();
        assert_eq!(said.key(), "error.updateNotFinished");
        let names = said.field("space").and_then(|v| v.as_str()).unwrap();
        assert!(names.contains("Work") && names.contains("Money"));
    }
}
