// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Records what a finished, failed or stopped build leaves on its template and its Spaces.
//!
//! A build runs without the engine's lock, so nothing it did counts until it is recorded here. An
//! update has one more rule: it never takes away an app that is on in a Space without asking the
//! user first.
//!
//! How it works:
//! 1. If an update would take such an app away, what it built is deleted and the template waits for
//!    the user's answer.
//! 2. Otherwise the new version becomes the current one, and the version before it is kept for
//!    *Undo*.
//! 3. Each Space on the template gets the apps it waited for and loses those that are no longer
//!    installed.
//! 4. Images that no template names any more are deleted.
//!
//! Where it fits:
//! - The app calls this when a build job ends (`crates/host/src/jobs.rs`). The build itself is in
//!   `build.rs`; the user's answer to a question is in `due.rs`.

use super::{
    default_apps, is_dev_app, Asks, Built, Change, FailedCode, TemplateInfo, Version,
    MAX_APPS_SINCE, MAX_CHANGES,
};
use crate::error::said;
use crate::{fingerprint, EngineError, SpaceManager};
use sealedoff_protocol::InstalledApp;
use std::collections::BTreeSet;

/// The most characters kept of the reason for a failure, because a package manager can write a
/// great deal.
const LONGEST_FAILURE: usize = 300;

impl SpaceManager {
    /// Returns the apps that this build would take away although they are on in a Space, unless the
    /// user already said they may go.
    fn would_go(&self, built: &Built) -> Vec<InstalledApp> {
        let Ok(t) = self.template(&built.template) else {
            return Vec::new();
        };
        let had = t.current.apps.clone().unwrap_or_default();
        let on: BTreeSet<&str> = self
            .spaces
            .values()
            .filter(|r| r.template.as_deref() == Some(built.template.as_str()))
            .flat_map(|r| r.apps.iter().map(String::as_str))
            .collect();
        had.into_iter()
            .filter(|a| on.contains(a.id.as_str()) && !is_dev_app(&a.id))
            .filter(|a| !built.apps.iter().any(|b| b.id == a.id))
            .filter(|a| !built.without.contains(&a.id))
            .collect()
    }

    /// Ends a build that failed, and records the reason on the template.
    pub fn build_failed(&mut self, id: &str, why: &EngineError) {
        self.building.remove(id);
        if let Some(t) = self.templates.templates.get_mut(id) {
            let sentence = why.to_string().chars().take(LONGEST_FAILURE).collect();
            t.failed = Some((crate::now(), sentence));
            t.failed_code = FailedCode::of(why);
            said(
                format_args!("{id}: that its build failed is not kept"),
                self.save_templates(),
            );
        }
    }

    /// Ends a build that was stopped (cancelled, or to go on later). The template stays as it was,
    /// with no failure recorded.
    pub fn build_stopped(&mut self, id: &str) {
        self.building.remove(id);
    }

