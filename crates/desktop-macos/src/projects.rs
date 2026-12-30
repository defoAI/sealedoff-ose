// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Copies a project from the Mac into a Space.
//!
//! The engine reads the folder that the user chose, the user is asked with what was counted, and only
//! then is a file read. The Space's agent writes it to a hidden folder, which gets its name when all of
//! it is there.
//!
//! How it works:
//! 1. [`Desktop::project_look`] counts what is in the folder. The page shows it as a [`View`].
//! 2. [`Desktop::project_go`] opens the Space, and [`Project::copy_into`] sends the project there.
//! 3. If the user stops it, or anything fails, the connection ends, and the agent deletes what came.
//!
//! Where it fits:
//! - The commands and the question are in `crates/host/src/engine/projects.rs`.
//! - The folder is read and sent by `crates/engine/src/project/mod.rs`, and written by the agent's
//!   `project.rs`.

use crate::answers::{port, session};
use crate::{Desktop, Error};
use sealedoff_engine::project::{Landed, Project, Refused};
use sealedoff_engine::session::Session;
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a project that has ended is kept, so that the page can still show it.
const FORGET_AFTER: Duration = Duration::from_secs(600);
/// How long the Space may take for one read or write.
const SPACE_WAIT: Duration = Duration::from_secs(300);
/// The most names in each list of a [`View`].
const NAMES: usize = 20;

/// How far a project has got.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum State {
    Counting,
    /// It was counted, and waits for the user.
    Asking,
    Copying {
        done: u64,
    },
    /// It is in the Space's `projects` folder under this name.
    /// `late` is what was gone or could not be read when its turn came.
    Done {
        landed: String,
        late: Names,
    },
    /// `key` is the reason, as a key in words/en.js. `need` is a number of bytes and `file` a path in
    /// the project that go with it.
    Failed {
        key: &'static str,
        need: u64,
        file: String,
    },
    Stopped,
}

/// Some names, and how many there are in truth: a project can have thousands.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Names {
    /// The first [`NAMES`] of them.
    pub first: Vec<String>,
    pub count: u64,
}

impl Names {
    fn of(all: &[String]) -> Self {
        Names {
            first: all.iter().take(NAMES).cloned().collect(),
            count: all.len() as u64,
        }
    }
}

/// A folder that can be made again. It is left out unless the user wants all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgainView {
    pub path: String,
    pub files: u64,
    /// Whether it is of use in a Space, so that the page can offer to copy it too.
    pub useful: bool,
}

/// A project as the page and the question show it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct View {
    pub id: u64,
    pub space: String,
    pub name: String,
    pub files: u64,
    /// Files, folders and links together.
    pub entries: u64,
    pub bytes: u64,
    /// The hidden files and folders at its top.
    pub hidden: Names,
    /// The files whose names say that they hold a password or a key, wherever they are.
    pub secrets: Names,
    /// Whether an address in its Git settings has a password in it.
    pub address: bool,
    /// The folders that can be made again: the first [`NAMES`], and how many there are.
    pub again: Vec<AgainView>,
    pub again_count: u64,
    /// What can't be carried.
    pub left_out: Names,
    /// Whether the user wants those of them too that are of use in a Space.
    pub all: bool,
    #[serde(flatten)]
    pub state: State,
}

/// One project on its way.
struct Job {
    id: u64,
    space: String,
    /// The folder on the Mac. It is never told to the app.
    at: PathBuf,
    /// What was counted. `None` until then, and again once it is copied.
    project: Mutex<Option<Project>>,
    view: Mutex<View>,
    stop: AtomicBool,
    ended: Mutex<Option<Instant>>,
}

/// A project that the user said yes to, taken out of its job, so that nothing can change it any more.
pub struct Taken {
    job: Arc<Job>,
    project: Project,
}

