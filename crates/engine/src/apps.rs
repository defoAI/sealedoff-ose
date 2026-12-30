// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Turns apps on and off in a Space, and tells what a running Space gets only when it starts again.
//!
//! A Space can have only apps that its template holds. Turning one on or off changes the Space's
//! record at once. A running Space keeps the template version it booted, so an app that came with a
//! newer version can be used only after the next start.
//!
//! Where it fits:
//! - The app calls `set_app` and `put_app_back` from a Space's page, and shows what `at_next_start`
//!   returns as waiting for a restart.
//! - `crates/desktop-macos` calls `check_launch` before it starts an app.
//! - The apps of a template are in `templates/`; kits, which add several at once, are in `kits.rs`.

use crate::{appliances, templates, EngineError, SpaceManager};
use sealedoff_policy::Network;
use serde::Serialize;

/// What a running Space gets only at its next start, besides apps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NextStart {
    /// A newer version of its template, when no added app is waiting (an added app shows the update
    /// by itself).
    Update,
    /// The network device of a Space that started without internet.
    Network,
    /// Another number of processors, or more memory than its VM was made for.
    Size,
    Language,
    /// A Mac Space's sound device appears or disappears only at a start. The sound of any other
    /// Space changes at once.
    Sound,
}

impl SpaceManager {
    /// Turns an app of the Space's template on or off in Space `id`. This takes effect at once: the
    /// app is already in the template, so nothing is downloaded.
    pub fn set_app(&mut self, id: &str, app: &str, on: bool) -> Result<(), EngineError> {
        let record = self.record(id)?;
        if record.is_mac() {
            return Err(EngineError::MacOnly(record.name.clone()));
        }
        // An app can be turned on only if the Space's template has it.
        let template = record
            .template
            .clone()
            .ok_or_else(|| EngineError::Legacy(record.name.clone()))?;
        if on && !self.installed(&template, app) {
            return Err(EngineError::NotInstalled {
                app: app.into(),
                template,
            });
        }
        let record = self.spaces.get_mut(id).expect("checked above");
        // Change the list. The place of a removed app is remembered for *Undo*.
        let before = record.clone();
        if on {
            if !record.add_app(app) {
                return Ok(());
            }
        } else {
            let place = |of: &[String]| of.iter().position(|a| a == app);
            let Some(at) = place(&record.apps) else {
                return Ok(());
            };
            let added = place(&record.added);
            record.apps.remove(at);
            record.added.retain(|a| a != app);
            self.taken_out
                .insert((id.to_string(), app.to_string()), (at, added));
        }
        self.save_change(id, before)
    }

    /// Undoes the removal of an app from Space `id`: the app goes back to the place it had. If it
    /// was not taken out since SealedOff was started, it is added like any new app.
    pub fn put_app_back(&mut self, id: &str, app: &str) -> Result<(), EngineError> {
        let place = self.taken_out.remove(&(id.to_string(), app.to_string()));
        self.set_app(id, app, true)?;
        let before = self.record(id)?.clone();
        if let (Some((at, added)), Some(r)) = (place, self.spaces.get_mut(id)) {
            r.apps.retain(|a| a != app);
            r.apps.insert(at.min(r.apps.len()), app.to_string());
            r.added.retain(|a| a != app);
            if let Some(i) = added {
                r.added.insert(i.min(r.added.len()), app.to_string());
            }
        }
        self.save_change(id, before)
    }

    /// Returns whether the user may start `app` in Space `id` now: it is on there, and in the
    /// template version the Space booted (a newer version arrives at the next start).
    pub fn check_launch(&self, id: &str, app: &str) -> Result<(), EngineError> {
        let record = self.record(id)?;
        if !record.apps.iter().any(|a| a == app) {
            return Err(EngineError::AppOff {
                app: app.into(),
                space: record.name.clone(),
            });
        }
        if let Some(r) = self.running.get(id) {
            if !templates::is_dev_app(app) && !r.booted_apps.iter().any(|a| a == app) {
                return Err(EngineError::AfterRestart {
                    app: app.into(),
                    space: record.name.clone(),
                });
            }
        }
        Ok(())
    }

    /// Returns what running Space `id` gets only when it starts again: the ids of apps added to it
    /// since, and what else is waiting. Both are empty when a restart would change nothing.
    pub fn at_next_start(&self, id: &str) -> (Vec<String>, Vec<NextStart>) {
        let (Some(record), Some(run)) = (self.spaces.get(id), self.running.get(id)) else {
            return Default::default();
        };
        // A Mac Space has no template; only its sound device can be waiting.
        if let Some(sound) = run.mac_sound {
            let waits = sound != record.settings().sound;
            return (
                Vec::new(),
                waits.then_some(NextStart::Sound).into_iter().collect(),
            );
        }
        let apps: Vec<String> = record
            .apps
            .iter()
            .filter(|a| !templates::is_dev_app(a) && !run.booted_apps.contains(a))
            .cloned()
            .collect();
        let mut rest = Vec::new();
        if apps.is_empty() && self.is_behind(id) {
            rest.push(NextStart::Update);
        }
        // The record allows the internet, but the VM was started without a network device.
        let online = record.settings().network != Network::None
            && !matches!(
                record.internet,
                appliances::Internet::Off | appliances::Internet::Airgapped
            );
        if online && run.net.is_none() {
            rest.push(NextStart::Network);
        }
        if self.size_waits(id) {
            rest.push(NextStart::Size);
        }
        if self.language_waits(id) {
            rest.push(NextStart::Language);
        }
        (apps, rest)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::{everyday, manager};

    /// AP-14: an app that is added is shown first and stays there. One that is taken out and put
    /// back returns to its old place. Adding an app does not change the first app of the record,
    /// which opens when no app is named.
    #[test]
    fn a_new_app_is_shown_first_and_undo_puts_one_back_in_its_place() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let work = everyday(&mut m, &["firefox", "gimp", "vlc", "geany"]);
        let shown = |m: &SpaceManager| m.space(&work).unwrap().apps_shown().join(" ");
        m.set_app(&work, "gimp", false).unwrap();
        m.set_app(&work, "vlc", false).unwrap();
        let old = shown(&m);
        m.set_app(&work, "gimp", true).unwrap();
        m.set_app(&work, "vlc", true).unwrap();
        assert_eq!(shown(&m), format!("vlc gimp {old}"));
        let first = m.space(&work).unwrap().apps[0].clone();
        assert!(old.starts_with(&first));
        for a in ["gimp", "vlc", first.as_str()] {
            let before = m.space(&work).unwrap().clone();
            m.set_app(&work, a, false).unwrap();
            assert!(!m.space(&work).unwrap().apps_shown().iter().any(|x| x == a));
            m.put_app_back(&work, a).unwrap();
            assert_eq!(m.space(&work).unwrap().apps, before.apps);
            assert_eq!(m.space(&work).unwrap().added, before.added);
        }
        // An app that is taken out and added again by hand, not by *Undo*, counts as new.
        m.set_app(&work, "gimp", false).unwrap();
        m.set_app(&work, "gimp", true).unwrap();
        assert!(shown(&m).starts_with("gimp vlc"));
    }
}