    /// Records a finished build, and returns the template as the screen now shows it.
    ///
    /// If the image changed, it becomes the current version and the old one is kept for *Undo*.
    /// Each Space's apps are narrowed to what is installed, and Spaces that waited for this
    /// template's first build get its apps. If an update would take away an app that is on, nothing
    /// changes and the template asks the user instead.
    pub fn commit_build(&mut self, built: Built) -> Result<TemplateInfo, EngineError> {
        self.building.remove(&built.template);
        let now = crate::now();
        // An update that would take away an app that is on in a Space changes nothing and asks
        // (UP-18). What the user asked to remove, or said may go, goes.
        if built.upgrade {
            let gone = self.would_go(&built);
            if !gone.is_empty() {
                return self.ask_first(&built.template, gone);
            }
        }
        // Record the image's chunk table, against which every later read is checked: an image
        // changed after the build fails at its first read and never boots.
        if let Some((file, sha, table)) = &built.image {
            self.save_chunks(sha, table)?;
            let mut verified = self.verified();
            let path = self.images_dir().join(file);
            if let Ok(print) = fingerprint(&path) {
                verified.record(&path, print, sha, &crate::hex(&table.digest()));
            }
            self.save_verified(&verified)?;
        }
        // The record is changed in memory first; if it can't be saved, it goes back to `state`.
        let state = self.templates.clone();
        let t = self
            .templates
            .templates
            .get_mut(&built.template)
            .ok_or_else(|| EngineError::NoSuchTemplate(built.template.clone()))?;
        let before = t.current.apps.as_ref().map(|a| default_apps(a));
        match built.image {
            Some((file, sha, _)) => {
                // Whether only apps were added or removed. Not so with a kit or with data: they
                // bring tools that are no app to a running Space, which gets them only by starting
                // again.
                let only_apps = matches!(built.change, Change::Install | Change::Remove)
                    && !built.upgrade
                    && !built.from_base
                    && t.current.apps.is_some()
                    && built.parent == t.current.parent
                    && built.kits == t.current.kits
                    && t.current.data.is_none()
                    && Self::only_apps(
                        t.current.apps.as_deref().unwrap_or_default(),
                        &built.apps,
                        &t.current.packages,
                        &built.recipe,
                    );
                let mut only_apps_since = Vec::new();
                if only_apps && t.current.sha256 != sha {
                    only_apps_since = t.current.only_apps_since.clone();
                    only_apps_since.push(t.current.sha256.clone());
                    let over = only_apps_since.len().saturating_sub(MAX_APPS_SINCE);
                    only_apps_since.drain(..over);
                }
                // The new version takes over the data, which a build never changes.
                let new = Version {
                    image: Some(file),
                    sha256: sha,
                    parent: built.parent,
                    apps: Some(built.apps.clone()),
                    packages: built.recipe.clone(),
                    kits: built.kits.clone(),
                    languages: built.languages,
                    at: now,
                    data: t.current.data.clone(),
                    changed: built.changes.iter().take(MAX_CHANGES).cloned().collect(),
                    only_apps_since,
                    ran: false,
                    kit_files: built.kit_files,
                };
                // The first build of a template replaces "nothing yet", to which there is no
                // *Undo*.
                let old = std::mem::replace(&mut t.current, new);
                if !built.for_languages {
                    // *Undo* goes back to what a Space last ran (UP-19). So if no Space ever
                    // started on the version that this update replaces, the version before that is
                    // kept.
                    let unseen = built.change == Change::Update
                        && t.change == Some(Change::Update)
                        && !old.ran
                        && t.previous.is_some();
                    if !unseen {
                        t.previous =
                            (old.apps.is_some() && old.sha256 != t.current.sha256).then_some(old);
                    }
                    t.change = Some(built.change);
                }
                t.recipe = built.recipe;
                t.kits = built.kits;
            }
            // Nothing was written. If the template is still on the version the build started from,
            // that now holds what the build found.
            None => {
                if t.current.sha256 == built.start_sha {
                    t.current.apps = Some(built.apps.clone());
                    t.current.packages = built.recipe.clone();
                    t.current.kits = built.kits.clone();
                    t.recipe = built.recipe;
                    t.kits = built.kits;
                }
            }
        }
        // Whatever the template waited for or failed at before is over.
        t.forget_failure();
        t.asks = None;
        if built.upgrade {
            t.may_go.clear();
        }
        let moved = (built.upgrade && !built.changes.is_empty()).then_some(built.changes.len());
        // A version on a new base ends what was undone or kept: apps can't stay as they are on a
        // base that is gone.
        if built.from_base {
            t.held = None;
        }
        // Note when the apps were last brought up to date.
        if built.upgrade || built.change == Change::Reset || t.updated_at.is_none() {
            t.updated_at = Some(now);
        }
        self.save_templates_or(state)?;
        // Write in the log how many packages changed, without naming a Space (UP-26).
        if let Some(n) = moved {
            let mac = || sealedoff_policy::Endpoint::Mac;
            said(
                "an update that changed something is not in the log",
                self.note("feed.update.changed", mac(), mac(), Some(n as u32), None),
            );
        }
        self.apps_follow(&built.template, &built.apps)?;
        // In a template that holds data, a tool that was added reaches its Spaces too.
        if before.is_some() && self.template(&built.template)?.current.data.is_some() {
            self.bring_tools(&built.template, before)?;
        }
        self.collect_images();
        // Spaces that waited for an appliance built just now get it.
        self.start_waiting_chains();
        self.info_of(&built.template)
    }

