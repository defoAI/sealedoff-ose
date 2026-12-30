// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs SealedOff's own work one job at a time, and tells the screen how it goes.
//!
//! A job changes a template: it builds it, updates it, or adds or removes an app, a kit or a
//! language. A build takes minutes and a lot of the Mac's memory, so jobs wait in one line. The
//! line itself, [`sealedoff_engine::jobs::Jobs`], is the engine's and only keeps the order; this
//! file does the work.
//!
//! How it works:
//! 1. [`enqueue`] puts a job in the line and saves the line, so that what the user asked for
//!    outlives a quit.
//! 2. [`go`] gives the job a thread, which waits there for the job's turn.
//! 3. `turn` plans the job against how things are now, builds the template, and commits the build.
//!    The engine's lock is not held while the build runs.
//! 4. A build that lacks the internet or room on the disk keeps its turn and starts again when it
//!    has them.
//! 5. Whenever a job is added, begins or ends, the event `jobs-changed` tells the screen to read
//!    the line again.
//!
//! Where it fits:
//! - Jobs come from the app's commands (`engine/`, `ready.rs`, `updates.rs`), from assistants
//!   (`control/acts/doing.rs`), and from the keeper in `engine/templates.rs`, which looks for work
//!   by itself.
//! - The commands below are called by the app's page; [`activity`], [`busy_with`] and [`queued`]
//!   are the parts of the overview (`spaces.rs`) that are about jobs.
//! - `menubar/jobwords.rs` puts the same [`Activity`] into words for the menu bar panel.

use crate::engine::{engine, App, Refused, Res};
use crate::notify::Click;
use crate::shell::{Handle, Shared};
use crate::spaces::{Busy, Queued};
use crate::util::blocking;
use sealedoff_command::command;
use sealedoff_engine::jobs::{patience, Called, End, Job, Plan, Snapshot, State, Stop, Task};
use sealedoff_engine::monitor::Step;
use sealedoff_engine::templates::{BUILDER_CPUS, BUILDER_MB};
use sealedoff_engine::EngineError;
use serde::Serialize;

/// The error a command returns for a job the user cancelled. The page shows no message for it,
/// because the activity list already says so.
const CANCELLED: &str = "cancelled";
/// The error a command returns for a job that could not be finished. The activity list shows that
/// too.
const ENDED: &str = "ended";

/// Returns whether this Mac has a way to the internet. A UI test can pretend that it has none.
pub fn online() -> bool {
    !crate::journeys::pretend_offline()
        && (crate::journeys::needs_no_network() || sealedoff_engine::jobs::has_route())
}

// Running the jobs.

/// Puts a job for `template` in the line, saves the line, and returns the job's number.
///
/// `asked` means that the user asked for it: such a job goes before those SealedOff starts by
/// itself, and outlives a quit. (A template's first build is not saved: it is asked for again
/// because its Space needs it.) Fails with [`Refused::Busy`] if the same work is in the line
/// already, or if the user cancelled this template's job and nobody has asked for it since. Waits
/// for the engine's lock, so it must not run on the UI thread.
pub(crate) fn enqueue(handle: &Handle, template: &str, task: Task, asked: bool) -> Res<u64> {
    let app = handle.state();
    let id = {
        let mut m = app.desktop.engine.lock().unwrap();
        let spaces = m.job_spaces(template, &task);
        let called = m.job_called(template, &task);
        let id = app.jobs.ask(template, task, asked, spaces);
        if let Ok(id) = id {
            app.jobs.set_called(id, called);
        }
        let _ = m.keep_jobs(&app.jobs.kept());
        id.map_err(|_| Refused::Busy)?
    };
    changed(handle, &[]);
    Ok(id)
}

