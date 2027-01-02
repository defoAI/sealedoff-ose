// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The line of SealedOff's own work: every template build is a job here, whether the user asked for
//! it or not.
//!
//! Builds are heavy and change shared templates, so one job runs at a time, and the rest wait in
//! the order the screen shows. A job is only a description ([`Task`]), not a prepared build. What
//! has to be done is worked out when its turn comes. Two changes to one template therefore follow
//! each other, a failed job can be tried again, and what the user asked for survives a quit
//! ([`Kept`]).
//!
//! How it works:
//! 1. `ask` puts a job in line: after the last job the user asked for, if the user asked for this
//!    one, and at the end otherwise. The same job is not taken twice.
//! 2. The job's own thread waits in `wait_turn`, works out what to do (`plan_job`), and calls `run`
//!    for each attempt.
//! 3. While it builds, its [`Control`] tells when it must end: cancelled, started over, without
//!    internet, or stuck. The builder's agent reports every 15 seconds that it is alive, so only
//!    steps and bytes that move show that a package manager is not hanging.
//! 4. `hold` keeps the turn while there is no internet or no room. `end` finishes the job, and the
//!    next one begins.
//!
//! Where it fits:
//! - `crates/host/src/jobs.rs` runs the threads and draws the line; the builds themselves are in
//!   `templates/`.
//! - `jobs/plan.rs` works out what a job has to do at its turn, and `jobs/control.rs` watches a
//!   running build.
//! - `updates.rs` decides when updates are asked for.

mod control;
mod plan;

pub use control::{has_route, patience, Control, Stop, OFFLINE_ENDS};
pub use plan::Plan;

use crate::error::say;
use crate::monitor::Steps;
use crate::templates::{step, BuildRequest};
use crate::{sealed::Record, EngineError, SpaceManager};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// The sealed record of the jobs that the user asked for and that are not done yet, in the state
/// folder. It names only Spaces, and apps and kits from SealedOff's own lists.
pub const RECORD: &str = "jobs.json";

/// How many lines *Finished today* keeps. They are in memory only.
const FINISHED: usize = 50;

/// What a job does to its template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Task {
    /// The template's first build, or one for a new signed base.
    Prepare,
    Update,
    /// A stock template back to what SealedOff ships.
    Reset,
    /// Adds or removes apps, by app id. An app that is added is turned on in the Space `enable_in`.
    Change {
        add: Vec<String>,
        remove: Vec<String>,
        enable_in: Option<String>,
    },
    /// Removes packages, after *Save these apps as a template* or for a Space made with the apps of
    /// another.
    Trim {
        packages: Vec<String>,
    },
    /// Adds a kit to a Space, with what the user chose for it: its websites, GitHub, and whether
    /// its assistant may work without asking.
    Kit {
        kit: String,
        space: String,
        sites: bool,
        github: bool,
        /// Whether npm's and pip's websites go on the Space's list. Absent in an older record.
        #[serde(default)]
        packages: bool,
        without_asking: Option<bool>,
    },
    /// Removes a kit from the template. It is turned off in `space` already.
    KitOut {
        kit: String,
        space: String,
    },
    /// Adds the translations of the language chosen for a Space.
    Language {
        space: String,
        language: String,
    },
}

impl Task {
    /// Returns the name by which the app's strings know this task (`act.do.<kind>`).
    pub fn kind(&self) -> &'static str {
        match self {
            Task::Prepare => "prepare",
            Task::Update => "update",
            Task::Reset => "reset",
            Task::Change { add, .. } if !add.is_empty() => "install",
            Task::Change { remove, .. } if !remove.is_empty() => "remove",
            Task::Change { .. } => "check",
            Task::Trim { .. } => "trim",
            Task::Kit { .. } => "kit",
            Task::KitOut { .. } => "kitOut",
            Task::Language { .. } => "language",
        }
    }

    /// Returns the app, kit or language that the task is about.
    pub fn item(&self) -> Option<&str> {
        match self {
            Task::Change { add, remove, .. } => add.first().or(remove.first()).map(String::as_str),
            Task::Kit { kit, .. } | Task::KitOut { kit, .. } => Some(kit),
            Task::Language { language, .. } => Some(language),
            _ => None,
        }
    }

    /// Returns the Space the task was asked for in, if there is one.
    pub fn space(&self) -> Option<&str> {
        match self {
            Task::Kit { space, .. } | Task::KitOut { space, .. } | Task::Language { space, .. } => {
                Some(space)
            }
            Task::Change { enable_in, .. } => enable_in.as_deref(),
            _ => None,
        }
    }

    /// Returns whether `o` asks for the same thing. A kit for the same Space counts as the same,
    /// whatever was chosen with it.
    fn same(&self, o: &Task) -> bool {
        match (self, o) {
            (
                Task::Kit {
                    kit: a, space: s, ..
                },
                Task::Kit {
                    kit: b, space: r, ..
                },
            ) => a == b && s == r,
            _ => self == o,
        }
    }
}

