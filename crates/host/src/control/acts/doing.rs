// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes a list of changes an assistant asked for, in order.
//!
//! Time passes between the plan or the user's yes and the change itself. So each change is prepared
//! once more just before it is made, while nothing else can change the Space, and is made only if
//! it still is what was agreed to.
//!
//! How it works:
//! 1. [`make`] goes through the list. The first change that fails ends it, and so does the end of
//!    the connection.
//! 2. [`run`] makes one change. It marks the Space busy, compares the change with what was agreed
//!    ([`still`]), and then calls the engine or the same functions as the app's window.
//! 3. Work that takes long, such as building a template, goes into the line of jobs, and the answer
//!    names the job.
//!
//! Where it fits:
//! - Called by `mod.rs`, for `do` and after a yes to `ask`.
//! - What a change is, is worked out in `case.rs`. The jobs run in `jobs.rs`.

use super::super::words::Line;
use super::super::{serve, state, with_engine};
use super::case::prepare;
use super::{change_said, code_of, engine_said, no, Act, Run, Who};
use crate::engine::{self, Res};
use sealedoff_control::parse::Asked;
use sealedoff_control::{wire, Code, Refusal};
use sealedoff_engine::assistants::Websites;
use sealedoff_engine::jobs::Task;
use sealedoff_engine::{EngineError, SpaceManager};
use serde_json::{json, Value};
use std::sync::Arc;

/// Makes the changes in their order, and returns the answer to the assistant: what became of each.
///
/// The first change that fails ends the list, and so does the end of the connection. `yes` says
/// that the user agreed to the list.
pub(super) fn make(who: &Who, list: &[(&Asked, Act)], yes: bool) -> Value {
    // Every change is reported: done, failed, or not reached.
    let mut done = Vec::new();
    let mut failed: Option<Refusal> = None;
    for (i, (a, x)) in list.iter().enumerate() {
        if failed.is_none() && !serve::stands(who.id) {
            failed = Some(no(Code::Ended));
        }
        if failed.is_some() {
            done.push(json!({"change": a.change.name, "outcome": "not-reached"}));
            continue;
        }
        match run(who, a, x, yes) {
            Ok(more) => {
                with_engine(who.app, |m| {
                    let new = more
                        .get("space")
                        .and_then(Value::as_str)
                        .and_then(|s| m.meant_space(s))
                        .map(|r| r.id.clone());
                    let about = x.space.clone().or(new).filter(|s| m.space(s).is_some());
                    if x.run != Run::Nothing {
                        m.note_assistant(x.note, about.as_deref());
                    }
                });
                let jobs = more.get("jobs").and_then(Value::as_array);
                let started = more.get("job").is_some() || jobs.is_some_and(|j| !j.is_empty());
                let mut v = json!({
                    "change": a.change.name,
                    "outcome": if started { "started" } else { "done" },
                });
                let on = x
                    .space
                    .as_deref()
                    .and_then(|s| with_engine(who.app, |m| m.told_as("space", s)));
                if let (Some(o), Some(id)) = (v.as_object_mut(), on) {
                    o.insert("space".into(), id.into());
                }
                if let (Some(o), Value::Object(more)) = (v.as_object_mut(), more) {
                    o.extend(more);
                }
                done.push(v);
            }
            Err(c) => {
                done.push(json!({"change": a.change.name, "outcome": "failed"}));
                failed = Some(no(c).at(i + 1));
            }
        }
    }
    who.handle.emit("assistants-changed", ());
    let Some(r) = failed else {
        return wire::ok(json!({ "done": done }));
    };
    // A list that stopped part way is noted in the Audit log.
    if list.len() > 1 {
        with_engine(who.app, |m| {
            m.note_assistant("feed.assistant.stopped-short", None)
        });
    }
    let mut v = wire::refused(&[r]);
    if let Some(o) = v.as_object_mut() {
        o.insert("done".into(), done.into());
    }
    v
}

/// Returns whether two prepared changes tell the user the same, do the same and lose the same.
fn same(a: &Act, b: &Act) -> bool {
    let losses = |x: &Act| -> Vec<Line> {
        let all = x.facts.iter().filter(|l| l.is_a_loss());
        all.cloned().collect()
    };
    a.lines == b.lines && a.run == b.run && a.needs_yes == b.needs_yes && losses(a) == losses(b)
}