/// Does what [`enqueue`] does, but refuses at once if the line has any job for `template`.
///
/// The keeper uses it: it looks for work every 15 seconds, and most times there is nothing new to
/// save or to tell the screen.
pub(crate) fn enqueue_quietly(
    handle: &Handle,
    template: &str,
    task: Task,
    asked: bool,
) -> Res<u64> {
    if handle.state().jobs.has_job_for(template) {
        return Err(Refused::Busy);
    }
    enqueue(handle, template, task, asked)
}

/// Runs job `id` on a thread of its own when its turn comes. The returned handle gives how it
/// ended.
pub(crate) fn go(handle: &Handle, id: u64) -> crate::shell::JoinHandle<Res<()>> {
    let h = *handle;
    crate::shell::spawn_blocking(move || work(&h, id))
}

/// Puts a job in the line and starts it, without waiting for its end. When this returns, the screen
/// can already see the job.
pub(crate) async fn queue(app: &App, template: String, task: Task, asked: bool) -> Res<()> {
    let h = app.handle;
    let id = blocking(move || enqueue(&h, &template, task, asked)).await?;
    go(&app.handle, id);
    Ok(())
}

/// Puts a job in the line and waits until it is done.
pub(crate) async fn run(app: &App, template: String, task: Task, asked: bool) -> Res<()> {
    let h = app.handle;
    let id = blocking(move || enqueue(&h, &template, task, asked)).await?;
    go(&app.handle, id).await.map_err(Refused::other)?
}

/// Puts a job in the line and starts it, all in the background. A refusal is ignored.
pub(crate) fn send(handle: &Handle, template: String, task: Task, asked: bool) {
    let h = *handle;
    crate::shell::spawn_blocking(move || {
        if let Ok(id) = enqueue(&h, &template, task, asked) {
            go(&h, id);
        }
    });
}

/// Puts the jobs back in the line that the user had asked for before SealedOff last quit, in their
/// order, and starts them.
pub(crate) fn carry_on(handle: &Handle) {
    let app = handle.state();
    let kept = app.desktop.engine.lock().unwrap().kept_jobs();
    app.jobs.leave_alone(kept.left);
    let ids: Vec<u64> = kept
        .jobs
        .into_iter()
        .filter_map(|j| enqueue(handle, &j.template, j.task, true).ok())
        .collect();
    for id in ids {
        go(handle, id);
    }
}

/// Waits for job `id`'s turn, does the job, and gives the turn to the next one. Fails with
/// [`CANCELLED`] or [`ENDED`].
fn work(handle: &Handle, id: u64) -> Res<()> {
    let app = handle.state();
    if !app.jobs.wait_turn(id) {
        return Err(CANCELLED.into());
    }
    changed(handle, &[]);
    // The turn is given back even after a panic. A release build ends the whole app on a panic, but
    // in a development build every later job would otherwise wait for ever.
    let (how, stuck) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| turn(app, id)))
        .unwrap_or((End::Failed, false));
    let open = app.jobs.end(id, how, stuck);
    save(app);
    changed(handle, &open);
    match how {
        End::Ready | End::Dropped => Ok(()),
        End::Cancelled => Err(CANCELLED.into()),
        End::Failed => Err(ENDED.into()),
    }
}