/// How far a job in the line has come.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Waiting,
    Working,
    /// It is the job's turn, but there is no internet. It goes on by itself when there is.
    Offline,
    /// It is the job's turn, but the disk has too little room. It goes on by itself when there is
    /// enough.
    Disk,
}

/// What the screen needs to name a job in words the user knows. It is worked out when the job is
/// asked for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Called {
    /// Whether the job gets a Space ready for the first time.
    pub first: bool,
    /// The app's name, from the catalog.
    pub app: Option<String>,
}

/// One job in the line.
#[derive(Clone)]
pub struct Job {
    pub id: u64,
    pub template: String,
    pub task: Task,
    /// Whether the user asked for it. It then goes before jobs that nobody waits for, and the user
    /// is told how it ended.
    pub asked: bool,
    /// The Spaces the job is for.
    pub spaces: Vec<String>,
    pub called: Called,
    pub state: State,
    /// Whether it had to start again.
    pub again: bool,
    /// The steps of the present attempt and how far they are, while the job runs.
    pub steps: Option<Arc<Steps>>,
    /// The hosts its builder may reach. Empty if it needs no internet.
    pub hosts: Vec<String>,
    /// Cancels the job, and watches whether it moves on.
    pub control: Arc<Control>,
}

/// How a job ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum End {
    Ready,
    Cancelled,
    Failed,
    /// There was nothing to do, or what the job was for is gone. The screen does not mention it.
    Dropped,
}

/// One line of *Finished today*.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    pub id: u64,
    pub template: String,
    pub task: Task,
    pub asked: bool,
    pub spaces: Vec<String>,
    pub called: Called,
    pub how: End,
    pub at: u64,
}

/// A job that could not finish. It stays listed until the user tries it again or puts it away, or
/// until the same thing is asked for again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed {
    pub id: u64,
    pub template: String,
    pub task: Task,
    pub spaces: Vec<String>,
    pub called: Called,
    /// Whether it was ended because nothing moved.
    pub stuck: bool,
    pub at: u64,
}

/// What survives a quit: the jobs the user asked for, and the templates to leave alone.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    pub jobs: Vec<KeptJob>,
    /// Templates whose job was cancelled. They are not built by themselves again until the user
    /// asks.
    #[serde(default)]
    pub left: BTreeSet<String>,
}

/// A job the user asked for, as the record keeps it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptJob {
    pub template: String,
    pub task: Task,
}

/// Why a job was not taken.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// The same thing is in the line already, as this job.
    Already(u64),
    /// The user did not ask for it, and has cancelled a job of this template before.
    Left,
}

/// The state of the line.
#[derive(Default)]
struct Line {
    /// The number of the job asked for last.
    next: u64,
    running: Option<Job>,
    waiting: Vec<Job>,
    /// Jobs that could not finish, until the user deals with them.
    failed: Vec<Failed>,
    finished: Vec<Finished>,
    /// Templates not to build until the user asks.
    left: BTreeSet<String>,
    /// Spaces to open once they are ready.
    open: BTreeSet<String>,
    /// How many updates were asked for since the line last had none.
    updates: usize,
}

impl Line {
    /// Returns the running job and then those that wait.
    fn all(&self) -> impl Iterator<Item = &Job> {
        self.running.iter().chain(&self.waiting)
    }

    /// Returns the updates in the line, the running one first.
    fn all_updates(&self) -> impl Iterator<Item = &Job> {
        self.all().filter(|j| j.task == Task::Update)
    }
}

/// How far the updates in the line are.
#[derive(Clone)]
pub struct Updating {
    /// The update that runs, or the first one that waits.
    pub job: Job,
    /// Which one that is, counted from 1, and how many there are, with those that have ended.
    pub at: usize,
    pub of: usize,
}

/// The line. Its lock is held for moments only, never while a build or the engine works.
pub struct Jobs {
    line: Mutex<Line>,
    /// Wakes the waiting jobs when the line has changed.
    moved: Condvar,
    /// Tells whether this computer has a way to the internet.
    online: fn() -> bool,
}

/// The line at one moment, as the screen draws it.
#[derive(Clone, Default)]
pub struct Snapshot {
    pub running: Option<Job>,
    pub waiting: Vec<Job>,
    pub failed: Vec<Failed>,
    pub finished: Vec<Finished>,
    pub open: BTreeSet<String>,
    /// Templates that are not built until the user asks.
    pub left: BTreeSet<String>,
}

impl Jobs {
    /// Makes an empty line. `online` tells whether there is a way to the internet, for each job's
    /// [`Control`].
    pub fn new(online: fn() -> bool) -> Arc<Jobs> {
        Arc::new(Jobs {
            line: Mutex::default(),
            moved: Condvar::new(),
            online,
        })
    }

