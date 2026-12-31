// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Works out what a job has to do when its turn comes, and what follows once the template is built.
//!
//! Time passes between asking and doing: the Space may be deleted, or another job may have brought
//! the same app already. So the engine looks again at the job's turn.
//!
//! How it works:
//! 1. `plan_job` checks that the job still makes sense, and returns a [`Plan`]: build this, nothing
//!    to build, or gone.
//! 2. The caller builds the template.
//! 3. `job_built` does what the user wanted with it, such as turning on the new app in a Space.
//! 4. `keep_jobs` and `kept_jobs` write and read the sealed record of the jobs that must survive a
//!    quit.
//!
//! Where it fits:
//! - Called by `crates/host/src/jobs.rs`. The line is in `jobs.rs` beside this folder.
//! - A [`BuildRequest`] is what `templates/prepare.rs` turns into a build; kits come from
//!   `kits.rs`.

use super::*;

/// What a job has to do now that its turn has come.
#[derive(Debug)]
pub enum Plan {
    /// Build this template with this change.
    Build(String, BuildRequest),
    /// The template is already as the job wants it. Only what follows the build is left.
    Done(String),
    /// What the job was for is gone.
    Gone,
}

impl SpaceManager {
    /// Returns the Spaces that a job on `template` is for: the one it was asked for in, or else all
    /// that are built on the template. For an appliance's template these are the Spaces whose
    /// traffic goes through the appliance.
    pub fn job_spaces(&self, template: &str, task: &Task) -> Vec<String> {
        if let Some(s) = task.space() {
            return vec![s.to_string()];
        }
        self.spaces()
            .filter(|r| !r.throwaway)
            .filter(|r| {
                r.template.as_deref() == Some(template)
                    || r.internet
                        .appliances()
                        .iter()
                        .any(|k| k.template() == template)
            })
            .map(|r| r.id.clone())
            .collect()
    }

    /// Returns the words by which the screen names a job on `template`.
    pub fn job_called(&self, template: &str, task: &Task) -> Called {
        let app = match task {
            Task::Change { .. } => task.item().and_then(|id| {
                if let Some(tool) = crate::templates::tool_of(id) {
                    return Some(tool.to_string());
                }
                self.template_apps(template)
                    .into_iter()
                    .find(|a| a.id == id)
                    .map(|a| a.name)
                    .or_else(|| {
                        self.catalog()
                            .into_iter()
                            .find(|e| e.id == id)
                            .map(|e| e.name)
                    })
            }),
            _ => None,
        };
        let fresh = |s: &String| self.space(s).is_some_and(|r| r.fresh);
        Called {
            first: matches!(task, Task::Prepare | Task::Kit { .. })
                && self.job_spaces(template, task).iter().any(fresh),
            app,
        }
    }

    /// Returns whether `template` has never been built.
    pub fn never_built(&self, template: &str) -> bool {
        self.template(template)
            .is_ok_and(|t| t.current.apps.is_none())
    }

    /// Returns whether everything that `task` names still exists. This is checked when the user
    /// asks, and again at the job's turn.
    pub(super) fn job_makes_sense(&self, template: &str, task: &Task) -> bool {
        let space = |s: &str| self.space(s).is_some();
        self.template(template).is_ok()
            && match task {
                Task::Prepare | Task::Update => true,
                Task::Reset => self.reset_request(template).is_ok(),
                Task::Change {
                    add,
                    remove,
                    enable_in,
                } => {
                    // Some kits may be added only to a template that the user is setting up.
                    let kits_ok = add
                        .iter()
                        .filter_map(|a| self.package_of(template, a))
                        .filter_map(|p| crate::kits::kit_of_package(&p))
                        .all(|k| !k.own_template || self.is_draft(template));
                    kits_ok
                        && add
                            .iter()
                            .chain(remove)
                            .all(|a| self.package_of(template, a).is_some())
                        && enable_in.as_deref().is_none_or(space)
                }
                Task::Trim { packages } => {
                    let held = self.template(template).map(|t| t.recipe.clone());
                    held.is_ok_and(|h| packages.iter().all(|p| h.contains(p)))
                }
                Task::Kit { kit, space: s, .. } => {
                    space(s) && matches!(self.kit_refusal(s, kit), Ok(None))
                }
                Task::KitOut { kit, .. } => crate::kits::get(kit).is_some(),
                // If the Space has another language or template by now, nobody needs this one.
                Task::Language { space: s, language } => self.space(s).is_some_and(|r| {
                    r.template.as_deref() == Some(template) && self.speaks(r).tag == language
                }),
            }
    }