/// Does job `id`, whose turn it is. Returns how it ended, and whether it was ended for making no
/// progress.
fn turn(app: &App, id: u64) -> (End, bool) {
    let engine = &app.desktop.engine;
    let fail = |e: &EngineError| {
        eprintln!("SealedOff: job {id}: {}", e.for_log());
        (End::Failed, false)
    };
    loop {
        // The loop goes round again whenever the build has to start over.
        let Some(job) = app.jobs.get(id).filter(|j| !j.control.cancelled()) else {
            return (End::Cancelled, false);
        };
        // A UI test may pretend the build. The real line and the real waiting are used all the
        // same.
        if let Some(out) = crate::journeys::pretend_build(&app.jobs, &job) {
            match out {
                Ok(how) => return (how, false),
                Err(why) if app.jobs.hold(id, why, || !crate::journeys::pretends(why)) => continue,
                Err(_) => return (End::Cancelled, false),
            }
        }
        // What follows a finished job, such as turning the new app on in its Space.
        let after =
            |m: &mut sealedoff_engine::SpaceManager, t: &str| match m.job_built(t, &job.task) {
                Ok(()) => (End::Ready, false),
                Err(e) => fail(&e),
            };
        // The job is planned only now: while it waited, the template or the Space may have changed.
        let (template, build) = {
            let mut m = engine.lock().unwrap();
            let (template, req) = match m.plan_job(&job.template, &job.task) {
                Ok(Plan::Build(t, req)) => (t, req),
                Ok(Plan::Done(_)) if job.task == Task::Prepare => return (End::Dropped, false),
                Ok(Plan::Done(t)) => return after(&mut m, &t),
                Ok(Plan::Gone) => return (End::Dropped, false),
                Err(e) => return fail(&e),
            };
            app.jobs
                // The plan may name another template than the job did, so the line is told which
                // one it is.
                .is_for(id, &template, m.job_spaces(&template, &job.task));
            let build = m.prepare_build(&template, req);
            (template, build)
        };
        // The build takes minutes. The engine's lock is not held meanwhile, so the rest of the app
        // keeps working.
        let timed = sealedoff_devlog::span("build", "-", || format!("job {id}: {template}"));
        let built = build.and_then(|b| {
            app.jobs.run(id, b.steps(), b.reach());
            b.with_control(job.control.clone()).run()
        });
        timed.end(built.as_ref().err());
        let mut m = engine.lock().unwrap();
        // Only a job that somebody waits for is held until the Mac can go on. A daily update is
        // left for another day.
        let wait = job.asked || job.task == Task::Prepare;
        // A build that succeeded is made the template's current one, and the job is done.
        let e = match built {
            Ok(b) => match m.commit_build(b) {
                Ok(_) => return after(&mut m, &template),
                Err(e) => return fail(&e),
            },
            Err(e) => e,
        };
        // A build that did not succeed was stopped, has to wait, or failed.
        let hold: Option<(State, u64)> = match &e {
            EngineError::Stopped(Stop::Cancelled) => {
                m.build_stopped(&template);
                return (End::Cancelled, false);
            }
            EngineError::Stopped(Stop::Again) => {
                m.build_stopped(&template);
                app.jobs.start_over(id);
                continue;
            }
            EngineError::Stopped(Stop::Offline) if wait => Some((State::Offline, 0)),
            EngineError::DiskFull { need_mb, .. } if wait => Some((State::Disk, *need_mb)),
            // A daily update without the internet is not a failure. It ends without a line in the
            // activity list, and the keeper asks for it again when the internet is back.
            EngineError::Stopped(Stop::Offline) => {
                m.build_stopped(&template);
                return (End::Dropped, false);
            }
            _ => None,
        };
        let Some((why, need_mb)) = hold else {
            m.build_failed(&template, &e);
            fail(&e);
            return (End::Failed, matches!(e, EngineError::Stopped(Stop::Stuck)));
        };
        // The job keeps its turn until what it lacks is there, or the user cancels it or chooses
        // Try again.
        m.build_stopped(&template);
        drop(m);
        eprintln!("SealedOff: job {id} waits: {}", e.for_log());
        let room = || {
            app.settings_path
                .parent()
                .and_then(sealedoff_engine::free_bytes)
                .is_none_or(|b| b >> 20 >= need_mb)
        };
        let mended = || match why {
            State::Offline => online(),
            _ => room(),
        };
        if !app.jobs.hold(id, why, mended) {
            return (End::Cancelled, false);
        }
    }
}

/// Saves the jobs the user asked for in the engine's sealed record, as the line is now.
fn save(app: &App) {
    let mut m = app.desktop.engine.lock().unwrap();
    if let Err(e) = m.keep_jobs(&app.jobs.kept()) {
        eprintln!(
            "SealedOff: what was asked for could not be kept: {}",
            e.for_log()
        );
    }
}