    /// Puts a job for `template` in line and returns its number. `asked` says that the user asked
    /// for it, and `spaces` whom it is for. Fails if the line has the job already, or if the user
    /// wants the template left alone.
    pub fn ask(
        &self,
        template: &str,
        task: Task,
        asked: bool,
        spaces: Vec<String>,
    ) -> Result<u64, Refused> {
        let mut l = self.line.lock().unwrap();
        if !asked && l.left.contains(template) {
            return Err(Refused::Left);
        }
        // A job is covered by one that asks for the same. Any job of a template also brings its
        // first build with it, and an update nobody asked for.
        let covered = |j: &Job| {
            j.template == template
                && (j.task.same(&task) || task == Task::Prepare || !asked && task == Task::Update)
        };
        let on_its_way = l.all().find(|j| covered(j)).map(|j| j.id);
        if let Some(id) = on_its_way {
            if asked {
                // The user waits for that job now, so it moves up.
                if let Some(i) = l.waiting.iter().position(|j| j.id == id && !j.asked) {
                    let mut j = l.waiting.remove(i);
                    j.asked = true;
                    place(&mut l.waiting, j);
                } else if let Some(r) = l.running.as_mut().filter(|r| r.id == id) {
                    r.asked = true;
                }
            }
            return Err(Refused::Already(id));
        }
        l.failed
            .retain(|f| !(f.template == template && f.task.same(&task)));
        if asked {
            l.left.remove(template);
        }
        if task == Task::Update {
            if l.all_updates().next().is_none() {
                l.updates = 0;
            }
            l.updates += 1;
        }
        l.next += 1;
        let id = l.next;
        let job = Job {
            id,
            template: template.into(),
            task,
            asked,
            spaces,
            called: Called::default(),
            state: State::Waiting,
            again: false,
            steps: None,
            hosts: Vec::new(),
            control: Control::new(self.online),
        };
        place(&mut l.waiting, job);
        self.moved.notify_all();
        Ok(id)
    }

    /// Sets by which words the screen names job `id`.
    pub fn set_called(&self, id: u64, called: Called) {
        let mut l = self.line.lock().unwrap();
        let Line {
            running, waiting, ..
        } = &mut *l;
        if let Some(j) = running.iter_mut().chain(waiting).find(|j| j.id == id) {
            j.called = called;
        }
    }

    /// Waits until it is job `id`'s turn. Returns `false` if the job was taken out of the line
    /// meanwhile.
    pub fn wait_turn(&self, id: u64) -> bool {
        let mut l = self.line.lock().unwrap();
        loop {
            if !l.waiting.iter().any(|j| j.id == id) {
                return false;
            }
            if l.running.is_none() && l.waiting[0].id == id {
                let mut j = l.waiting.remove(0);
                j.state = State::Working;
                l.running = Some(j);
                return true;
            }
            l = self.moved.wait(l).unwrap();
        }
    }

    /// Returns job `id` as it is now, unless it has ended.
    pub fn get(&self, id: u64) -> Option<Job> {
        self.line
            .lock()
            .unwrap()
            .all()
            .find(|j| j.id == id)
            .cloned()
    }

    /// Sets the template and the Spaces of the running job `id`, once its plan says what they are.
    pub fn is_for(&self, id: u64, template: &str, spaces: Vec<String>) {
        if let Some(j) = self.running(id).as_mut().and_then(|l| l.running.as_mut()) {
            j.template = template.into();
            j.spaces = spaces;
        }
    }

    /// Begins an attempt of the running job `id`, with these steps and hosts.
    pub fn run(&self, id: u64, steps: Arc<Steps>, hosts: Vec<String>) {
        if let Some(j) = self.running(id).as_mut().and_then(|l| l.running.as_mut()) {
            j.control.reset();
            j.state = State::Working;
            j.steps = Some(steps);
            j.hosts = hosts;
        }
    }