impl Job {
    /// Takes the project out, if it waits for the user and `agreed` says that their yes was for just
    /// what the view holds. All of it is one step under the view's lock: the app may ask for the folder
    /// to be counted again at any moment, and must not get another project copied than the one that was
    /// agreed to.
    fn take(self: &Arc<Self>, agreed: impl FnOnce(&View) -> bool) -> Option<Taken> {
        let mut v = self.view.lock().unwrap();
        if v.state != State::Asking || !agreed(&v) {
            return None;
        }
        let project = self.project.lock().unwrap().take()?;
        v.state = State::Copying { done: 0 };
        Some(Taken {
            job: self.clone(),
            project,
        })
    }

    /// Counts again, with the folders that can be made again (`all`) or without them. Fails if the
    /// project does not wait for the user.
    fn again(&self, home: &Path, own: &Path, all: bool) -> Result<(), Error> {
        {
            let mut v = self.view.lock().unwrap();
            if v.state != State::Asking {
                return Err("not waiting".into());
            }
            v.state = State::Counting;
        }
        count(self, home, own, all);
        Ok(())
    }

    fn set(&self, state: State) {
        let over = matches!(
            state,
            State::Done { .. } | State::Failed { .. } | State::Stopped
        );
        self.view.lock().unwrap().state = state;
        if over {
            *self.ended.lock().unwrap() = Some(Instant::now());
            *self.project.lock().unwrap() = None;
        }
    }

    fn fail(&self, why: Failure) {
        let (key, need, file) = match why {
            Failure::Stopped => return self.set(State::Stopped),
            Failure::Key(key) => (key, 0, String::new()),
            Failure::Need(key, need) => (key, need, String::new()),
            Failure::File(key, file) => (key, 0, file),
        };
        self.set(State::Failed { key, need, file });
    }
}

/// The projects on their way, by their numbers.
#[derive(Default)]
pub(crate) struct Projects {
    all: Mutex<BTreeMap<u64, Arc<Job>>>,
    last: AtomicU64,
}

impl Projects {
    fn get(&self, id: u64) -> Result<Arc<Job>, Error> {
        let all = self.all.lock().unwrap();
        Ok(all.get(&id).ok_or("no such project")?.clone())
    }

    /// Adds a project for `space`. It takes the place of one that waits or has ended there. Fails if
    /// one is being counted or copied into that Space.
    fn add(&self, space: &str, at: PathBuf) -> Result<Arc<Job>, Error> {
        let mut all = self.all.lock().unwrap();
        let works = |j: &Job| {
            let state = &j.view.lock().unwrap().state;
            matches!(state, State::Counting | State::Copying { .. })
        };
        if all.values().any(|j| j.space == space && works(j)) {
            return Err("a project is on its way into this Space".into());
        }
        all.retain(|_, j| j.space != space);
        let id = self.last.fetch_add(1, Ordering::SeqCst) + 1;
        let job = Arc::new(Job {
            id,
            space: space.into(),
            at,
            project: Mutex::new(None),
            view: Mutex::new(View {
                id,
                space: space.into(),
                name: String::new(),
                files: 0,
                entries: 0,
                bytes: 0,
                hidden: Names::default(),
                secrets: Names::default(),
                address: false,
                again: Vec::new(),
                again_count: 0,
                left_out: Names::default(),
                all: false,
                state: State::Counting,
            }),
            stop: AtomicBool::new(false),
            ended: Mutex::new(None),
        });
        all.insert(id, job.clone());
        Ok(job)
    }
}