/// Tells the page that the line has changed, so that it reads it at once. The page also opens the
/// Spaces in `open`, which have just become ready.
fn changed(handle: &Handle, open: &[String]) {
    handle.emit("jobs-changed", open);
}

// What the user can do with a job.

/// Puts a waiting job first in the line. The running job is not interrupted.
#[command]
pub(crate) async fn job_next(app: Shared<'_>, id: u64) -> Res<()> {
    app.jobs.do_next(id);
    settle(app).await
}

/// Cancels a job. If its template was never built, it is not built again until somebody asks for
/// it.
#[command]
pub(crate) async fn job_cancel(app: Shared<'_>, id: u64) -> Res<()> {
    let h = app.handle;
    blocking(move || {
        let app = h.state();
        if let Some(j) = app.jobs.get(id) {
            let never = app.desktop.engine.lock().unwrap().never_built(&j.template);
            app.jobs.cancel(id, never);
        }
        save(app);
        changed(&h, &[]);
        Ok(())
    })
    .await
}

/// Tries a job again: the running job starts over, and a failed one goes back in the line.
#[command]
pub(crate) async fn job_again(app: Shared<'_>, id: u64) -> Res<()> {
    let h = app.handle;
    blocking(move || {
        if let Some(f) = h.state().jobs.again(id) {
            // If the job was adding an app to a Space, this is that Space.
            let into = match &f.task {
                Task::Change { add, .. } if !add.is_empty() => f.task.space().map(String::from),
                _ => None,
            };
            // `enqueue` refuses only if the same work is in the line already, and that job then
            // stands for this one.
            if let Ok(id) = enqueue(&h, &f.template, f.task, true) {
                let done = go(&h, id);
                // A second try that succeeds ends as the first would have: the app is ready in its
                // Space.
                if let Some(space) = into {
                    let h = h;
                    crate::shell::spawn(async move {
                        if matches!(done.await, Ok(Ok(()))) {
                            crate::addapps::added(&h, space);
                        }
                    });
                }
            }
        }
        changed(&h, &[]);
        Ok(())
    })
    .await
}

/// Removes a failed job from the activity list. Its template is not built again until somebody
/// asks.
#[command]
pub(crate) async fn job_put_away(app: Shared<'_>, id: u64) -> Res<()> {
    app.jobs.put_away(id);
    settle(app).await
}

/// Sets whether Space `space` opens by itself once it is ready.
#[command]
pub(crate) fn open_when_ready(app: Shared<'_>, space: String, on: bool) {
    app.jobs.open_when_ready(&space, on);
    changed(&app.handle, &[]);
}

/// Starts the first build of Space `space`'s template again, after it was cancelled.
#[command]
pub(crate) async fn get_ready(app: Shared<'_>, space: String) -> Res<()> {
    let t = engine(app, move |m| {
        Ok(m.space(&space).and_then(|r| r.template.clone()))
    })
    .await?;
    if let Some(t) = t {
        crate::engine::prepare_now(&app.handle, t);
    }
    Ok(())
}

/// Saves the line and tells the page that it has changed.
async fn settle(app: &App) -> Res<()> {
    let h = app.handle;
    blocking(move || {
        save(h.state());
        changed(&h, &[]);
        Ok(())
    })
    .await
}

/// Posts a notification that something is ready or could not be finished. Returns `false` if
/// SealedOff's window is in front: the user sees it there, so nothing is posted.
///
/// The page gives the words, so that they are the same as in its activity list.
#[command]
pub(crate) fn tell(
    app: Shared<'_>,
    title: String,
    body: String,
    action: String,
    space: Option<String>,
) -> bool {
    let front = app.handle.window().seen().focused;
    if front {
        return false;
    }
    let id = format!("sealedoff.ready.{}", space.as_deref().unwrap_or_default());
    crate::notify::post(
        &app.handle,
        &id,
        &title,
        &body,
        &action,
        Click::Ready(space),
    );
    true
}

// What the page draws.