    /// Locks the line and returns it if job `id` is the one that runs.
    fn running(&self, id: u64) -> Option<std::sync::MutexGuard<'_, Line>> {
        let l = self.line.lock().unwrap();
        l.running.as_ref().is_some_and(|j| j.id == id).then_some(l)
    }

    /// Marks that the running job `id` starts over, because the user chose *Try again* or a
    /// hindrance is gone.
    pub fn start_over(&self, id: u64) {
        if let Some(j) = self.running(id).as_mut().and_then(|l| l.running.as_mut()) {
            j.again = true;
            j.steps = None;
            j.control.reset();
        }
    }

    /// Lets the running job `id` wait because of `why`. It keeps its turn until `mended` returns
    /// true or the user chooses *Try again*. Returns `false` if it was cancelled.
    pub fn hold(&self, id: u64, why: State, mended: impl Fn() -> bool) -> bool {
        let control = {
            let mut l = self.line.lock().unwrap();
            let Some(j) = l.running.as_mut().filter(|j| j.id == id) else {
                return false;
            };
            j.state = why;
            j.steps = None;
            j.control.again.store(false, SeqCst);
            j.control.clone()
        };
        loop {
            if control.cancelled() {
                return false;
            }
            if control.again.load(SeqCst) || mended() {
                self.start_over(id);
                return true;
            }
            let l = self.line.lock().unwrap();
            drop(self.moved.wait_timeout(l, Duration::from_secs(1)).unwrap());
        }
    }

    /// Ends the running job `id`, and lets the next one begin. Returns the Spaces that the user
    /// wanted opened once they are ready.
    pub fn end(&self, id: u64, how: End, stuck: bool) -> Vec<String> {
        let mut l = self.line.lock().unwrap();
        let Some(j) = l.running.take_if(|j| j.id == id) else {
            return Vec::new();
        };
        self.moved.notify_all();
        let mut open = Vec::new();
        match how {
            End::Dropped | End::Ready => {
                l.left.remove(&j.template);
                l.failed
                    .retain(|f| f.template != j.template || !f.task.same(&j.task));
                // A Space for which another job is still in line is not opened yet.
                open = j
                    .spaces
                    .iter()
                    .filter(|s| l.open.contains(*s) && !l.all().any(|o| o.spaces.contains(s)))
                    .cloned()
                    .collect();
                l.open.retain(|s| !open.contains(s));
            }
            End::Failed if j.asked => l.failed.push(Failed {
                id: j.id,
                template: j.template.clone(),
                task: j.task.clone(),
                spaces: j.spaces.clone(),
                called: j.called.clone(),
                stuck,
                at: crate::now(),
            }),
            End::Failed => {}
            End::Cancelled => l.open.retain(|s| !j.spaces.contains(s)),
        }
        // Show the job among those that have finished.
        if how != End::Dropped {
            finish(&mut l, j, how);
        }
        open
    }

    /// Puts the waiting job `id` first in line. The running one goes on. Returns `false` if `id` is
    /// not waiting.
    pub fn do_next(&self, id: u64) -> bool {
        let mut l = self.line.lock().unwrap();
        let Some(i) = l.waiting.iter().position(|j| j.id == id) else {
            return false;
        };
        let mut j = l.waiting.remove(i);
        j.asked = true;
        l.waiting.insert(0, j);
        self.moved.notify_all();
        true
    }

    /// Cancels job `id`, waiting or running. With `leave`, its template is not built by itself
    /// again until the user asks. Returns `false` if there is no such job.
    pub fn cancel(&self, id: u64, leave: bool) -> bool {
        let mut l = self.line.lock().unwrap();
        let Some(j) = l.all().find(|j| j.id == id).cloned() else {
            return false;
        };
        if leave || j.task == Task::Prepare {
            l.left.insert(j.template.clone());
        }
        j.control.cancel.store(true, SeqCst);
        if let Some(i) = l.waiting.iter().position(|j| j.id == id) {
            let j = l.waiting.remove(i);
            l.open.retain(|s| !j.spaces.contains(s));
            finish(&mut l, j, End::Cancelled);
        }
        self.moved.notify_all();
        true
    }

    /// Tries job `id` again. The running job starts over. A failed one is removed from the list and
    /// returned, so that the caller can ask for it again.
    pub fn again(&self, id: u64) -> Option<Failed> {
        let mut l = self.line.lock().unwrap();
        if let Some(j) = l.running.as_ref().filter(|j| j.id == id) {
            j.control.again.store(true, SeqCst);
            self.moved.notify_all();
            return None;
        }
        let i = l.failed.iter().position(|f| f.id == id)?;
        Some(l.failed.remove(i))
    }

    /// Removes a failed job from the list. Its template is not built until the user asks.
    pub fn put_away(&self, id: u64) {
        let mut l = self.line.lock().unwrap();
        if let Some(i) = l.failed.iter().position(|f| f.id == id) {
            let f = l.failed.remove(i);
            l.left.insert(f.template);
        }
    }

    /// Sets whether Space `space` is opened once it is ready.
    pub fn open_when_ready(&self, space: &str, on: bool) {
        let mut l = self.line.lock().unwrap();
        if on {
            l.open.insert(space.into());
        } else {
            l.open.remove(space);
        }
    }

    /// Ends the jobs of a deleted Space, and removes it from every line.
    pub fn forget_space(&self, space: &str) {
        let mine: Vec<u64> = {
            let l = self.line.lock().unwrap();
            l.all()
                .filter(|j| j.task.space() == Some(space))
                .map(|j| j.id)
                .collect()
        };
        for id in mine {
            self.cancel(id, true);
        }
        let mut l = self.line.lock().unwrap();
        l.open.remove(space);
        if let Some(r) = l.running.as_mut() {
            r.spaces.retain(|s| s != space);
        }
        for j in l.waiting.iter_mut() {
            j.spaces.retain(|s| s != space);
        }
        let gone = |spaces: &mut Vec<String>, task: &Task| {
            let had = !spaces.is_empty();
            spaces.retain(|s| s != space);
            task.space() == Some(space) || had && spaces.is_empty()
        };
        l.failed.retain_mut(|f| !gone(&mut f.spaces, &f.task));
        l.finished.retain_mut(|f| !gone(&mut f.spaces, &f.task));
    }

    /// Returns how far the updates in the line are, or `None` if it has none.
    pub fn updating(&self) -> Option<Updating> {
        let l = self.line.lock().unwrap();
        let job = l.all_updates().next()?.clone();
        Some(Updating {
            job,
            at: l.updates + 1 - l.all_updates().count(),
            of: l.updates,
        })
    }

    /// Returns whether any job is about `template`.
    pub fn has_job_for(&self, template: &str) -> bool {
        self.line
            .lock()
            .unwrap()
            .all()
            .any(|j| j.template == template)
    }

    /// Returns whether a job for `template` failed less than `within` seconds ago.
    pub fn failed_lately(&self, template: &str, within: u64) -> bool {
        let now = crate::now();
        self.line
            .lock()
            .unwrap()
            .failed
            .iter()
            .any(|f| f.template == template && now.saturating_sub(f.at) < within)
    }

    /// Returns whether the user asked for any job in the line.
    pub fn wanted(&self) -> bool {
        self.line.lock().unwrap().all().any(|j| j.asked)
    }

    /// Returns the whole line as it is now.
    pub fn snapshot(&self) -> Snapshot {
        let l = self.line.lock().unwrap();
        Snapshot {
            running: l.running.clone(),
            waiting: l.waiting.clone(),
            failed: l.failed.clone(),
            finished: l.finished.clone(),
            open: l.open.clone(),
            left: l.left.clone(),
        }
    }

    /// Returns what must survive a quit: the jobs the user asked for, in order. A Space's first
    /// build is left out, because it is asked for again by itself when the Space needs it.
    pub fn kept(&self) -> Kept {
        let l = self.line.lock().unwrap();
        Kept {
            jobs: l
                .all()
                .filter(|j| j.asked && j.task != Task::Prepare && !j.control.cancelled())
                .map(|j| KeptJob {
                    template: j.template.clone(),
                    task: j.task.clone(),
                })
                .collect(),
            left: l.left.clone(),
        }
    }

    /// Adds templates that are not to be built until the user asks, as an earlier run kept them.
    pub fn leave_alone(&self, left: BTreeSet<String>) {
        self.line.lock().unwrap().left.extend(left);
    }
}

