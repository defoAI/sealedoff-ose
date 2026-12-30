// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps templates that hold a Space's data, so that a Space can be set up once and started many
//! times.
//!
//! A template's data is a complete copy of a Space's home, under a key of its own:
//! `templates/data/<id>.top`, with its key in `keys/<id>.wrapped`. It belongs to a [`Version`], so
//! *Undo* and *Duplicate* treat it like the image, and it is deleted when no version names it. It
//! never changes once it is made, and its digest is in the sealed record: if the data is not what
//! was saved, no Space is started from it.
//!
//! How it works:
//! 1. The user sets a template up in a Space of its own, a *set-up*, which is in no list of Spaces
//!    ([`SpaceRecord::setup`]). It belongs to a draft of the template ([`Template::draft`]), and
//!    the template itself does not change until the draft is saved.
//! 2. Saving copies the set-up's home into the template's data; starting a Space copies the data
//!    into a new home. Every copy goes from one encrypted layer to a new one under another key.
//! 3. A copy is prepared with the engine's lock held, runs without it ([`CopyJob::run`]), and is
//!    recorded with it held again ([`SpaceManager::finish_copy`]). Until then nothing of it counts,
//!    and whatever ends it early leaves nothing behind.
//!
//! Where it fits:
//! - Called by the app (`crates/host/src/ready.rs`) for setting up, saving and starting. The
//!   copies are in `data/copy.rs`, and clones of a Space in `data/clone.rs`; `store.rs` and `load.rs` call the tidying functions here.

mod clone;
mod copy;

pub use clone::{Files, NewClone, NotCloned, Restarted};
use copy::PART;
pub(crate) use copy::SPARE_ROOM;
pub use copy::{Changing, Copied, CopyJob, Made};

use crate::error::{said, say};
pub use crate::keybind::Secret;
use crate::kinds::Kind;
use crate::look::{Color, Symbol};
use crate::monitor::Steps;
use crate::templates::{default_apps, is_appliance_template, Change, Template, Version};
use crate::{file_rw, hex, EngineError, SpaceManager, SpaceRecord, Unlock};
use sealedoff_policy::{Endpoint, Settings};
use sealedoff_storage::{Layered, VolumeKey, SECTOR};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Arc;

/// What every data id begins with. No Space's id has a dot, so the two can't be confused.
const DATA_ID: &str = "template.";

/// A template's data: the id of its file and key, and what it must read as.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Data {
    /// The id in the names of its file and its key.
    pub id: String,
    /// SHA-256 over what was copied ([`Layered::copy_written`]).
    pub digest: String,
    /// How many 4 KiB sectors it holds.
    pub sectors: u64,
    /// When it was saved (seconds since 1970).
    pub at: u64,
}

/// What a template that is being set up will change when it is saved.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    /// The template that it changes; `None` for a new template.
    #[serde(default)]
    pub of: Option<String>,
}

/// Why a Space can't be saved as a template with its data: what is in it must not get into other
/// Spaces (`Forgets`, `Persona`, `Airgapped`, `OwnPassword`), or it is not built on a template at
/// all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NotATemplate {
    Mac,
    Throwaway,
    Forgets,
    Persona,
    Airgapped,
    OwnPassword,
    /// Made before there were templates.
    Legacy,
}

/// What the user chose for a new Space from a template. The rest comes from its kind.
#[derive(Debug, Clone, Default)]
pub struct NewFrom {
    pub name: String,
    /// The Space's kind; `None` means Coding.
    pub kind: Option<Kind>,
    /// Its colour and symbol; `None` lets SealedOff choose.
    pub color: Option<Color>,
    pub symbol: Option<Symbol>,
    /// Whether the Space is never to have a network.
    pub airgapped: bool,
    /// The settings it starts with; `None` means those of its kind.
    pub start: Option<Settings>,
    /// A GitHub project (`owner/name`) to have ready inside.
    pub project: Option<String>,
}

impl SpaceRecord {
    /// Checks whether an assistant in this Space may act without asking, as far as SealedOff can
    /// know. That is so if its switch says so. It also counts as so if the Space came from a
    /// template that the user set up, because only the user knows how the assistant asks in there.
    /// SealedOff's own precautions follow this answer.
    pub fn unwatched_assistant(&self) -> bool {
        self.without_asking
            || self.from_data
                && self
                    .kits
                    .iter()
                    .any(|k| crate::kits::get(k).is_some_and(|k| k.assistant))
    }
}

impl SpaceManager {
    /// Returns the folder of all templates' data.
    fn data_dir(&self) -> PathBuf {
        self.dir().join("templates/data")
    }

    /// Returns the file of the data with this id.
    fn data_path(&self, id: &str) -> PathBuf {
        self.data_dir().join(format!("{id}.top"))
    }

    /// Returns the set-ups: Spaces in which a template is being set up, which are in no list of
    /// Spaces.
    pub fn set_ups(&self) -> impl Iterator<Item = &SpaceRecord> {
        self.spaces.values().filter(|r| r.setup)
    }

    /// Returns the set-up of the draft `template`.
    pub fn set_up_of(&self, template: &str) -> Option<&SpaceRecord> {
        self.set_ups()
            .find(|r| r.template.as_deref() == Some(template))
    }