/// The line of jobs as the page gets it. Spaces and templates are given by id: the page has their
/// names.
#[derive(Serialize, Default)]
pub struct Activity {
    /// The job whose turn it is.
    pub now: Option<JobView>,
    pub waiting: Vec<JobView>,
    pub failed: Vec<Line>,
    pub finished: Vec<Line>,
    /// The Spaces that open by themselves once they are ready.
    pub open: Vec<String>,
    /// The templates whose job was cancelled. Nothing is built for them until somebody asks.
    pub left: Vec<String>,
}

/// What a job is about, the same for a job that runs, waits or has ended.
#[derive(Serialize)]
pub struct About {
    pub id: u64,
    /// What the job does: `prepare`, `update`, `reset`, `install`, `remove`, `check`, `trim`,
    /// `kit`, `kitOut` or `language`.
    #[serde(rename = "do")]
    pub kind: &'static str,
    /// The id of the app, kit or language.
    pub item: Option<String>,
    /// The app's name, from the catalog.
    pub label: Option<String>,
    /// Whether the job gets its Space ready for the first time.
    pub first: bool,
    pub template: String,
    /// The Space the job was asked for in, if it was asked for in one.
    pub space: Option<String>,
    /// Every Space the job is for.
    pub spaces: Vec<String>,
    /// Whether the user asked for it.
    pub asked: bool,
}

/// A job that runs or waits, as the page draws it.
#[derive(Serialize)]
pub struct JobView {
    #[serde(flatten)]
    pub about: About,
    /// How the job stands: `waiting`, `working`, `slow`, `offline` or `disk`.
    pub state: &'static str,
    /// Whether the build had to start again.
    pub again: bool,
    pub steps: Vec<Step>,
    /// The builder VM's processors, shown only with the Advanced switch on.
    pub cpus: u32,
    /// The builder VM's memory.
    pub memory_mb: u64,
    /// The hosts the builder may reach. Empty if the build needs no internet.
    pub hosts: Vec<String>,
}

/// A job that has ended, as the page draws it.
#[derive(Serialize)]
pub struct Line {
    #[serde(flatten)]
    pub about: About,
    pub how: End,
    /// Whether it was ended for making no progress.
    pub stuck: bool,
    /// When it ended, in seconds since 1970.
    pub at: u64,
}

/// Returns what a job is about, from the parts that a running, a failed and a finished job all
/// have.
fn about(
    id: u64,
    template: &str,
    task: &Task,
    spaces: &[String],
    called: &Called,
    asked: bool,
) -> About {
    About {
        id,
        kind: task.kind(),
        item: task.item().map(Into::into),
        label: called.app.clone(),
        first: called.first,
        template: template.into(),
        space: task.space().map(Into::into),
        spaces: spaces.to_vec(),
        asked,
    }
}

/// Returns how a job stands, as one word for the page.
///
/// A working job counts as `offline` as soon as the Mac has no internet and the build needs it, and
/// as `slow` when its step has made no progress for longer than is usual for that step.
fn state_of(j: &Job) -> &'static str {
    match j.state {
        State::Waiting => "waiting",
        State::Offline => "offline",
        State::Disk => "disk",
        State::Working if crate::journeys::pretend_slow() => "slow",
        State::Working if !j.hosts.is_empty() && !online() => "offline",
        State::Working => match &j.steps {
            Some(s) if j.control.quiet(s) >= patience(s.running().unwrap_or("start")).0 => "slow",
            _ => "working",
        },
    }
}

/// Returns a running or waiting job as the page draws it.
fn view(j: &Job) -> JobView {
    JobView {
        about: about(j.id, &j.template, &j.task, &j.spaces, &j.called, j.asked),
        state: state_of(j),
        again: j.again,
        steps: j.steps.as_ref().map(|s| s.list()).unwrap_or_default(),
        cpus: BUILDER_CPUS,
        memory_mb: BUILDER_MB,
        hosts: j.hosts.clone(),
    }
}