/// Puts `job` in the waiting line: after the last job the user asked for if the user asked for this
/// one too, and at the end otherwise.
fn place(waiting: &mut Vec<Job>, job: Job) {
    let at = if job.asked {
        waiting.iter().rposition(|j| j.asked).map_or(0, |i| i + 1)
    } else {
        waiting.len()
    };
    waiting.insert(at, job);
}

/// Adds a line to *Finished today*, and drops the oldest one when there are too many.
fn finish(l: &mut Line, j: Job, how: End) {
    l.finished.push(Finished {
        id: j.id,
        template: j.template,
        task: j.task,
        asked: j.asked,
        spaces: j.spaces,
        called: j.called,
        how,
        at: crate::now(),
    });
    if l.finished.len() > FINISHED {
        l.finished.remove(0);
    }
}

#[cfg(test)]
mod tests {
    //! A name in backquotes above a test is the journey in the Mac app's journeys that tests the same rule
    //! on real VMs.
    use super::*;
    use crate::kinds::Kind;
    use crate::terms::{Shown, Terms};
    use crate::testkit::manager;

    fn yes() -> bool {
        true
    }
    fn no() -> bool {
        false
    }

    fn put_in(app: &str) -> Task {
        Task::Change {
            add: vec![app.into()],
            remove: vec![],
            enable_in: None,
        }
    }
    fn kit(kit: &str, space: &str) -> Task {
        Task::Kit {
            kit: kit.into(),
            space: space.into(),
            sites: true,
            github: false,
            packages: false,
            without_asking: None,
        }
    }
    fn line(j: &Jobs) -> Vec<u64> {
        j.snapshot().waiting.iter().map(|x| x.id).collect()
    }

    /// `builds-take-turns-in-order`.
    #[test]
    fn jobs_take_turns_and_what_was_asked_for_goes_first() {
        let j = Jobs::new(yes);
        let first = j.ask("a", Task::Update, false, vec![]).unwrap();
        assert!(j.wait_turn(first));
        let daily = j.ask("b", Task::Update, false, vec![]).unwrap();
        let one = j.ask("c", put_in("gimp"), true, vec![]).unwrap();
        let two = j.ask("c", put_in("vim"), true, vec![]).unwrap();
        assert_eq!(line(&j), [one, two, daily]);
        assert_eq!(
            j.snapshot().running.unwrap().id,
            first,
            "the running one goes on"
        );
        // All of them run, in the order shown and one at a time.
        let ran = Arc::new(Mutex::new(Vec::new()));
        let busy = Arc::new(AtomicBool::new(false));
        let threads: Vec<_> = [daily, two, one]
            .into_iter()
            .map(|id| {
                let (j, ran, busy) = (j.clone(), ran.clone(), busy.clone());
                std::thread::spawn(move || {
                    assert!(j.wait_turn(id));
                    assert!(!busy.swap(true, SeqCst), "two at once");
                    ran.lock().unwrap().push(id);
                    busy.store(false, SeqCst);
                    j.end(id, End::Ready, false);
                })
            })
            .collect();
        // None has run yet, whether or not its thread waits already, because the first job still
        // has its turn.
        assert!(ran.lock().unwrap().is_empty(), "none before its turn");
        j.end(first, End::Ready, false);
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(*ran.lock().unwrap(), [one, two, daily]);
        assert_eq!(j.snapshot().finished.len(), 4);
    }