/// Why a project did not arrive.
#[derive(Debug)]
enum Failure {
    Stopped,
    /// A key in words/en.js.
    Key(&'static str),
    /// The same with a number of bytes, or with a path in the project.
    Need(&'static str, u64),
    File(&'static str, String),
}

impl From<Refused> for Failure {
    fn from(why: Refused) -> Self {
        Failure::Key(match why {
            Refused::Stopped => return Failure::Stopped,
            Refused::NoRoom(need) => return Failure::Need("send.noRoom", need),
            Refused::NoRoomMac(need) => return Failure::Need("send.noRoomMac", need),
            Refused::GitUnreadable(f) => return Failure::File("project.gitUnreadable", f),
            Refused::NotThere(e) => return lost(e),
            Refused::Full => "project.full",
            Refused::Old => "project.old",
            Refused::Unknown => "project.unknown",
            Refused::Place => "project.place",
            Refused::Worktree => "project.worktree",
            Refused::Borrows => "project.borrows",
            Refused::GitBusy => "project.gitBusy",
            Refused::TooMany => "project.tooMany",
            Refused::TooLarge => "project.tooLarge",
            Refused::Changed => "project.changed",
            Refused::Unreadable => "project.unreadable",
        })
    }
}

/// Makes the failure of a Space that ended, or did not answer.
fn lost(e: impl std::fmt::Display) -> Failure {
    sealedoff_devlog::event!(Error, "project", "-", "failed: {e}");
    let _ = &e;
    Failure::Key("project.failed")
}

impl Desktop {
    /// Returns the projects for the page, the oldest first.
    pub fn projects(&self) -> Vec<View> {
        let mut all = self.projects.all.lock().unwrap();
        all.retain(|_, j| {
            let ended = j.ended.lock().unwrap();
            !ended.is_some_and(|t| t.elapsed() > FORGET_AFTER)
        });
        all.values()
            .map(|j| j.view.lock().unwrap().clone())
            .collect()
    }

    /// Returns project `id` as it was counted, for the question. `None` if it does not wait for one.
    pub fn project_asked(&self, id: u64) -> Option<View> {
        let view = self.projects.get(id).ok()?.view.lock().unwrap().clone();
        (view.state == State::Asking).then_some(view)
    }

    /// Counts what is in the folder `at`, which the user chose for Space `space`. Returns the
    /// project's number once it is counted; the page shows what came of it. `home` is the user's home
    /// folder and `own` the folder of SealedOff.
    pub fn project_look(
        &self,
        space: &str,
        at: PathBuf,
        home: &Path,
        own: &Path,
    ) -> Result<u64, Error> {
        let job = self.projects.add(space, at)?;
        count(&job, home, own, false);
        Ok(job.id)
    }

    /// Counts project `id` again, with the folders that can be made again (`all`) or without them.
    pub fn project_all(&self, id: u64, home: &Path, own: &Path, all: bool) -> Result<(), Error> {
        self.projects.get(id)?.again(home, own, all)
    }

    /// Stops project `id`, or puts it away if it waits for the user. Nothing of it stays in the Space.
    pub fn project_stop(&self, id: u64) {
        let Ok(job) = self.projects.get(id) else {
            return;
        };
        job.stop.store(true, Ordering::SeqCst);
        if job.take(|_| true).is_some() {
            job.set(State::Stopped);
        }
    }

    /// Takes project `id` for [`Self::project_go`]. `agreed` says whether the user's yes was for just
    /// this. Returns `None` if it was not, or if the project does not wait for the user.
    pub fn project_take(&self, id: u64, agreed: impl FnOnce(&View) -> bool) -> Option<Taken> {
        self.projects.get(id).ok()?.take(agreed)
    }

    /// Copies a project, to which the user said yes, into its Space. Runs until it has ended, so it is
    /// not called on the main thread. The page shows how far it is and what went wrong.
    pub fn project_go(self: &Arc<Self>, taken: Taken) {
        let Taken { job, project } = taken;
        // Nothing but the numbers is logged.
        let timed = sealedoff_devlog::span("project", &job.space, || {
            format!("files={} bytes={}", project.list.files, project.list.bytes)
        });
        let done = self.copy(&job, &project);
        timed.end(
            done.as_ref()
                .err()
                .map(|e| match e {
                    Failure::Stopped => "stopped",
                    Failure::Key(key) | Failure::Need(key, _) | Failure::File(key, _) => key,
                })
                .as_ref(),
        );
        match done {
            Ok(landed) => job.set(State::Done {
                late: Names::of(&landed.left_out),
                landed: landed.name,
            }),
            Err(why) => job.fail(why),
        }
    }

    /// Does the work of [`Self::project_go`].
    fn copy(self: &Arc<Self>, job: &Job, project: &Project) -> Result<Landed, Failure> {
        let space = job.space.as_str();
        // The settings may have become stricter since the user was asked, and the disk fuller.
        {
            let m = self.engine.lock().unwrap();
            if !m.takes_project(space) {
                return Err(Failure::Key("project.notHere"));
            }
            if let Some(need) = m.mac_lacks(project.list.bytes) {
                return Err(Refused::NoRoomMac(need).into());
            }
        }
        self.open(space)
            .map_err(|_| Failure::Key("send.unlockFailed"))?;
        // It is noted before the first byte goes: from then on the Space can read what came.
        self.engine
            .lock()
            .unwrap()
            .record_project(space, project.list.files, project.list.bytes)
            .map_err(lost)?;
        let done = project.copy_into(
            &mut || self.project_session(space),
            &job.stop,
            &mut |done| job.view.lock().unwrap().state = State::Copying { done },
        );
        // Without the Space's answer nobody knows whether it is there, and nothing is claimed.
        if done.as_ref().is_err_and(|e| *e != Refused::Unknown) {
            let kept = self.engine.lock().unwrap().record_project_ended(space);
            if let Err(e) = kept {
                eprintln!("SealedOff: the end of a project is not in Activity: {e}");
            }
        }
        done.map_err(Failure::from)
    }

    /// Opens a connection of its own to the agent of Space `id`, for one try to copy a project.
    fn project_session(&self, id: &str) -> Result<Session, Refused> {
        let lost = |e: &dyn std::fmt::Display| Refused::NotThere(e.to_string());
        let channel = self.dial(id, port::AGENT).map_err(|e| lost(&e))?;
        channel
            .set_read_timeout(Some(SPACE_WAIT))
            .and_then(|()| channel.set_write_timeout(Some(SPACE_WAIT)))
            .map_err(|e| lost(&e))?;
        let wait = Some(crate::GUEST_ANSWER);
        Session::open_within(Box::new(channel), session::PROJECT, wait).map_err(|e| lost(&e))
    }
}

/// Counts the folder of `job`, and puts what was found into its view.
fn count(job: &Job, home: &Path, own: &Path, all: bool) {
    match Project::look(&job.at, home, own, all, &job.stop) {
        Ok(p) => {
            let mut v = job.view.lock().unwrap();
            // Stopped in the very moment in which the counting ended: nobody is asked any more.
            if job.stop.load(Ordering::SeqCst) {
                drop(v);
                return job.set(State::Stopped);
            }
            v.name = p.name.clone();
            v.files = p.list.files;
            v.entries = p.list.entries();
            v.bytes = p.list.bytes;
            v.all = all;
            v.hidden = Names::of(&p.list.hidden);
            v.secrets = Names::of(&p.list.secrets);
            v.address = p.address_has_a_password;
            v.left_out = Names::of(&p.list.left_out);
            v.again_count = p.list.again.len() as u64;
            v.again = p
                .list
                .again
                .iter()
                .take(NAMES)
                .map(|a| AgainView {
                    path: a.path.clone(),
                    files: a.files,
                    useful: a.useful,
                })
                .collect();
            *job.project.lock().unwrap() = Some(p);
            v.state = State::Asking;
        }
        Err(why) => job.fail(why.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(d: &Path) -> (PathBuf, PathBuf, PathBuf) {
        let d = d.canonicalize().unwrap();
        let (home, shop) = (d.join("home"), d.join("home/shop"));
        std::fs::create_dir_all(&shop).unwrap();
        std::fs::write(shop.join(".env"), "K=1").unwrap();
        (home.clone(), home.join("own"), shop)
    }

    /// A second project for a Space takes the place of one that waits, but never of one that is
    /// being copied.
    #[test]
    fn a_space_has_one_project_on_its_way() {
        let d = tempfile::tempdir().unwrap();
        let (home, own, shop) = at(d.path());
        let all = Projects::default();
        let one = all.add("work", shop.clone()).unwrap();
        assert!(
            all.add("work", shop.clone()).is_err(),
            "it is being counted"
        );
        count(&one, &home, &own, false);
        let v = one.view.lock().unwrap().clone();
        assert_eq!((v.state, v.files, v.bytes), (State::Asking, 1, 3));
        assert_eq!(
            (v.hidden.first, v.secrets.count),
            (vec![".env".to_string()], 1)
        );
        let two = all.add("work", shop.clone()).unwrap();
        assert!(all.get(one.id).is_err() && all.get(two.id).is_ok());
        two.view.lock().unwrap().state = State::Copying { done: 1 };
        assert!(all.add("work", shop.clone()).is_err());
        assert!(all.add("personal", shop).is_ok(), "another Space");
    }

    /// Between the yes and the copy the app has the folder counted again, with more in it. What is
    /// copied is what the user agreed to, or nothing.
    #[test]
    fn a_yes_is_only_for_what_was_counted() {
        let d = tempfile::tempdir().unwrap();
        let (home, own, shop) = at(d.path());
        std::fs::create_dir(shop.join("build")).unwrap();
        std::fs::write(shop.join("build/x"), "secret").unwrap();
        std::fs::write(shop.join(".gitignore"), "build\n").unwrap();
        let projects = Projects::default();
        let job = projects.add("work", shop.clone()).unwrap();
        count(&job, &home, &own, false);
        let yes = job.view.lock().unwrap().clone();
        assert_eq!((yes.files, yes.again.len()), (2, 1));
        // Counted again before the project is taken: the yes was for something else.
        job.again(&home, &own, true).unwrap();
        assert!(job.take(|v| *v == yes).is_none());
        let now = job.view.lock().unwrap().clone();
        assert_eq!((now.state.clone(), now.files), (State::Asking, 3));
        assert_eq!(
            now.again, yes.again,
            "the question can name what is included"
        );
        // Counted back, it is what was agreed to. Once it is taken, nothing changes it.
        job.again(&home, &own, false).unwrap();
        let taken = job.take(|v| *v == yes).expect("agreed");
        assert!(job.again(&home, &own, true).is_err());
        assert!(job.take(|_| true).is_none(), "a second yes finds nothing");
        assert!(
            projects.add("work", shop).is_err(),
            "nor does another folder"
        );
        assert_eq!(
            (taken.project.list.files, taken.project.list.bytes),
            (yes.files, yes.bytes)
        );
    }

    /// The numbers beside a shortened list are the true ones.
    #[test]
    fn a_long_list_keeps_its_number() {
        let d = tempfile::tempdir().unwrap();
        let (home, own, shop) = at(d.path());
        for i in 0..59 {
            std::fs::write(shop.join(format!(".h{i}")), "").unwrap();
        }
        let job = Projects::default().add("work", shop).unwrap();
        count(&job, &home, &own, false);
        let v = job.view.lock().unwrap().clone();
        assert_eq!((v.hidden.first.len(), v.hidden.count), (NAMES, 60));
    }

    /// A stop that comes as the counting ends is a stop: the user is not asked.
    #[test]
    fn a_stop_while_counting_asks_nothing() {
        let d = tempfile::tempdir().unwrap();
        let (home, own, shop) = at(d.path());
        let job = Projects::default().add("work", shop).unwrap();
        job.stop.store(true, Ordering::SeqCst);
        count(&job, &home, &own, false);
        assert_eq!(job.view.lock().unwrap().state, State::Stopped);
        assert!(job.take(|_| true).is_none());
    }

    /// What was counted is let go of when the project has ended, and a refusal has its line.
    #[test]
    fn a_folder_that_is_no_project_says_why() {
        let d = tempfile::tempdir().unwrap();
        let (home, own, _) = at(d.path());
        let job = Projects::default().add("work", home.clone()).unwrap();
        count(&job, &home, &own, false);
        assert_eq!(
            job.view.lock().unwrap().state,
            State::Failed {
                key: "project.place",
                need: 0,
                file: String::new()
            }
        );
        assert!(job.project.lock().unwrap().is_none());
    }
}