/// Returns the line of jobs as the page draws it: the running job, those that wait, and how the
/// last ones ended.
pub fn activity(n: &Snapshot) -> Activity {
    Activity {
        now: n.running.as_ref().map(view),
        waiting: n.waiting.iter().map(view).collect(),
        failed: n
            .failed
            .iter()
            .map(|f| Line {
                about: about(f.id, &f.template, &f.task, &f.spaces, &f.called, true),
                how: End::Failed,
                stuck: f.stuck,
                at: f.at,
            })
            .collect(),
        finished: n
            .finished
            .iter()
            .map(|f| Line {
                about: about(f.id, &f.template, &f.task, &f.spaces, &f.called, f.asked),
                how: f.how,
                stuck: false,
                at: f.at,
            })
            .collect(),
        open: n.open.iter().cloned().collect(),
        left: n.left.iter().cloned().collect(),
    }
}

/// Returns the jobs for `template`, the running one first and the others in their order.
fn on<'a>(n: &'a Snapshot, template: &'a str) -> impl Iterator<Item = &'a Job> {
    n.running
        .iter()
        .chain(&n.waiting)
        .filter(move |j| j.template == template)
}

/// Returns what `template` is busy with: its running job, or else its first in the line. `None` if
/// it has no job.
pub fn busy_with(n: &Snapshot, template: &str) -> Option<Busy> {
    on(n, template).next().map(|j| Busy {
        key: match j.task.kind() {
            "prepare" | "language" => "busy.preparing",
            "update" => "busy.updating",
            "reset" => "busy.resetting",
            "install" | "kit" => "busy.installing",
            "check" => "busy.checking",
            _ => "busy.removing",
        },
        app: j.task.item().map(Into::into),
        stage: match state_of(j) {
            "working" => None,
            s => Some(s),
        },
        from_locked: false,
    })
}

/// Returns the apps and kits that will be added to or removed from templates later, after the job
/// that [`busy_with`] shows for that template.
pub fn queued(n: &Snapshot) -> Vec<Queued> {
    let mut seen = std::collections::HashSet::new();
    n.running
        .iter()
        .chain(&n.waiting)
        // The first job of each template is what it is busy with, so it is left out here.
        .filter(|j| !seen.insert(j.template.clone()))
        .filter_map(|j| {
            let what = match j.task.kind() {
                "install" | "kit" => "install",
                "remove" | "kitOut" => "remove",
                _ => return None,
            };
            Some(Queued {
                template: j.template.clone(),
                app: j.task.item()?.into(),
                what,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sealedoff_engine::jobs::Jobs;

    /// A template shows its first job; the others are listed as queued.
    #[test]
    fn a_template_is_busy_with_its_first_job_and_the_rest_wait() {
        let j = Jobs::new(|| true);
        let change = |a: &str| Task::Change {
            add: vec![a.into()],
            remove: vec![],
            enable_in: None,
        };
        let a = j.ask("everyday", Task::Update, true, vec![]).unwrap();
        j.ask("everyday", change("gimp"), true, vec![]).unwrap();
        j.ask("browser", change("vim"), true, vec!["work".into()])
            .unwrap();
        j.wait_turn(a);
        let n = j.snapshot();
        let b = busy_with(&n, "everyday").unwrap();
        assert_eq!((b.key, b.stage), ("busy.updating", None));
        let b = busy_with(&n, "browser").unwrap();
        assert_eq!((b.key, b.stage), ("busy.installing", Some("waiting")));
        assert!(busy_with(&n, "empty").is_none());
        let q = queued(&n);
        assert_eq!(q.len(), 1);
        assert_eq!((q[0].app.as_str(), q[0].what), ("gimp", "install"));
        let v = serde_json::to_value(activity(&n)).unwrap();
        assert_eq!(v["now"]["do"], "update");
        assert_eq!(v["waiting"][1]["item"], "vim");
        assert_eq!(v["waiting"][1]["state"], "waiting");
    }
}