    /// The page says which update runs and how many there are, also when one is cancelled.
    #[test]
    fn updates_are_counted_from_the_first_to_the_last() {
        let j = Jobs::new(yes);
        let far = || j.updating().map(|u| (u.job.template, u.at, u.of));
        assert_eq!(far(), None);
        let other = j.ask("x", put_in("gimp"), true, vec![]).unwrap();
        assert!(j.wait_turn(other));
        assert_eq!(far(), None, "only updates count");
        let ids: Vec<u64> = ["a", "b", "c"]
            .iter()
            .map(|t| j.ask(t, Task::Update, true, vec![]).unwrap())
            .collect();
        assert!(j.ask("a", Task::Update, true, vec![]).is_err());
        assert_eq!(far(), Some(("a".into(), 1, 3)), "the first one waits");
        j.end(other, End::Ready, false);
        assert!(j.wait_turn(ids[0]));
        assert_eq!(far(), Some(("a".into(), 1, 3)));
        j.end(ids[0], End::Ready, false);
        assert!(j.wait_turn(ids[1]));
        assert_eq!(far(), Some(("b".into(), 2, 3)));
        j.cancel(ids[2], false);
        j.end(ids[1], End::Failed, false);
        assert_eq!(far(), None);
        // The next ones are counted anew.
        j.ask("a", Task::Update, false, vec![]).unwrap();
        assert_eq!(far(), Some(("a".into(), 1, 1)));
    }

    /// `do-next-never-interrupts`.
    #[test]
    fn do_next_moves_one_to_the_front_and_leaves_the_running_one() {
        let j = Jobs::new(yes);
        let ids: Vec<u64> = ["a", "b", "c", "d"]
            .iter()
            .map(|t| j.ask(t, Task::Prepare, true, vec![]).unwrap())
            .collect();
        assert!(j.wait_turn(ids[0]));
        assert!(j.do_next(ids[3]));
        assert_eq!(line(&j), [ids[3], ids[1], ids[2]]);
        assert_eq!(j.snapshot().running.unwrap().id, ids[0]);
        assert!(!j.snapshot().running.unwrap().control.cancelled());
        assert!(!j.do_next(ids[0]), "the running one is not in line");
    }

    #[test]
    fn the_same_thing_is_not_asked_twice() {
        let j = Jobs::new(yes);
        let a = j.ask("t", Task::Update, false, vec![]).unwrap();
        let k = j.ask("t", kit("dev", "work"), true, vec![]).unwrap();
        assert_eq!(
            j.ask("t", kit("dev", "work"), true, vec![]),
            Err(Refused::Already(k))
        );
        assert!(j.ask("u", kit("dev", "home"), true, vec![]).is_ok());
        // Any job of a template brings its first build with it.
        assert!(matches!(
            j.ask("t", Task::Prepare, false, vec![]),
            Err(Refused::Already(_))
        ));
        // When the user asks for a job that was in line already, it moves up to the others the user
        // asked for.
        assert_eq!(
            j.ask("t", Task::Update, true, vec![]),
            Err(Refused::Already(a))
        );
        assert!(j.snapshot().waiting.iter().all(|x| x.asked));
        assert_eq!(line(&j)[2], a);
    }

    #[test]
    fn cancelling_takes_one_out_and_lets_the_next_start() {
        let j = Jobs::new(yes);
        let a = j.ask("a", Task::Prepare, true, vec!["s".into()]).unwrap();
        let b = j.ask("b", put_in("vim"), true, vec![]).unwrap();
        let c = j.ask("c", put_in("vim"), true, vec![]).unwrap();
        assert!(j.wait_turn(a));
        assert!(j.cancel(b, false));
        assert!(!j.wait_turn(b), "its turn never comes");
        assert!(j.cancel(a, false));
        let control = j.snapshot().running.unwrap().control;
        assert_eq!(
            control.look(&Steps::new(&["start"]), 0, false),
            Some(Stop::Cancelled)
        );
        j.end(a, End::Cancelled, false);
        assert!(j.wait_turn(c));
        // A first build that was cancelled is not started again by itself until the user asks.
        assert_eq!(j.ask("a", Task::Prepare, false, vec![]), Err(Refused::Left));
        assert!(j.ask("a", Task::Prepare, true, vec![]).is_ok());
        let how: Vec<End> = j.snapshot().finished.iter().map(|f| f.how).collect();
        assert_eq!(how, [End::Cancelled, End::Cancelled]);
    }