/// Checks that change `a`, prepared again now, is still what was planned or agreed to (`x`), and
/// that the connection still stands.
pub(super) fn still(who: &Who, m: &SpaceManager, a: &Asked, x: &Act) -> Result<(), Code> {
    if !serve::stands(who.id) {
        return Err(Code::Ended);
    }
    match prepare(who.app, m, who.id, a) {
        Ok(now) if same(&now, x) => Ok(()),
        Ok(_) => Err(Code::ChangedMeanwhile),
        Err(r) => Err(Code::parse(&r.code).unwrap_or(Code::ChangedMeanwhile)),
    }
}

/// Runs `f` while the Space is marked busy, if the change is still what was agreed to. Fails with
/// `Busy` if something else is being done to the Space.
fn while_busy(
    who: &Who,
    a: &Asked,
    x: &Act,
    key: &'static str,
    f: impl FnOnce(&Arc<sealedoff_desktop_macos::Desktop>, &str) -> Res<()> + Send + 'static,
) -> Result<(), Code> {
    let id = x.space.clone().ok_or(Code::NoSuchSpace)?;
    let _mark = engine::Mark::take(who.app, &id, key).ok_or(Code::Busy)?;
    with_engine(who.app, |m| still(who, m, a, x))?;
    f(&who.app.desktop, &id).map_err(|e| code_of(&e))
}

/// Returns the name an assistant knows a job by. The job's own number would give away how many
/// other jobs there were.
fn job_told(who: &Who, n: u64) -> Option<String> {
    with_engine(who.app, |m| m.told_as("job", &n.to_string()))
}

/// Puts a job in line for `template` and lets it run. Returns the job's number.
fn enqueue(who: &Who, template: &str, task: Task) -> Result<u64, Code> {
    let n = crate::jobs::enqueue(who.handle, template, task, true).map_err(|e| code_of(&e))?;
    crate::jobs::go(who.handle, n);
    // Remembered with the connection, which may cancel only the jobs it began itself.
    state(|s| {
        if let Some(c) = s.conns.get_mut(&who.id) {
            c.jobs.insert(n);
        }
    });
    Ok(n)
}