    /// Works out what `task` has to do now. Fails if the terms are not agreed to, or if the build
    /// cannot be described.
    pub fn plan_job(&mut self, template: &str, task: &Task) -> Result<Plan, EngineError> {
        self.require_terms()?;
        if !self.job_makes_sense(template, task) {
            return Ok(Plan::Gone);
        }
        // Work out the change for the kind of task, or find that there is nothing left to build.
        let built = |m: &Self, t: &str| m.template(t).map(|x| !x.needs_build_now(&m.signed()));
        let req = match task {
            Task::Prepare => {
                if built(self, template)? {
                    return Ok(Plan::Done(template.into()));
                }
                BuildRequest::default()
            }
            Task::Update => BuildRequest {
                upgrade: true,
                // The packages that the user allowed this update to remove (UP-18).
                without: self.may_go(template),
                ..Default::default()
            },
            Task::Reset => self.reset_request(template)?,
            Task::Change { add, remove, .. } => {
                let packages = |v: &[String]| -> Vec<String> {
                    v.iter()
                        .filter_map(|a| self.package_of(template, a))
                        .collect()
                };
                BuildRequest {
                    add: packages(add),
                    remove: packages(remove),
                    ..Default::default()
                }
            }
            Task::Trim { packages } => BuildRequest {
                remove: packages.clone(),
                ..Default::default()
            },
            Task::Kit { kit, space, .. } => {
                let (t, req) = self.prepare_kit(space, kit)?;
                let there = self.template(&t)?.kits.contains(kit);
                if there && built(self, &t)? {
                    return Ok(Plan::Done(t));
                }
                return Ok(Plan::Build(t, req));
            }
            Task::KitOut { kit, .. } => {
                if !self.template(template)?.kits.contains(kit) {
                    return Ok(Plan::Done(template.into()));
                }
                BuildRequest {
                    remove_kits: vec![kit.clone()],
                    ..Default::default()
                }
            }
            Task::Language { space, .. } => {
                if self.language_ready(space) {
                    return Ok(Plan::Done(template.into()));
                }
                BuildRequest {
                    languages: true,
                    ..Default::default()
                }
            }
        };
        Ok(Plan::Build(template.into(), req))
    }

    /// Does what follows once the template is as `task` wants it: turns on added apps, and finishes
    /// adding a kit.
    pub fn job_built(&mut self, template: &str, task: &Task) -> Result<(), EngineError> {
        match task {
            Task::Change {
                add,
                enable_in: Some(space),
                ..
            } => {
                for a in add {
                    if self.installed(template, a) {
                        self.set_app(space, a, true)?;
                    }
                }
                Ok(())
            }
            Task::Kit {
                kit,
                space,
                sites,
                github,
                packages,
                without_asking,
            } => {
                self.kit_added(space, kit)?;
                // A Space with a list of websites needs those of the kit on it, if the user chose
                // that.
                let locked = self
                    .space(space)
                    .is_some_and(|r| r.settings().network == sealedoff_policy::Network::Allowlist);
                if locked && *sites {
                    self.add_kit_sites(space, kit)?;
                }
                for (set, wanted) in [("github", github), ("packages", packages)] {
                    if locked && *wanted {
                        self.add_kit_sites(space, set)?;
                    }
                }
                // Whether the assistant may work without asking is a setting of the Space.
                if let Some(on) = without_asking {
                    if crate::kits::get(kit).is_some_and(|k| k.assistant) {
                        self.set_without_asking(space, *on)?;
                    }
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// Writes what must survive a quit to its sealed record. The record is deleted when there is
    /// nothing to keep, and left alone when nothing has changed.
    pub fn keep_jobs(&mut self, kept: &Kept) -> Result<(), EngineError> {
        if *kept == Kept::default() {
            if matches!(self.root.read(RECORD), Record::Missing) {
                return Ok(());
            }
            return Ok(self.root.remove(RECORD)?);
        }
        let bytes = serde_json::to_vec(kept)?;
        if matches!(self.root.read(RECORD), Record::Trusted(b) if b == bytes) {
            return Ok(());
        }
        Ok(self.root.write(RECORD, &bytes)?)
    }

    /// Reads the jobs that the user asked for before the last quit, and returns those that still
    /// make sense. A record that was changed outside SealedOff starts nothing, and nothing starts
    /// before the user has agreed to the terms.
    pub fn kept_jobs(&self) -> Kept {
        if self.terms_standing().needed() {
            return Kept::default();
        }
        let mut kept: Kept = match self.root.read(RECORD) {
            // A record that this version can't read starts nothing; the user has to ask again.
            Record::Trusted(b) => serde_json::from_slice(&b).unwrap_or_default(),
            Record::Missing => Kept::default(),
            Record::Untrusted(_) => {
                say(format_args!(
                    "{RECORD} is not trusted: nothing in it is started"
                ));
                Kept::default()
            }
        };
        kept.jobs
            .retain(|j| j.task != Task::Prepare && self.job_makes_sense(&j.template, &j.task));
        kept
    }
}