    /// Makes `template` ask the user whether `gone` may go with an update. Nothing of the update is
    /// used.
    fn ask_first(
        &mut self,
        template: &str,
        gone: Vec<InstalledApp>,
    ) -> Result<TemplateInfo, EngineError> {
        let now = crate::now();
        let before = self.templates.clone();
        let t = self.template_mut(template)?;
        let names = gone.iter().map(|a| a.name.clone()).collect();
        let apps = gone.into_iter().map(|a| a.id).collect();
        t.asks = Some(Asks {
            at: now,
            apps,
            names,
        });
        t.forget_failure();
        // This counts as looked at, so the next try is a day away.
        t.updated_at = Some(now);
        self.save_templates_or(before)?;
        // The image that was built is deleted, unless another template built exactly the same one.
        self.collect_images();
        self.note_update("feed.update.asks", None);
        self.info_of(template)
    }

    /// Returns template `template` as the screen shows it.
    fn info_of(&self, template: &str) -> Result<TemplateInfo, EngineError> {
        self.template_infos(true)
            .into_iter()
            .find(|i| i.id == template)
            .ok_or_else(|| EngineError::NoSuchTemplate(template.into()))
    }

    /// Brings the Spaces on `template` in line after a build that left it with `apps`. A Space made
    /// before the template was ready gets its apps now, a set-up gets every tool of its draft, and
    /// no Space keeps an app that is not installed.
    fn apps_follow(&mut self, template: &str, apps: &[InstalledApp]) -> Result<(), EngineError> {
        let installed: Vec<&str> = apps.iter().map(|a| a.id.as_str()).collect();
        // What the template holds now, and which of it a new Space would have on.
        let defaults = default_apps(apps);
        let kits = self.template(template)?.kits.clone();
        let mut changed = false;
        for r in self.spaces.values_mut() {
            if r.template.as_deref() != Some(template) {
                continue;
            }
            if r.setup {
                // A set-up has every tool of its draft.
                r.kits = kits.clone();
                changed = true;
            }
            if r.fresh || r.setup {
                // A Space made before its template was ready gets the template's apps now.
                for a in &defaults {
                    if !r.apps.contains(a) {
                        r.apps.push(a.clone());
                    }
                }
                r.fresh = false;
                changed = true;
            }
            // Turn off what is no longer installed.
            let before = r.apps.len();
            r.apps
                .retain(|a| is_dev_app(a) || installed.contains(&a.as_str()));
            changed |= r.apps.len() != before;
        }
        if changed {
            self.save()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kinds::Kind;
    use crate::templates::{BuildRequest, PASSWORDS_TEMPLATE};
    use crate::testkit::{aged, app, built, change, everyday, manager, updated, DAY};
    use std::fs;

    /// A Space made before its template was built gets the template's apps when it is built; a
    /// Space made later gets them at once (TP-1).
    #[test]
    fn spaces_get_their_template_s_apps_when_it_is_ready() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        // Every kind starts on Everyday but the Vault (Passwords) and a persona
        // (Browser only); another template is chosen when the Space is made.
        assert!(Kind::ALL.iter().all(|k| SpaceManager::default_template(*k)
            == match k {
                Kind::Vault => PASSWORDS_TEMPLATE,
                Kind::Social => crate::personas::TEMPLATE,
                _ => "everyday",
            }));
        // A Space on a template that was never built waits for the build.
        let money = m.create_on(Kind::Money, None, "browser").unwrap();
        assert_eq!(money.template.as_deref(), Some("browser"));
        assert_eq!(m.templates_to_build(), ["browser"]);
        let job = m.prepare_build("browser", BuildRequest::default()).unwrap();
        assert_eq!(
            job.add,
            ["firefox"],
            "a first build installs the recipe on the base"
        );
        assert!(
            m.prepare_build("browser", BuildRequest::default()).is_err(),
            "one build at a time"
        );
        // The build is recorded, and the waiting Space gets the app.
        let b = built(
            &m,
            "browser",
            1,
            &["firefox"],
            vec![app("firefox", "firefox")],
            Change::Build,
        );
        let info = m.commit_build(b).unwrap();
        assert!(
            !info.needs_build && !info.building && !info.can_undo,
            "nothing to undo to"
        );
        assert_eq!(m.space(&money.id).unwrap().apps, ["firefox"]);
        assert!(!m.space(&money.id).unwrap().fresh);
        assert!(m.templates_to_build().is_empty());
        // A Space made now has it from the start.
        let incognito = m.create_on(Kind::Incognito, None, "browser").unwrap();
        assert_eq!(
            (incognito.apps.clone(), incognito.fresh),
            (vec!["firefox".to_string()], false)
        );
        // The Space boots the new version.
        m.start(&money.id).unwrap();
        assert!(m.check_launch(&money.id, "firefox").is_ok());
        m.lock(&money.id).unwrap();
    }

    /// An update in which no package changed writes no version (UP-17): a running Space is not
    /// behind, there is nothing new to undo, and the template still counts as looked at.
    #[test]
    fn an_update_that_changed_nothing_writes_no_version() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let work = everyday(&mut m, &["firefox"]);
        // An update writes a version only when its builder says that something changed.
        let job = m
            .prepare_build(
                "everyday",
                BuildRequest {
                    upgrade: true,
                    ..Default::default()
                },
            )
            .unwrap();
        m.build_stopped("everyday");
        assert!(job.upgrade && !job.always_write);
        let same = job.languages_kept.clone();
        assert!(!job.writes(&[], &same), "nothing moved");
        assert!(job.writes(&[change("firefox", "1-r0", "2-r0")], &same));
        assert!(job.writes(&[], &Some(vec!["xx".into()])), "a translation");
        let steps: Vec<_> = job.steps().list().iter().map(|s| s.key).collect();
        assert!(steps.contains(&"seal"), "it may seal: {steps:?}");

        m.start(&work).unwrap();
        aged(&mut m, 2);
        let before = m.template("everyday").unwrap().clone();
        updated(&mut m, None, &["firefox"], &[]);
        let t = m.template("everyday").unwrap();
        assert_eq!(t.current.sha256, before.current.sha256);
        assert_eq!(t.current.at, before.current.at, "its apps did not change");
        assert_eq!(t.previous, before.previous);
        assert!(t.updated_at > before.updated_at, "it was looked at");
        assert!(!m.is_behind(&work));
        assert!(m.templates_due(DAY).is_empty());

        // An update that did change something lists it by name, with the old and new versions.
        let moved = [change("firefox", "146.0-r0", "146.0.1-r0")];
        updated(&mut m, Some(2), &["firefox"], &moved);
        let info = m
            .templates()
            .into_iter()
            .find(|t| t.id == "everyday")
            .unwrap();
        assert_eq!(info.updated, moved);
        assert!(info.can_undo && m.is_behind(&work));
        m.lock(&work).unwrap();
    }