/// Makes one change, and returns what the assistant is told of it besides *done*.
///
/// Each arm checks with [`still`] that the change is what was agreed to, under the same lock or
/// busy mark that it is made under. `yes` says that the user agreed to it.
fn run(who: &Who, a: &Asked, x: &Act, yes: bool) -> Result<Value, Code> {
    let app = who.app;
    let hide = app.settings_now().hide_details;
    let id = x.space.clone().unwrap_or_default();
    // A change to an existing Space marks it busy while it is made, and is refused if something
    // else is being done to the Space.
    let simple = |f: &mut dyn FnMut(&mut SpaceManager) -> Result<(), Code>| -> Result<(), Code> {
        let _mark = match &x.space {
            Some(id) => Some(engine::Mark::take(app, id, "busy.changing").ok_or(Code::Busy)?),
            None => None,
        };
        with_engine(app, |m| {
            still(who, m, a, x)?;
            f(m)
        })
    };
    let ok = Ok(json!({}));
    match &x.run {
        Run::Nothing => return ok,
        Run::Make(new) => {
            let made = with_engine(app, |m| {
                still(who, m, a, x)?;
                m.make_as(new, yes).map_err(change_said)
            })?;
            follow_up(who, &made.id);
            let told = with_engine(app, |m| m.told_as("space", &made.id));
            return Ok(json!({ "space": told }));
        }
        Run::Set(w, agreed) => {
            let mut applied = sealedoff_engine::Applied::Now;
            simple(&mut |m| {
                applied = m.change_as(&id, w, agreed, hide).map_err(change_said)?;
                Ok(())
            })?;
            // Only a new way to the internet can need something built.
            if agreed.iter().any(|d| d.field == "connection") {
                follow_up(who, &id);
            }
            app.desktop.restyle(&id);
            if applied != sealedoff_engine::Applied::Now {
                return Ok(json!({"after_restart": true}));
            }
        }
        Run::Forgets(on) => {
            simple(&mut |m| m.set_forgets(&id, *on).map(|_| ()).map_err(engine_said))?;
            app.desktop.restyle(&id);
        }
        Run::Delete => {
            while_busy(who, a, x, "busy.deleting", engine::delete_now)?;
            // Only once the Space is gone: the deletion can be refused, and then its jobs must go
            // on.
            app.jobs.forget_space(&id);
        }
        Run::Start => {
            // The user has just read what this Space is, in the question they said yes to.
            shown(who, a, x, &id)?;
            let conn = who.id;
            while_busy(who, a, x, "busy.starting", move |d, i| {
                // By the time the engine gets to this start, the connection may have ended.
                engine::open_by(d, i, |eng| match serve::stands(conn) {
                    true => eng.start(i),
                    false => Err(EngineError::NotRunning(i.into())),
                })
            })?;
        }
        Run::Stop => while_busy(who, a, x, "busy.stopping", |d, i| {
            d.stop(i).map_err(|e| engine::explain(e.into()))
        })?,
        Run::Restart => while_busy(who, a, x, "busy.restarting", engine::restart_now)?,
        Run::Open(what) => {
            let conn = who.id;
            if x.needs_yes {
                shown(who, a, x, &id)?;
            }
            with_engine(app, |m| still(who, m, a, x))?;
            let how = crate::shell::block_on(engine::open_staged_if(
                app,
                id.clone(),
                what.clone(),
                !x.needs_yes,
                Arc::new(move || serve::stands(conn)),
            ))
            .map_err(|e| code_of(&e))?;
            return Ok(json!({ "shown": how }));
        }
        Run::Sites(names, to) => simple(&mut |m| {
            if *to == Websites::Block {
                let mut d = m.door();
                if !d.blocks(&id, names) {
                    return Err(Code::TooMuch);
                }
                m.keep_door(&d).map_err(engine_said)?;
            }
            m.change_websites(&id, names, *to).map_err(engine_said)
        })?,
        Run::MakeFirewall(f) => {
            let mut made = String::new();
            simple(&mut |m| {
                made = m.make_firewall(f.clone()).map_err(engine_said)?;
                Ok(())
            })?;
            let told = with_engine(app, |m| m.told_as("firewall", &made));
            return Ok(json!({ "firewall": told }));
        }
        Run::ChangeFirewall(f, version, new) => {
            let mut now = 0;
            simple(&mut |m| {
                now = m
                    .change_firewall(f, Some(*version), new.clone())
                    .map_err(engine_said)?;
                Ok(())
            })?;
            return Ok(json!({ "version": now }));
        }
        Run::DeleteFirewall(f) => {
            simple(&mut |m| m.delete_firewall(f, false).map_err(engine_said))?
        }
        Run::Path(path) => {
            simple(&mut |m| {
                m.set_firewalls(&id, path.clone())
                    .map(|_| ())
                    .map_err(engine_said)
            })?;
            app.desktop.restyle(&id);
        }
        Run::TurnApp(what, on) => simple(&mut |m| m.set_app(&id, what, *on).map_err(engine_said))?,
        Run::Snapshot => while_busy(who, a, x, "busy.stopping", engine::snapshot_now)?,
        Run::Restore(name) => {
            let name = name.clone();
            while_busy(who, a, x, "busy.restoring", move |d, i| {
                engine::restore_now(d, i, &name)
            })?
        }
        Run::Build(template, task) => {
            with_engine(app, |m| still(who, m, a, x))?;
            return Ok(json!({"job": job_told(who, enqueue(who, template, task.clone())?)}));
        }
        Run::Kit(kit) => {
            let (template, _) = with_engine(app, |m| {
                still(who, m, a, x)?;
                m.prepare_kit(&id, kit).map_err(engine_said)
            })?;
            // A kit's own options (opening its websites, reaching GitHub, letting its tool work
            // without asking) are for the user to turn on. An assistant gets none of them.
            let task = Task::Kit {
                kit: kit.clone(),
                space: id.clone(),
                sites: false,
                github: false,
                packages: false,
                without_asking: None,
            };
            return Ok(json!({"job": job_told(who, enqueue(who, &template, task)?)}));
        }
        Run::CheckUpdates => {
            use sealedoff_engine::updates::Standing;
            let (seen, rest, believed) = with_engine(app, |m| {
                let due = m.updates_to_check().map_err(engine_said)?;
                let (seen, rest) = due
                    .into_iter()
                    .partition::<Vec<String>, _>(|t| m.template_used_in_sight(t));
                Ok((seen, rest, m.updates_standing() != Standing::Untrusted))
            })?;
            let jobs: Vec<Option<String>> = seen
                .iter()
                .filter_map(|t| enqueue(who, t, Task::Update).ok())
                .map(|n| job_told(who, n))
                .collect();
            // Updates for templates used only by hidden Spaces go last. The assistant isn't told of
            // those jobs and can't cancel them.
            for t in &rest {
                if let Ok(n) = crate::jobs::enqueue(who.handle, t, Task::Update, true) {
                    crate::jobs::go(who.handle, n);
                }
            }
            let mut told = json!({ "jobs": jobs });
            if let (Some(o), Some(why)) = (
                told.as_object_mut(),
                nothing_begun(&jobs, !seen.is_empty(), believed),
            ) {
                o.insert("why".into(), why.into());
            }
            return Ok(told);
        }
        Run::KeepUpdated(on) => {
            simple(&mut |m| m.set_updates(*on).map_err(engine_said))?;
            who.handle.emit("updates-changed", ());
        }
        Run::Cancel(n) => {
            let state = who.handle.state();
            crate::shell::block_on(crate::jobs::job_cancel(state, *n)).map_err(|e| code_of(&e))?;
        }
        Run::Settings(touch, details) => {
            with_engine(app, |m| still(who, m, a, x))?;
            engine::protecting_settings(app, *touch, *details, |_| ()).map_err(|_| Code::Failed)?;
        }
        // These two go through a sheet or panel of their own, in `files.rs`.
        Run::AddFile | Run::SaveFile => return Err(Code::NeedsAYes),
    }
    ok
}