    /// Returns why Space `id` can't be saved as a template with its data, or `None` if it can.
    pub fn not_a_template(&self, id: &str) -> Result<Option<NotATemplate>, EngineError> {
        let r = self.record(id)?;
        Ok(if r.is_mac() {
            Some(NotATemplate::Mac)
        } else if r.throwaway {
            Some(NotATemplate::Throwaway)
        } else if r.disposable {
            Some(NotATemplate::Forgets)
        } else if r.is_persona() {
            Some(NotATemplate::Persona)
        } else if r.airgapped() {
            Some(NotATemplate::Airgapped)
        } else if r.own.is_some() {
            Some(NotATemplate::OwnPassword)
        } else if r.template.is_none() {
            Some(NotATemplate::Legacy)
        } else {
            None
        })
    }

    /// Begins a new template called `name`, with the apps that `base` holds. Its set-up starts
    /// empty. Returns the ids of the draft and of the set-up's Space.
    pub fn begin_set_up(
        &mut self,
        name: &str,
        base: &str,
    ) -> Result<(String, String), EngineError> {
        self.require_terms()?;
        let mut t = self.copy_of_template(base, name, false)?;
        t.draft = Some(Draft::default());
        self.empty_set_up(t)
    }

    /// Begins a set-up of `t` with its tools and an empty home. Returns the ids of the draft and of
    /// the set-up's Space.
    fn empty_set_up(&mut self, t: Template) -> Result<(String, String), EngineError> {
        let mut record = self.set_up_record(&t);
        let key = VolumeKey::generate()?;
        Layered::create(
            self.private_base()?,
            file_rw(&self.top_path(&record.id), true)?,
            &key,
        )?;
        record.key_mark = self.store_key(&record.id, &key)?;
        // If it can't be recorded, its disk and its key are deleted again.
        let ids = (t.id.clone(), record.id.clone());
        if let Err(e) = self.add_draft(t, record) {
            self.forget_key_files(&ids.1);
            crate::remove_said(&self.top_path(&ids.1));
            return Err(e);
        }
        Ok(ids)
    }

    /// Records a draft and the Space it is set up in: both, or neither. On an error the caller
    /// deletes the Space's disk and key.
    fn add_draft(&mut self, t: Template, space: SpaceRecord) -> Result<(), EngineError> {
        let before = self.templates.clone();
        self.templates.templates.insert(t.id.clone(), t);
        self.save_templates_or(before.clone())?;
        let id = space.id.clone();
        self.spaces.insert(id.clone(), space);
        let saved = self.save();
        if saved.is_err() {
            self.spaces.remove(&id);
            self.templates = before;
            // If this can't be written either, the next start removes the draft, because it has no
            // set-up.
            self.write_back("templates", Self::save_templates);
        }
        saved
    }

    /// Returns the record of the Space a draft is set up in, with the template's name, symbol and
    /// colour.
    fn set_up_record(&self, t: &Template) -> SpaceRecord {
        let name = t.name.clone().unwrap_or_else(|| t.id.clone());
        let mut r = SpaceRecord::new(
            self.free_space_id(&name),
            name,
            Kind::Coding,
            Kind::Coding.defaults().level,
            t.shown_color(),
            t.shown_symbol(),
        );
        r.template = Some(t.id.clone());
        r.setup = true;
        r.from_data = true;
        self.give_tools(&mut r, t);
        r
    }

    /// Turns on in `r` every app and kit that `t` holds. If `t` is not built yet, this happens
    /// after its build.
    fn give_tools(&self, r: &mut SpaceRecord, t: &Template) {
        r.kits = t.kits.clone();
        match &t.current.apps {
            Some(apps) if !t.needs_build_now(&hex(&self.base.sha256)) => {
                r.apps = default_apps(apps);
                r.fresh = false;
            }
            _ => r.fresh = true,
        }
    }

    /// Returns the GitHub project that Space `id` was started for.
    pub fn project_of(&self, id: &str) -> Option<String> {
        self.space(id).and_then(|r| r.project.clone())
    }

    /// Returns the names of the apps that Space `id` gets by starting again: they are in its
    /// template now, but not in the version it runs.
    pub fn restart_brings(&self, id: &str) -> Vec<String> {
        let (Some(run), Some(r)) = (self.running.get(id), self.space(id)) else {
            return Vec::new();
        };
        let Some(t) = r.template.as_deref() else {
            return Vec::new();
        };
        self.template_apps(t)
            .into_iter()
            .filter(|a| r.apps.contains(&a.id) && !run.booted_apps.contains(&a.id))
            .map(|a| a.name)
            .collect()
    }

    /// Returns the draft that changes template `id`, if there is one.
    pub fn draft_of(&self, id: &str) -> Option<&str> {
        self.templates
            .templates
            .values()
            .find(|t| {
                t.draft
                    .as_ref()
                    .is_some_and(|d| d.of.as_deref() == Some(id))
            })
            .map(|t| t.id.as_str())
    }

