// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Decides which templates wait for a build or an update, and what holds an update back.
//!
//! A template is looked after only while it is in use: a Space or one of its appliances is built on
//! it, or it holds data from which Spaces are started. Two things stop an update: the user chose to
//! keep the apps as they are, or the update would take away an app and waits for the user's yes.
//!
//! Where it fits:
//! - `updates.rs` asks what is due and decides when it runs. The app starts the jobs
//!   (`crates/host/src/engine/templates.rs`, `updates.rs`).
//! - `start.rs` reports each version that a Space started on; `commit.rs` records the question that
//!   an update asks.

use super::{Hold, Why};
use crate::error::said;
use crate::{EngineError, SpaceManager};
use std::collections::BTreeSet;

impl SpaceManager {
    /// Returns the templates in use: those of the Spaces and of their appliances, and those with
    /// data.
    fn templates_in_use(&self) -> BTreeSet<&str> {
        let mut used: BTreeSet<&str> = self
            .spaces
            .values()
            .filter_map(|r| r.template.as_deref())
            .collect();
        // A template with data is kept ready, because Spaces are started from it.
        used.extend(
            self.templates
                .templates
                .values()
                .filter(|t| t.current.data.is_some())
                .map(|t| t.id.as_str()),
        );
        for r in self.spaces.values() {
            for k in r.internet.appliances() {
                used.insert(k.template());
            }
        }
        used
    }

    /// Returns the templates in use that need a build now, because they were never built or the
    /// signed base is new.
    pub fn templates_to_build(&self) -> Vec<String> {
        let signed = self.signed();
        let used = self.templates_in_use();
        self.templates
            .templates
            .values()
            .filter(|t| {
                t.needs_build_now(&signed)
                    && used.contains(t.id.as_str())
                    && !self.building.contains(&t.id)
            })
            .map(|t| t.id.clone())
            .collect()
    }

    /// Returns the templates in use (TP-8). When one comes into use with old apps, it is updated
    /// then, and its Space does not wait for that.
    pub fn templates_used(&self) -> BTreeSet<String> {
        self.templates_in_use()
            .into_iter()
            .map(str::to_string)
            .collect()
    }

    /// Returns the templates in use that were last updated more than `max_age` seconds ago. A
    /// template whose apps are kept as they are, or whose update waits for a yes, is never among
    /// them (UP-18, UP-19).
    pub fn templates_due(&self, max_age: u64) -> Vec<String> {
        let now = crate::now();
        let used = self.templates_in_use();
        self.templates
            .templates
            .values()
            .filter(|t| used.contains(t.id.as_str()) && !self.building.contains(&t.id))
            .filter(|t| t.held.is_none() && t.asks.is_none())
            .filter(|t| now.saturating_sub(t.last_looked()) > max_age)
            .map(|t| t.id.clone())
            .collect()
    }

    /// Returns for how many seconds beyond `max_age` the longest waiting template has waited for
    /// its update, or `None` when nothing is due. The caller lets an update go ahead after three
    /// days without a quiet moment on power (TP-8).
    pub fn longest_overdue(&self, max_age: u64) -> Option<u64> {
        let now = crate::now();
        self.templates_due(max_age)
            .iter()
            .filter_map(|id| self.template(id).ok())
            // A template that was never looked at waits for its first build, which is not an
            // update.
            .filter(|t| t.last_looked() > 0)
            .map(|t| now.saturating_sub(t.last_looked()).saturating_sub(max_age))
            .max()
    }

    /// Checks whether template `id` was last updated more than `max_age` seconds ago and may be
    /// updated by itself, so that a Space made from a template nobody used is not left on old apps
    /// (TP-8).
    pub fn template_stale(&self, id: &str, max_age: u64) -> bool {
        self.template(id).is_ok_and(|t| {
            t.current.apps.is_some()
                && t.held.is_none()
                && t.asks.is_none()
                && !self.building.contains(&t.id)
                && crate::now().saturating_sub(t.last_looked()) > max_age
        })
    }

    /// Keeps a template's apps as they are, until the user says otherwise (UP-19).
    pub fn keep_template(&mut self, id: &str) -> Result<(), EngineError> {
        let before = self.templates.clone();
        let t = self.template_mut(id)?;
        if t.held.is_none() {
            t.held = Some(Hold {
                why: Why::Kept,
                at: crate::now(),
            });
            self.save_templates_or(before)?;
            self.note_update("feed.update.kept", None);
        }
        Ok(())
    }

    /// Lets a template be updated again, because the user chose *Update now*. The update itself is
    /// a job.
    pub fn release_template(&mut self, id: &str) -> Result<(), EngineError> {
        let before = self.templates.clone();
        let t = self.template_mut(id)?;
        if t.held.take().is_some() {
            self.save_templates_or(before)?;
            self.note_update("feed.update.released", None);
        }
        Ok(())
    }