    /// `mends-itself`, and what the user can do meanwhile.
    #[test]
    fn a_held_job_goes_on_by_itself_or_when_told_and_can_be_cancelled() {
        let j = Jobs::new(no);
        let a = j.ask("a", Task::Prepare, true, vec![]).unwrap();
        assert!(j.wait_turn(a));
        let looks = std::sync::atomic::AtomicU32::new(0);
        assert!(j.hold(a, State::Offline, || {
            assert_eq!(j.snapshot().running.unwrap().state, State::Offline);
            looks.fetch_add(1, SeqCst) == 1
        }));
        assert!(
            j.snapshot().running.unwrap().again,
            "it says it started again"
        );
        let told = |f: fn(&Jobs, u64)| {
            let (k, h) = (j.clone(), j.clone());
            let t = std::thread::spawn(move || k.hold(a, State::Disk, || false));
            while h.snapshot().running.unwrap().state != State::Disk {
                std::thread::sleep(Duration::from_millis(2));
            }
            f(&h, a);
            let out = t.join().unwrap();
            h.run(a, Steps::new(&["start"]), vec![]);
            out
        };
        assert!(told(|j, id| assert!(j.again(id).is_none())));
        assert!(!told(|j, id| assert!(j.cancel(id, false))));
    }

    #[test]
    fn a_failed_job_can_be_tried_again_or_put_away() {
        let j = Jobs::new(yes);
        let a = j.ask("a", put_in("vim"), true, vec![]).unwrap();
        j.wait_turn(a);
        j.end(a, End::Failed, true);
        assert!(j.snapshot().failed[0].stuck && j.failed_lately("a", 60));
        let f = j.again(a).unwrap();
        assert_eq!(f.task, put_in("vim"));
        let b = j.ask(&f.template, f.task, true, f.spaces).unwrap();
        j.wait_turn(b);
        j.end(b, End::Failed, false);
        j.put_away(b);
        assert!(j.snapshot().failed.is_empty());
        assert_eq!(j.ask("a", Task::Prepare, false, vec![]), Err(Refused::Left));
        // A job nobody asked for fails without a word to the user.
        let c = j.ask("c", Task::Update, false, vec![]).unwrap();
        j.wait_turn(c);
        j.end(c, End::Failed, false);
        assert!(j.snapshot().failed.is_empty());
    }

    /// A failed job stays listed even if another job on the same template goes well.
    #[test]
    fn a_failure_stays_until_the_same_is_done() {
        let j = Jobs::new(yes);
        let run = |task: Task, how| {
            let id = j.ask("a", task, true, vec![]).unwrap();
            j.wait_turn(id);
            j.end(id, how, false);
        };
        run(put_in("vim"), End::Failed);
        run(Task::Update, End::Ready);
        run(put_in("gimp"), End::Ready);
        assert_eq!(j.snapshot().failed.len(), 1);
        run(put_in("vim"), End::Ready);
        assert!(j.snapshot().failed.is_empty());
    }