    /// Throws a set-up away, with its draft and its data. The template it would have changed stays
    /// as it is. Fails while it is being built, runs or is being copied.
    pub fn throw_away_set_up(&mut self, draft: &str) -> Result<(), EngineError> {
        if self.template(draft)?.draft.is_none() {
            return Err(EngineError::NoSuchTemplate(draft.into()));
        }
        if self.building.contains(draft) {
            return Err(EngineError::Building(draft.into()));
        }
        let space = self.set_up_of(draft).map(|r| r.id.clone());
        if let Some(s) = &space {
            if self.running.contains_key(s) {
                return Err(EngineError::Running(s.clone()));
            }
            if self.copying.contains_key(s) {
                return Err(EngineError::Copying(s.clone()));
            }
        }
        let before = self.templates.clone();
        self.templates.templates.remove(draft);
        self.save_templates_or(before)?;
        if let Some(s) = space {
            self.delete(&s)?;
        }
        self.collect_images();
        Ok(())
    }

    /// Checks that a new template may be called `name`. The app asks this before it closes
    /// anything.
    pub fn template_name_free(&self, name: &str) -> Result<(), EngineError> {
        self.check_name(name, None).map(|_| ())
    }

    /// Gives the Spaces that were started from `template` the tools it holds now. New tools are
    /// turned on, and tools that went are gone, but what the user turned off stays off. `old` are
    /// the apps that a new Space had until now.
    pub(crate) fn bring_tools(
        &mut self,
        template: &str,
        old: Option<Vec<String>>,
    ) -> Result<(), EngineError> {
        let t = self.template(template)?.clone();
        let Some(apps) = t.current.apps else {
            return Ok(());
        };
        let old = old.unwrap_or_default();
        // Only what is new to the template is turned on.
        let came: Vec<String> = default_apps(&apps)
            .into_iter()
            .filter(|a| !old.contains(a))
            .collect();
        for r in self.spaces.values_mut() {
            if r.template.as_deref() != Some(template) || !r.from_data {
                continue;
            }
            for a in &came {
                if !r.apps.contains(a) {
                    r.apps.push(a.clone());
                }
            }
            r.kits = t.kits.clone();
        }
        // Turn off what the template no longer holds, in every Space on it.
        let installed: Vec<String> = apps.into_iter().map(|a| a.id).collect();
        self.narrow_spaces(template, &installed)?;
        self.save()
    }

    /// Opens the key of a template's data: with SealedOff (one Touch ID serves every Space and
    /// template until the next lock), or with the master password or the recovery key in `secret`.
    fn open_data_key(
        &self,
        id: &str,
        template: &str,
        secret: Option<Secret<'_>>,
    ) -> Result<VolumeKey, EngineError> {
        let name = self.template(template)?.name.clone().unwrap_or_else(|| {
            sealedoff_words::Words::load().t(&format!("template.{template}"), &[])
        });
        let raw = match secret {
            None => self.keys.unwrap_in_session(
                &fs::read(self.key_path(id))?,
                &crate::touch("touch.startFrom", &name),
            )?,
            Some(secret) => self.unwrap_fallback(id, &name, secret)?,
        };
        // The key must name this data; another's key is refused.
        let crate::Bound::Ok(key) = crate::unbind_key(id, &raw) else {
            return Err(EngineError::KeyNotThisSpace(name));
        };
        let key = VolumeKey::from_slice(&key).ok_or(EngineError::KeyDamaged)?;
        // Data saved before the master password was set up is covered by it from now on.
        if self.keyring.is_some() && !self.fallback_path(id).exists() {
            said(
                format_args!("{id}: not yet covered by the master password"),
                self.store_key(id, &key).map(|_| ()),
            );
        }
        Ok(key)
    }

    /// Marks template `id`'s data as lost, because it is not what was saved. No Space starts from
    /// it until it is set up again.
    fn lose_data(&mut self, id: &str) {
        if let Ok(t) = self.template_mut(id) {
            t.lost = true;
            said(
                format_args!("{id}: that its data was lost is not kept"),
                self.save_templates(),
            );
        }
    }

    /// Deletes data, with its key, that no template's version names any more.
    pub(crate) fn collect_data(&self) {
        let used: BTreeSet<&str> = self
            .templates
            .templates
            .values()
            .flat_map(|t| [Some(&t.current), t.previous.as_ref()])
            .flatten()
            .filter_map(|v: &Version| v.data.as_ref())
            .map(|d| d.id.as_str())
            .collect();
        // Only a file with the id of a template's data is considered, and never one that is being
        // copied.
        let gone = |name: &str| {
            let id = name
                .strip_suffix(".top")
                .or_else(|| name.strip_suffix(".wrapped"))
                .or_else(|| name.strip_suffix(".fallback"));
            id.is_some_and(|id| {
                data_id_ok(id) && !used.contains(id) && !self.copying.contains_key(id)
            })
        };
        // The data lie in one folder, and their keys in another.
        for dir in [self.data_dir(), self.dir().join("keys")] {
            let Ok(dir) = fs::read_dir(dir) else {
                continue;
            };
            for e in dir.flatten() {
                if gone(&e.file_name().to_string_lossy()) {
                    crate::remove_said(&e.path());
                }
            }
        }
    }