    /// Records the user's yes to what an update of `id` asked, and returns the apps that may now go
    /// with the next update (UP-18), or an empty list when nothing was asked. The update itself is
    /// a job.
    pub fn answer_asks(&mut self, id: &str) -> Result<Vec<String>, EngineError> {
        let before = self.templates.clone();
        let t = self.template_mut(id)?;
        let apps = t.asks.take().map(|a| a.apps).unwrap_or_default();
        if !apps.is_empty() {
            t.may_go = apps.clone();
            self.save_templates_or(before)?;
        }
        Ok(apps)
    }

    /// Returns the apps that the user said may go with template `id`'s next update.
    pub(crate) fn may_go(&self, id: &str) -> Vec<String> {
        self.template(id)
            .map(|t| t.may_go.clone())
            .unwrap_or_default()
    }

    /// Notes that a Space started on template `id`'s current version, so that *Undo* of a later
    /// update goes back to it (UP-19).
    pub(crate) fn template_ran(&mut self, id: &str) {
        if let Ok(t) = self.template_mut(id) {
            if !t.current.ran {
                t.current.ran = true;
                said(
                    format_args!("{id}: that it was run is not kept"),
                    self.save_templates(),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::templates::{BuildRequest, Change};
    use crate::testkit::{aged, app, built, change, everyday, manager, updated, DAY};

    /// An undone update is not put on again by itself, until the user says so (UP-19).
    #[test]
    fn an_undone_update_stays_undone_until_its_owner_says() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        everyday(&mut m, &["firefox"]);
        updated(
            &mut m,
            Some(2),
            &["firefox"],
            &[change("firefox", "1", "2")],
        );
        let first = m.template("everyday").unwrap().previous.clone().unwrap();
        m.undo("everyday").unwrap();
        let t = m.template("everyday").unwrap();
        assert_eq!(t.current.sha256, first.sha256);
        assert_eq!(t.held.map(|h| h.why), Some(Why::Undone));
        aged(&mut m, 30);
        assert!(m.templates_due(DAY).is_empty(), "not by itself");
        assert!(!m.template_stale("everyday", DAY));
        assert_eq!(m.longest_overdue(DAY), None);
        m.release_template("everyday").unwrap();
        assert_eq!(m.templates_due(DAY), ["everyday"]);

        // The same holds for apps that were kept as they are without an update being undone.
        m.keep_template("everyday").unwrap();
        assert!(m.templates_due(DAY).is_empty());
        let held = m.template("everyday").unwrap().held.unwrap();
        assert_eq!(held.why, Why::Kept);
        // A duplicate does not inherit this.
        let copy = m.duplicate("everyday", "Mine").unwrap();
        assert!(m.template(&copy).unwrap().held.is_none());

        // Undoing an install keeps nothing back, because the next update would not bring the app
        // again.
        m.release_template("everyday").unwrap();
        m.prepare_build("everyday", BuildRequest::default())
            .unwrap();
        let two = vec![app("firefox", "firefox"), app("gimp", "gimp")];
        let b = built(
            &m,
            "everyday",
            3,
            &["firefox", "gimp"],
            two,
            Change::Install,
        );
        m.commit_build(b).unwrap();
        m.undo("everyday").unwrap();
        assert!(m.template("everyday").unwrap().held.is_none());
    }

    /// What is due, how long it has waited, and what happens to a template that nobody used until
    /// now (TP-8).
    #[test]
    fn what_waits_for_an_update_and_for_how_long() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        everyday(&mut m, &["firefox"]);
        assert!(m.templates_due(DAY).is_empty());
        assert_eq!(m.longest_overdue(DAY), None);
        aged(&mut m, 5);
        assert_eq!(m.templates_due(DAY), ["everyday"]);
        let waited = m.longest_overdue(DAY).unwrap();
        assert!((4 * DAY..4 * DAY + 600).contains(&waited), "{waited}");
        // A template no Space uses is not updated by itself, but counts as stale when a Space is
        // made from it.
        m.prepare_build("browser", BuildRequest::default()).unwrap();
        let b = built(
            &m,
            "browser",
            7,
            &["firefox"],
            vec![app("firefox", "firefox")],
            Change::Build,
        );
        m.commit_build(b).unwrap();
        assert!(!m.template_stale("browser", DAY));
        m.template_mut("browser").unwrap().updated_at = Some(crate::now() - 3 * DAY);
        assert!(!m.templates_due(DAY).contains(&"browser".to_string()));
        assert!(m.template_stale("browser", DAY));
        assert!(!m.template_stale("nope", DAY));
    }
}