/// Returns why looking for updates began no job, in words that don't give away hidden Spaces.
/// `None` if a job began.
///
/// `due`: an update was due for a Space the assistant may see. `believed`: SealedOff's record of
/// updates can be trusted.
fn nothing_begun<T>(jobs: &[T], due: bool, believed: bool) -> Option<&'static str> {
    match (jobs.is_empty(), believed, due) {
        (false, ..) => None,
        (_, false, _) => Some(
            "SealedOff does not trust its own record of updates, so nothing was looked for. \
            Tell the person: Updates in SealedOff says what to do.",
        ),
        (_, _, true) => Some("The same is on its way already: look at show jobs."),
        (_, _, false) => Some("Nothing was begun for the Spaces you may see."),
    }
}

/// Marks Space `id` as shown to the user, who has read what it is in the question they said yes to.
/// Fails if the Space is no longer what they read.
fn shown(who: &Who, a: &Asked, x: &Act, id: &str) -> Result<(), Code> {
    with_engine(who.app, |m| {
        if !m.not_shown_yet(id) {
            return Ok(());
        }
        match prepare(who.app, m, who.id, a) {
            Ok(now) if now == *x => m.assistant_space_shown(id).map_err(engine_said),
            _ => Err(Code::ChangedMeanwhile),
        }
    })
}

/// Begins building whatever a new Space or a new way to the internet needs, and updates the frame
/// of the Space's windows.
fn follow_up(who: &Who, id: &str) {
    let (template, missing) = with_engine(who.app, |m| {
        let template = m.space(id).and_then(|r| r.template.clone());
        (template, engine::appliances_missing(m, id))
    });
    for t in missing {
        crate::jobs::send(who.handle, t, Task::Prepare, true);
    }
    if let Some(t) = template {
        engine::prepare_now(who.handle, t);
    }
    who.app.desktop.restyle(id);
}

// Tests may panic: that is how a test fails.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
#[cfg(test)]
mod tests {
    use super::super::super::words::{line, Val};
    use super::super::case::act;
    use super::*;

    /// If a snapshot was taken after the user said yes, the change would lose more than they agreed
    /// to, and is not made.
    #[test]
    fn a_yes_is_not_for_a_snapshot_that_came_after_it() {
        let deletes = |n: u64, size: u64| Act {
            facts: vec![
                line("ask.fact.size").with("size", Val::Size(size)),
                line("ask.fact.snapshots").with("n", Val::Count(n)),
            ],
            ..act(None, true, "erases", "", vec![], Run::Delete)
        };
        assert!(same(&deletes(2, 10), &deletes(2, 11)), "a size moves");
        assert!(!same(&deletes(2, 10), &deletes(3, 10)));
    }

    /// When looking for updates began no job, the assistant is told why.
    #[test]
    fn updates_that_were_not_begun_are_not_said_to_be() {
        assert_eq!(nothing_begun(&["job-1"], true, true), None);
        let told: Vec<&str> = [(true, true), (false, true), (false, false)]
            .into_iter()
            .map(|(due, believed)| nothing_begun::<u64>(&[], due, believed).unwrap())
            .collect();
        assert!(told[0] != told[1] && told[1] != told[2]);
        for words in told {
            assert!(!words.contains("hidden"), "{words}");
        }
    }
}