    /// *Undo* goes back to the version a Space last ran, not to an update that no Space ever
    /// started on (UP-19).
    #[test]
    fn the_way_back_is_to_what_a_space_last_ran() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let work = everyday(&mut m, &["firefox"]);
        m.start(&work).unwrap();
        m.lock(&work).unwrap();
        let ran = m.template("everyday").unwrap().current.clone();
        assert!(ran.ran);
        // Two nights' updates, and no Space started in between.
        updated(
            &mut m,
            Some(2),
            &["firefox"],
            &[change("firefox", "1", "2")],
        );
        updated(
            &mut m,
            Some(3),
            &["firefox"],
            &[change("firefox", "2", "3")],
        );
        let t = m.template("everyday").unwrap();
        assert!(!t.current.ran);
        assert_eq!(t.previous.as_ref().map(|v| &v.sha256), Some(&ran.sha256));
        // A Space runs the newest version, so *Undo* of the next update goes back to that.
        m.start(&work).unwrap();
        m.lock(&work).unwrap();
        let newest = m.template("everyday").unwrap().current.sha256.clone();
        updated(
            &mut m,
            Some(4),
            &["firefox"],
            &[change("firefox", "3", "4")],
        );
        let t = m.template("everyday").unwrap();
        assert_eq!(t.previous.as_ref().map(|v| &v.sha256), Some(&newest));
        m.undo("everyday").unwrap();
        assert_eq!(m.template("everyday").unwrap().current.sha256, newest);
    }

    /// The screen tells a full disk from any other failure by a code, not by the sentence, and a
    /// record without the code can still be read.
    #[test]
    fn a_failed_build_says_whether_the_disk_was_full() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let code = |m: &SpaceManager| {
            let t = m.templates().into_iter().find(|t| t.id == "everyday");
            t.unwrap().failed_code
        };
        let full = EngineError::DiskFull {
            free_mb: 1,
            need_mb: 2,
        };
        m.build_failed("everyday", &full);
        assert_eq!(code(&m), Some(FailedCode::DiskFull));
        assert_eq!(serde_json::to_value(code(&m)).unwrap(), "diskFull");
        drop(m);
        let mut m = manager(dir.path());
        assert_eq!(code(&m), Some(FailedCode::DiskFull), "kept");
        m.build_failed("everyday", &EngineError::Build("no such package".into()));
        assert_eq!(code(&m), None);
        let mut old = serde_json::to_value(m.template("everyday").unwrap()).unwrap();
        old.as_object_mut().unwrap().remove("failed_code");
        let old: crate::templates::Template = serde_json::from_value(old).unwrap();
        assert!(old.failed.is_some() && old.failed_code.is_none());
        m.build_failed("everyday", &full);
        everyday(&mut m, &["firefox"]);
        assert_eq!(code(&m), None, "built: it is over");
    }

    /// Images are named after their contents, so what an update built and then asks about may also
    /// be another template's image. That image stays.
    #[test]
    fn an_update_that_asks_deletes_no_image_another_template_uses() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let work = everyday(&mut m, &["firefox", "gimp"]);
        m.set_app(&work, "gimp", true).unwrap();
        m.prepare_build("browser", BuildRequest::default()).unwrap();
        let apps = vec![app("firefox", "firefox")];
        let b = built(&m, "browser", 2, &["firefox"], apps, Change::Build);
        m.commit_build(b).unwrap();
        let shared = m.version_path(&m.template("browser").unwrap().current);
        updated(&mut m, Some(2), &["firefox"], &[change("gimp", "3-r0", "")]);
        assert!(m.template("everyday").unwrap().asks.is_some());
        assert!(shared.exists());
    }

    /// An update that would take away an app that is on in a Space changes nothing and asks; once
    /// the user says yes, the app goes (UP-18).
    #[test]
    fn an_update_that_would_take_an_app_away_asks_first() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let work = everyday(&mut m, &["firefox", "gimp"]);
        m.set_app(&work, "gimp", true).unwrap();
        let before = m.template("everyday").unwrap().current.clone();
        aged(&mut m, 2);
        updated(&mut m, Some(2), &["firefox"], &[change("gimp", "3-r0", "")]);
        let t = m.template("everyday").unwrap().clone();
        assert_eq!(t.current, before, "nothing changed");
        assert_eq!(
            t.asks.as_ref().map(|a| a.names.clone()),
            Some(vec!["gimp".to_string()])
        );
        assert!(m.space(&work).unwrap().apps.iter().any(|a| a == "gimp"));
        let images: Vec<_> = fs::read_dir(m.images_dir())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".img"))
            .collect();
        assert_eq!(images.len(), 1, "what was built is gone: {images:?}");
        // The question is not repeated every night, and the template shows it.
        aged(&mut m, 2);
        assert!(m.templates_due(DAY).is_empty());
        let info = m.templates().into_iter().find(|t| t.id == "everyday");
        assert_eq!(info.unwrap().asks, ["gimp"]);

        // The user says yes, and the update goes on without the app.
        let without = m.answer_asks("everyday").unwrap();
        assert_eq!(without, ["gimp"]);
        m.prepare_build(
            "everyday",
            BuildRequest {
                upgrade: true,
                without: without.clone(),
                ..Default::default()
            },
        )
        .unwrap();
        let mut b = built(
            &m,
            "everyday",
            2,
            &["firefox"],
            vec![app("firefox", "firefox")],
            Change::Update,
        );
        b.upgrade = true;
        b.without = without;
        m.commit_build(b).unwrap();
        let t = m.template("everyday").unwrap();
        assert!(t.asks.is_none() && t.current.sha256 != before.sha256);
        assert!(!m.space(&work).unwrap().apps.iter().any(|a| a == "gimp"));

        // An app that is on in no Space goes without a question.
        m.set_app(&work, "firefox", false).unwrap();
        aged(&mut m, 2);
        updated(&mut m, Some(3), &[], &[change("firefox", "1", "")]);
        assert!(m.template("everyday").unwrap().asks.is_none());
    }
}