    /// Removes, at start, what was left half done: copies that a quit cut short, set-ups without
    /// their draft, and drafts without their set-up. If a record could not be trusted, only the
    /// half-made copies are removed.
    pub(crate) fn tidy_copies(&mut self) -> Result<(), EngineError> {
        // Half-made copies go first; they are known by the ending of their names.
        for dir in [self.data_dir(), self.dir().join("volumes")] {
            let Ok(dir) = fs::read_dir(dir) else {
                continue;
            };
            for e in dir.flatten() {
                if e.file_name().to_string_lossy().ends_with(PART) {
                    crate::remove_said(&e.path());
                }
            }
        }
        if !self.distrusted.is_empty() {
            return Ok(());
        }
        // What follows relies on the records, so it is skipped if any of them can't be trusted.
        let drafts: Vec<String> = self
            .templates
            .templates
            .values()
            .filter(|t| t.draft.is_some())
            .map(|t| t.id.clone())
            .collect();
        // A set-up whose draft is gone was saved or thrown away just before the end.
        let alone: Vec<String> = self
            .set_ups()
            .filter(|r| r.template.as_ref().is_none_or(|t| !drafts.contains(t)))
            .map(|r| r.id.clone())
            .collect();
        for id in alone {
            self.delete(&id)?;
        }
        // A draft without a set-up can't be continued.
        let empty: Vec<String> = drafts
            .into_iter()
            .filter(|d| self.set_up_of(d).is_none())
            .collect();
        if !empty.is_empty() {
            for d in &empty {
                self.templates.templates.remove(d);
            }
            self.save_templates()?;
        }
        self.collect_data();
        Ok(())
    }
}

/// Returns a new random id for data.
fn new_data_id() -> Result<String, EngineError> {
    let mut b = [0u8; 8];
    getrandom::fill(&mut b).map_err(EngineError::Random)?;
    Ok(format!("{DATA_ID}{}", hex(&b)))
}