    /// A language is fetched once, and only while its Space still wants it.
    #[test]
    fn a_language_is_a_job_until_another_is_chosen() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let id = m.create_on(Kind::Work, None, "browser").unwrap().id;
        let task = |l: &str| Task::Language {
            space: id.clone(),
            language: l.into(),
        };
        m.set_language(&id, Some("ja")).unwrap();
        let plan = m.plan_job("browser", &task("ja")).unwrap();
        assert!(matches!(plan, Plan::Build(_, r) if r.languages));
        assert_eq!(
            (task("ja").kind(), task("ja").item()),
            ("language", Some("ja"))
        );
        assert_eq!(
            m.job_spaces("browser", &task("ja")),
            std::slice::from_ref(&id)
        );
        m.set_language(&id, Some("de")).unwrap();
        assert!(matches!(m.plan_job("browser", &task("ja")), Ok(Plan::Gone)));
        assert!(matches!(
            m.plan_job("everyday", &task("de")),
            Ok(Plan::Gone)
        ));
        // English is always installed.
        m.set_language(&id, Some("en-US")).unwrap();
        assert!(matches!(
            m.plan_job("browser", &task("en-US")),
            Ok(Plan::Done(_))
        ));
        let kept = Kept {
            jobs: vec![KeptJob {
                template: "browser".into(),
                task: task("en-US"),
            }],
            left: Default::default(),
        };
        m.keep_jobs(&kept).unwrap();
        assert_eq!(m.kept_jobs(), kept);
    }

    /// `early-open-is-answered`: the Space opens once, and only when no further job for it is in
    /// line.
    #[test]
    fn a_space_opens_once_when_its_last_job_is_done() {
        let j = Jobs::new(yes);
        let s = || vec!["work".to_string()];
        let a = j.ask("a", Task::Update, true, s()).unwrap();
        let b = j.ask("a", kit("dev", "work"), true, s()).unwrap();
        j.open_when_ready("work", true);
        j.wait_turn(a);
        assert!(j.end(a, End::Ready, false).is_empty());
        j.wait_turn(b);
        assert_eq!(j.end(b, End::Ready, false), ["work"]);
        assert!(j.snapshot().open.is_empty());
    }

    #[test]
    fn a_deleted_space_takes_its_jobs_and_lines_with_it() {
        let j = Jobs::new(yes);
        let a = j
            .ask("a", kit("dev", "work"), true, vec!["work".into()])
            .unwrap();
        j.wait_turn(a);
        j.end(a, End::Ready, false);
        let b = j
            .ask("a", Task::Update, true, vec!["work".into(), "home".into()])
            .unwrap();
        j.wait_turn(b);
        j.end(b, End::Ready, false);
        j.ask("a", kit("web", "work"), true, vec!["work".into()])
            .unwrap();
        j.forget_space("work");
        let n = j.snapshot();
        assert!(n.waiting.is_empty());
        assert_eq!(n.finished.len(), 1);
        assert_eq!(n.finished[0].spaces, ["home"]);
    }

    /// *Restart to update* does not ask about updates of Spaces, because they start again: the one
    /// that ran and those that waited.
    #[test]
    fn updates_cut_off_by_a_restart_start_again() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let j = Jobs::new(yes);
        let runs = j.ask("everyday", Task::Update, true, vec![]).unwrap();
        assert!(j.wait_turn(runs));
        j.ask("browser", Task::Update, true, vec![]).unwrap();
        m.keep_jobs(&j.kept()).unwrap();
        drop(m);
        let kept = manager(dir.path()).kept_jobs().jobs;
        let of = |t: &str| KeptJob {
            template: t.into(),
            task: Task::Update,
        };
        assert_eq!(kept, [of("everyday"), of("browser")]);
    }

    /// `quit-keeps-what-was-asked`.
    #[test]
    fn what_was_asked_for_is_kept_sealed_and_checked() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let work = m.create(Kind::Work, None).unwrap().id;
        let j = Jobs::new(yes);
        let running = j
            .ask("everyday", kit("python", &work), true, vec![work.clone()])
            .unwrap();
        j.wait_turn(running);
        j.ask("everyday", kit("web", "no-such-space"), true, vec![])
            .unwrap();
        j.ask("nowhere", Task::Update, true, vec![]).unwrap();
        j.ask("browser", Task::Prepare, true, vec![]).unwrap();
        j.ask("developer", Task::Update, false, vec![]).unwrap();
        let x = j.ask("empty", Task::Prepare, false, vec![]).unwrap();
        j.cancel(x, false);
        m.keep_jobs(&j.kept()).unwrap();
        drop(m);
        // At the next start, only jobs that the user asked for and that still make sense come back.
        let mut m = manager(dir.path());
        let kept = m.kept_jobs();
        assert_eq!(
            kept.jobs,
            [KeptJob {
                template: "everyday".into(),
                task: kit("python", &work)
            }]
        );
        assert!(kept.left.contains("empty"));
        // Nothing comes back before the user has agreed to the terms.
        let terms = Terms::new("2026-01-01", "2026-01-01", "t", "p").unwrap();
        m.set_terms(terms.clone());
        assert_eq!(m.kept_jobs(), Kept::default());
        m.agree_to_terms(
            &Shown {
                version: terms.version.clone(),
                terms_sha256: terms.terms_sha256.clone(),
                privacy_sha256: terms.privacy_sha256.clone(),
            },
            "test",
            "en",
        )
        .unwrap();
        assert_eq!(m.kept_jobs().jobs.len(), 1);
        // A record that was changed outside SealedOff starts nothing.
        let path = dir.path().join(RECORD);
        let text = crate::testkit::text_of(dir.path(), RECORD).replace("python", "claude");
        std::fs::write(&path, text).unwrap();
        assert_eq!(m.kept_jobs(), Kept::default());
        // When there is nothing left to keep, the record is deleted.
        m.keep_jobs(&Kept::default()).unwrap();
        assert!(!path.exists());
        assert_eq!(m.kept_jobs(), Kept::default());
    }

    #[test]
    fn a_job_is_worked_out_when_its_turn_comes() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let work = m.create(Kind::Work, None).unwrap().id;
        assert!(m.never_built("everyday"));
        assert_eq!(
            m.job_spaces("everyday", &Task::Prepare),
            std::slice::from_ref(&work)
        );
        assert!(matches!(
            m.plan_job("everyday", &Task::Prepare).unwrap(),
            Plan::Build(t, _) if t == "everyday"
        ));
        let k = kit("python", &work);
        let Plan::Build(_, req) = m.plan_job("everyday", &k).unwrap() else {
            panic!("nothing to build")
        };
        assert_eq!(req.add_kits, ["python"]);
        m.delete(&work).unwrap();
        assert!(matches!(m.plan_job("everyday", &k).unwrap(), Plan::Gone));
        assert!(matches!(
            m.plan_job("nowhere", &Task::Update).unwrap(),
            Plan::Gone
        ));
    }
}