/// Checks that `id` is one the engine makes. Only such an id is used as the name of a file.
fn data_id_ok(id: &str) -> bool {
    id.strip_prefix(DATA_ID).is_some_and(|h| {
        h.len() == 16
            && h.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kits;
    use crate::templates::{BuildRequest, InstalledApp};
    use crate::testkit::{app, built, built_kits, manager};
    use sealedoff_policy::Verdict;

    fn dev_apps() -> Vec<InstalledApp> {
        vec![
            app("foot", "foot"),
            app("sealedoff-kit-dev", "kit-dev"),
            app("sealedoff-kit-dev.claude", "kit-dev"),
        ]
    }

    /// Fills sector `n` of a Space's home with `byte`, as the Space itself could have done.
    fn write(m: &SpaceManager, id: &str, n: u64, byte: u8) {
        let mut d = home(m, id);
        d.write_sector(n, &[byte; SECTOR]).unwrap();
    }

    fn read(m: &SpaceManager, id: &str, n: u64) -> u8 {
        let mut b = [0u8; SECTOR];
        home(m, id).read_sector(n, &mut b).unwrap();
        b[0]
    }

    fn key_of(m: &SpaceManager, id: &str) -> VolumeKey {
        let raw = m
            .keys
            .unwrap(&fs::read(m.key_path(id)).unwrap(), "")
            .unwrap();
        match crate::unbind_key(id, &raw) {
            crate::Bound::Ok(k) => VolumeKey::from_slice(&k).unwrap(),
            _ => panic!("{id}'s key is not its own"),
        }
    }

    fn home(m: &SpaceManager, id: &str) -> Layered<File, File> {
        let file = file_rw(&m.top_path(id), false).unwrap();
        Layered::open(m.private_base().unwrap(), file, &key_of(m, id)).unwrap()
    }

    fn from(name: &str) -> NewFrom {
        NewFrom {
            name: name.into(),
            ..Default::default()
        }
    }

    /// Starts a Space called `name` from template `t`, and returns it.
    fn start(m: &mut SpaceManager, t: &str, name: &str) -> SpaceRecord {
        let job = m.prepare_from(t, from(name), None).unwrap();
        match m.finish_copy(job.run()).unwrap() {
            Made::Space(r) => *r,
            other => panic!("{other:?}"),
        }
    }

    fn save(m: &mut SpaceManager, draft: &str) -> String {
        let job = m.prepare_save(draft).unwrap();
        match m.finish_copy(job.run()).unwrap() {
            Made::Template { id, trim } => {
                assert!(trim.is_empty());
                id
            }
            other => panic!("{other:?}"),
        }
    }

    fn change(m: &mut SpaceManager, t: &str) -> (String, String) {
        let Changing::Copy(job) = m.prepare_change(t, None).unwrap() else {
            panic!("{t} holds no data")
        };
        match m.finish_copy(job.run()).unwrap() {
            Made::SetUp { draft, space } => (draft, space),
            other => panic!("{other:?}"),
        }
    }

    fn files(m: &SpaceManager, sub: &str) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(m.dir().join(sub))
            .map(|d| {
                d.flatten()
                    .map(|e| e.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        v.sort();
        v
    }

    /// Makes a template called *My dev setup*, set up and saved with 0x11 in sector 1 of its data.
    fn dev(m: &mut SpaceManager) -> String {
        let (draft, set_up) = m.begin_set_up("My dev setup", "developer").unwrap();
        m.prepare_build(
            &draft,
            BuildRequest {
                add_kits: vec!["dev".into()],
                ..Default::default()
            },
        )
        .unwrap();
        m.commit_build(built_kits(m, &draft, 9, &["dev"], dev_apps()))
            .unwrap();
        write(m, &set_up, 1, 0x11);
        save(m, &draft)
    }

    /// Two Spaces are started from one template. Both begin with its data, and from then on neither
    /// sees what the other writes.
    #[test]
    fn a_topic_starts_as_a_copy_and_goes_its_own_way() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let t = dev(&mut m);
        assert_eq!(
            m.spaces().count(),
            0,
            "the set-up is gone and was in no list"
        );
        assert_eq!(m.set_ups().count(), 0);
        let info = m.templates().into_iter().find(|i| i.id == t).unwrap();
        assert!(info.has_data && !info.lost && !info.stock);
        assert_eq!(info.name.as_deref(), Some("My dev setup"));

        let bug = start(&mut m, &t, "Billing bug");
        let site = start(&mut m, &t, "New website");
        for r in [&bug, &site] {
            assert_eq!(read(&m, &r.id, 1), 0x11, "{} has what was set up", r.name);
            assert_eq!(r.kits, ["dev"], "the kit is on in every Space from it");
            assert!(r.apps.contains(&"sealedoff-kit-dev.claude".to_string()));
            assert_eq!(r.kind, Kind::Coding);
        }
        assert_ne!(bug.color, site.color, "each the next free colour");
        // Each Space has a key of its own, which neither the template nor the other Space has.
        let data = m.template(&t).unwrap().current.data.clone().unwrap();
        let keys: BTreeSet<Vec<u8>> = [&bug.id, &site.id, &data.id]
            .into_iter()
            .map(|id| key_of(&m, id).expose().to_vec())
            .collect();
        assert_eq!(keys.len(), 3);
        // What one Space writes, neither the other nor the template sees.
        write(&m, &bug.id, 1, 0x22);
        write(&m, &bug.id, 5, 0x33);
        assert_eq!(read(&m, &site.id, 1), 0x11);
        let third = start(&mut m, &t, "Third");
        assert_eq!((read(&m, &third.id, 1), read(&m, &third.id, 5)), (0x11, 0));
        // It starts like any Space, and deleting one leaves the others.
        m.start(&bug.id).unwrap();
        m.lock(&bug.id).unwrap();
        m.delete(&bug.id).unwrap();
        assert_eq!(read(&m, &site.id, 1), 0x11);
        assert!(!m.data_path(&data.id).with_extension("top.part").exists());
        // All of this still holds after a restart.
        drop(m);
        let mut m = manager(dir.path());
        start(&mut m, &t, "After a restart");
    }

    #[test]
    fn how_the_assistant_asks_is_its_owners_and_the_protections_stay() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let t = dev(&mut m);
        let id = start(&mut m, &t, "Topic").id;
        assert!(!m.without_asking(&id), "Claude is given no option");
        assert!(m.set_without_asking(&id, true).is_err(), "nor can it be");
        m.set_level(&id, sealedoff_policy::Level::Everyday).unwrap();
        let s = m.space(&id).unwrap().settings();
        assert_eq!(s.paste_out, Verdict::Ask);
        assert!(s.mac_asks);
        m.start(&id).unwrap();
        m.lock(&id).unwrap();
        assert!(
            m.before_assistant(&id).is_some(),
            "a snapshot as it started"
        );
    }

    /// Changes a template that a Space was started from: the Space gets the new tools but keeps its
    /// files, and new Spaces get both.
    #[test]
    fn a_change_gives_tools_to_all_and_data_to_new_ones_and_undo_takes_both_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let t = dev(&mut m);
        let old = start(&mut m, &t, "Old").id;
        // The user turned Foot off in this Space, and a change of the template does not turn it on
        // again.
        m.set_app(&old, "foot", false).unwrap();
        write(&m, &old, 2, 0x44);

        let (draft, set_up) = change(&mut m, &t);
        assert_eq!(read(&m, &set_up, 1), 0x11, "it opens as it was left");
        assert!(
            m.prepare_change(&t, None).is_err(),
            "one set-up of it at a time"
        );
        write(&m, &set_up, 1, 0x55);
        let mut apps = dev_apps();
        apps.push(app("gimp", "gimp"));
        m.prepare_build(
            &draft,
            BuildRequest {
                add: vec!["gimp".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let mut b = built_kits(&m, &draft, 10, &["dev"], apps);
        b.recipe_push("gimp");
        m.commit_build(b).unwrap();
        // The template does not change before the draft is saved: it still starts Spaces as it was.
        let mid = start(&mut m, &t, "Meanwhile").id;
        assert_eq!(read(&m, &mid, 1), 0x11);
        assert!(!m.space(&mid).unwrap().apps.contains(&"gimp".to_string()));

        assert_eq!(save(&mut m, &draft), t, "the same template");
        assert!(m.drafts().is_empty());
        for id in [&old, &mid] {
            let r = m.space(id).unwrap();
            assert!(r.apps.contains(&"gimp".to_string()), "the new tool is on");
        }
        assert!(!m.space(&old).unwrap().apps.contains(&"foot".to_string()));
        assert_eq!(read(&m, &old, 1), 0x11, "its data is its own");
        assert_eq!(read(&m, &old, 2), 0x44);
        let new = start(&mut m, &t, "New").id;
        assert_eq!(read(&m, &new, 1), 0x55);
        assert_eq!(files(&m, "templates/data").len(), 2, "one more for Undo");

        // An update keeps the data, and *Undo* of it takes back only the update.
        let mut b = built_kits(&m, &t, 11, &["dev"], dev_apps());
        b.recipe_push("gimp");
        m.commit_build(b).unwrap();
        let after = start(&mut m, &t, "After an update").id;
        // A tool that is added to the template itself reaches its Spaces as well, and the data
        // stays as it is.
        let mut apps = dev_apps();
        apps.push(app("gimp", "gimp"));
        apps.push(app("vlc", "vlc"));
        let mut b = built_kits(&m, &t, 12, &["dev"], apps);
        b.recipe_push("gimp");
        b.recipe_push("vlc");
        m.commit_build(b).unwrap();
        for id in [&old, &after] {
            assert!(m.space(id).unwrap().apps.contains(&"vlc".to_string()));
        }
        assert_eq!(read(&m, &old, 2), 0x44);
        assert_eq!(read(&m, &after, 1), 0x55);
        assert_eq!(
            files(&m, "templates/data").len(),
            1,
            "Undo no longer needs it"
        );

        let (draft, set_up) = change(&mut m, &t);
        write(&m, &set_up, 1, 0x66);
        save(&mut m, &draft);
        m.undo(&t).unwrap();
        let undone = start(&mut m, &t, "Undone").id;
        assert_eq!(read(&m, &undone, 1), 0x55);
        assert_eq!(files(&m, "templates/data").len(), 1);
    }

    /// If the record that names new data is written but a later one is not, the data and the
    /// template stay.
    #[test]
    fn data_a_saved_template_names_is_not_deleted_by_a_later_failure() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let t = dev(&mut m);
        start(&mut m, &t, "Old");
        let (draft, set_up) = change(&mut m, &t);
        write(&m, &set_up, 1, 0x55);
        let job = m.prepare_save(&draft).unwrap();
        crate::testkit::can_write(dir.path(), "spaces.json", false);
        let made = m.finish_copy(job.run());
        crate::testkit::can_write(dir.path(), "spaces.json", true);
        assert!(matches!(made, Ok(Made::Template { id, .. }) if id == t));
        drop(m);
        let mut m = manager(dir.path());
        assert!(!m.template(&t).unwrap().lost);
        let new = start(&mut m, &t, "New").id;
        assert_eq!(read(&m, &new, 1), 0x55);
    }

    /// A template is saved from a home that has grown and holds zeros which were written over data. It can
    /// be used and changed like any other.
    #[test]
    fn a_template_keeps_zeros_from_a_home_that_grew() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let (draft, set_up) = m.begin_set_up("Zeros", "empty").unwrap();
        m.commit_build(built(&m, &draft, 3, &[], vec![], Change::Build))
            .unwrap();
        let mut d = home(&m, &set_up);
        let base = d.sectors();
        d.grow(base + 1000, crate::disk::HOME_ROOM).unwrap();
        for n in base + 5..base + 10 {
            d.write_sector(n, &[7; SECTOR]).unwrap();
        }
        d.write_sector(base + 7, &[0; SECTOR]).unwrap();
        d.sync().unwrap();
        drop(d);
        let t = save(&mut m, &draft);
        let id = start(&mut m, &t, "First").id;
        assert_eq!((read(&m, &id, base + 6), read(&m, &id, base + 7)), (7, 0));
        let (_, changing) = change(&mut m, &t);
        assert_eq!(read(&m, &changing, base + 8), 7);
        assert!(!m.template(&t).unwrap().lost);
    }

    /// Changes the data on the disk, and then puts another template's in its place. Neither is
    /// used.
    #[test]
    fn data_that_is_not_what_was_saved_starts_nothing_until_it_is_set_up_again() {
        use std::io::{Read, Seek, SeekFrom, Write};
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let t = dev(&mut m);
        let kept = start(&mut m, &t, "Kept").id;
        let data = m.template(&t).unwrap().current.data.clone().unwrap();
        // Change one byte of a written sector on the disk (after the header and the bitmap).
        let path = m.data_path(&data.id);
        let mut f = file_rw(&path, false).unwrap();
        let at = 3 * SECTOR as u64;
        let mut b = [0u8; 1];
        f.seek(SeekFrom::Start(at)).unwrap();
        f.read_exact(&mut b).unwrap();
        f.seek(SeekFrom::Start(at)).unwrap();
        f.write_all(&[b[0] ^ 1]).unwrap();
        drop(f);
        let job = m.prepare_from(&t, from("Bad"), None).unwrap();
        let out = m.finish_copy(job.run());
        assert!(matches!(out, Err(EngineError::DataChanged(_))), "{out:?}");
        assert_eq!(m.spaces().count(), 1);
        assert!(!files(&m, "volumes").iter().any(|f| f.starts_with("bad")));
        assert!(!files(&m, "keys").iter().any(|f| f.starts_with("bad")));
        let lost = |m: &SpaceManager| m.templates().iter().find(|i| i.id == t).unwrap().lost;
        assert!(lost(&m));
        assert!(m.prepare_from(&t, from("Again"), None).is_err());
        assert_eq!(
            read(&m, &kept, 1),
            0x11,
            "Spaces already made are as they were"
        );
        // Set up again, it has its tools and nothing in it.
        let Changing::Ready { draft, space } = m.prepare_change(&t, None).unwrap() else {
            panic!("nothing to copy")
        };
        assert_eq!(read(&m, &space, 1), 0);
        assert_eq!(m.space(&space).unwrap().kits, ["dev"]);
        write(&m, &space, 1, 0x77);
        save(&mut m, &draft);
        assert!(!lost(&m));
        let again = start(&mut m, &t, "Again").id;
        assert_eq!(read(&m, &again, 1), 0x77);

        // Another template's data in its place is refused, because its key does not open that.
        let (draft, _) = m.begin_set_up("Other", "empty").unwrap();
        m.commit_build(built(&m, &draft, 3, &[], vec![], Change::Build))
            .unwrap();
        let other = save(&mut m, &draft);
        let id = |m: &SpaceManager, t: &str| {
            let v = &m.template(t).unwrap().current;
            v.data.clone().unwrap().id
        };
        fs::copy(m.data_path(&id(&m, &other)), m.data_path(&id(&m, &t))).unwrap();
        assert!(matches!(
            m.prepare_from(&t, from("Swapped"), None),
            Err(EngineError::DataChanged(_))
        ));
    }

    /// A copy that is stopped, or that the disk has no room for, leaves no file, no key and no name
    /// taken.
    #[test]
    fn a_stopped_copy_or_no_room_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let t = dev(&mut m);
        let before = (files(&m, "volumes"), files(&m, "keys"));
        let job = m.prepare_from(&t, from("Stopped"), None).unwrap();
        // The new Space's name is taken while the copy is made.
        assert!(matches!(
            m.prepare_from(&t, from("stopped"), None),
            Err(EngineError::SpaceNameTaken(_))
        ));
        job.cancel().store(true, SeqCst);
        let out = m.finish_copy(job.run());
        assert!(matches!(out, Err(EngineError::Stopped(_))));
        assert_eq!((files(&m, "volumes"), files(&m, "keys")), before);
        start(&mut m, &t, "Stopped");
        // Without enough room, the error says how much is needed, and nothing is made.
        let before = (files(&m, "volumes"), files(&m, "keys"));
        let room = std::mem::replace(&mut m.copy_room, 1 << 60);
        assert!(matches!(
            m.prepare_from(&t, from("Full"), None),
            Err(EngineError::NoRoom { need_mb, .. }) if need_mb > 1 << 39
        ));
        assert_eq!((files(&m, "volumes"), files(&m, "keys")), before);
        m.copy_room = room;
        assert!(
            m.prepare_from(&t, from(""), None).is_err(),
            "it needs a name"
        );
        assert!(matches!(
            m.prepare_from(
                &t,
                NewFrom {
                    project: Some("a/b;c".into()),
                    ..from("P")
                },
                None
            ),
            Err(EngineError::NotAProject(_))
        ));
    }

    #[test]
    fn a_quit_in_the_middle_leaves_no_half_made_space_and_keeps_the_set_up() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let t = dev(&mut m);
        let (draft, set_up) = change(&mut m, &t);
        write(&m, &set_up, 7, 0x70);
        // After a kill, the half-made files are there and nothing was recorded.
        let job = m.prepare_from(&t, from("Half"), None).unwrap();
        let save_job = m.prepare_save(&draft).unwrap();
        assert!(
            matches!(m.start(&set_up), Err(EngineError::Copying(_))),
            "closed while it is read"
        );
        std::mem::forget(job);
        std::mem::forget(save_job);
        drop(m);
        let mut m = manager(dir.path());
        assert!(m.spaces().all(|r| r.name != "Half"));
        for sub in ["volumes", "templates/data"] {
            assert!(!files(&m, sub).iter().any(|f| f.ends_with(PART)), "{sub}");
        }
        assert_eq!(m.drafts().len(), 1, "being set up still");
        assert_eq!(read(&m, &set_up, 7), 0x70);
        // After it is thrown away, the set-up and what it held are gone, and the template is as it
        // was.
        m.throw_away_set_up(&draft).unwrap();
        assert!(m.drafts().is_empty() && m.set_ups().count() == 0);
        assert!(!m.top_path(&set_up).exists() && !m.key_path(&set_up).exists());
        assert_eq!(m.spaces().count(), 0);
        let s = start(&mut m, &t, "Half").id;
        assert_eq!((read(&m, &s, 1), read(&m, &s, 7)), (0x11, 0));
    }

    /// A Space's files can become a template's data, but not those of a Space that exists to keep
    /// things in.
    #[test]
    fn a_space_becomes_a_template_unless_it_must_keep_things_in() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        m.prepare_build("developer", BuildRequest::default())
            .unwrap();
        let packages = ["foot", "geany", "firefox", "github-cli"];
        // GitHub's tool is used in the terminal, so it has no app.
        let apps = ["foot", "geany", "firefox"].map(|p| app(p, p)).to_vec();
        m.commit_build(built(&m, "developer", 1, &packages, apps, Change::Build))
            .unwrap();
        let code = m
            .create_on(Kind::Coding, Some("Code"), "developer")
            .unwrap()
            .id;
        m.set_app(&code, "geany", false).unwrap();
        write(&m, &code, 3, 0x30);
        m.start(&code).unwrap();
        assert!(matches!(
            m.prepare_save_space(&code, "Mine"),
            Err(EngineError::Running(_))
        ));
        m.lock(&code).unwrap();
        let job = m.prepare_save_space(&code, "Mine").unwrap();
        let Made::Template { id, trim } = m.finish_copy(job.run()).unwrap() else {
            panic!()
        };
        assert_eq!(trim, ["geany"], "what is off in it is taken out");
        let topic = start(&mut m, &id, "Topic");
        assert_eq!(read(&m, &topic.id, 3), 0x30);
        assert_eq!(read(&m, &code, 3), 0x30, "the Space is as it was");

        // Another Space with the same apps gets only the tools, never the files.
        let kit = kits::get("dev").unwrap();
        assert!(kit.own_template);
        let (own, _) = m.prepare_kit(&topic.id, "dev").unwrap();
        assert_ne!(own, id, "a kit never changes a template its owner set up");
        assert!(m.template(&own).unwrap().current.data.is_none());
        // No Space starts without the data by another way.
        assert!(m.create_on(Kind::Work, Some("Around"), &id).is_err());

        for (kind, why) in [
            (Kind::Vault, NotATemplate::Airgapped),
            (Kind::Incognito, NotATemplate::Forgets),
        ] {
            let r = m.create(kind, None).unwrap().id;
            assert_eq!(m.not_a_template(&r).unwrap(), Some(why));
            assert!(m.prepare_save_space(&r, "No").is_err());
        }
    }

    /// The data is deleted only with the last template that uses it, and a Space started from it
    /// keeps its own copy.
    #[test]
    fn a_duplicate_shares_the_data_and_deleting_one_keeps_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let t = dev(&mut m);
        let copy = m.duplicate(&t, "Copy").unwrap();
        let s = start(&mut m, &t, "From the first").id;
        m.delete_template(&t, "everyday").unwrap();
        assert_eq!(m.space(&s).unwrap().template.as_deref(), Some("everyday"));
        let c = start(&mut m, &copy, "From the copy").id;
        assert_eq!(read(&m, &c, 1), 0x11);
        // An existing Space that is moved to this template gets only the tools.
        let w = m
            .create_on(Kind::Work, Some("Work"), "everyday")
            .unwrap()
            .id;
        m.set_space_template(&w, &copy).unwrap();
        assert_eq!(read(&m, &w, 1), 0);
        m.delete_template(&copy, "everyday").unwrap();
        assert!(files(&m, "templates/data").is_empty());
        assert!(!files(&m, "keys").iter().any(|f| f.starts_with(DATA_ID)));
        assert_eq!(read(&m, &c, 1), 0x11);
    }

    /// Without Touch ID, the master password or the recovery key opens a template's data.
    #[test]
    fn the_master_password_starts_a_space_from_a_template_too() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let t = dev(&mut m);
        let pass = "seven quiet otters drink tea";
        let recovery = m
            .set_up_keyring_with(
                pass,
                sealedoff_keyring::KdfParams {
                    memory_kib: 1024,
                    iterations: 1,
                    parallelism: 1,
                },
            )
            .unwrap();
        // Data saved before the master password was set up is covered the next time it opens.
        let with = |m: &mut SpaceManager, n: &str, s| m.prepare_from(&t, from(n), Some(s)).err();
        assert!(matches!(
            with(&mut m, "Early", Secret::MasterPassword(pass)),
            Some(EngineError::NoFallback(_))
        ));
        start(&mut m, &t, "By Touch ID");
        assert!(with(&mut m, "Wrong", Secret::MasterPassword("nope nope nope")).is_some());
        assert!(with(&mut m, "One", Secret::MasterPassword(pass)).is_none());
        assert!(with(&mut m, "Two", Secret::Recovery(&recovery)).is_none());
    }

    #[test]
    fn records_from_before_read_as_they_did_and_untrusted_ones_start_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let old = m.duplicate("everyday", "Old").unwrap();
        let text = crate::testkit::text_of(m.dir(), "templates/templates.json");
        for word in ["\"data\"", "\"draft\"", "\"lost\""] {
            assert!(!text.contains(word), "{word} only where there is one");
        }
        assert!(!m.templates().iter().any(|t| t.id == old && t.has_data));
        let t = dev(&mut m);
        drop(m);
        let path = dir.path().join("templates/templates.json");
        let forged =
            crate::testkit::text_of(dir.path(), "templates/templates.json").replace("Old", "Odd");
        fs::write(&path, forged).unwrap();
        let mut m = manager(dir.path());
        assert!(m.templates().iter().find(|i| i.id == t).unwrap().lost);
        assert!(m.prepare_from(&t, from("X"), None).is_err());
    }
}
