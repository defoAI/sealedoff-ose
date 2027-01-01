// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Reads and writes the templates' record, and looks after their images on disk.
//!
//! The record is sealed. If its seal does not hold, the versions it names may be somebody else's
//! images. So the recipes are kept, but every template goes back to the signed base until it is
//! built again.
//!
//! How it works:
//! 1. At start [`SpaceManager::load_templates`] reads the record, adds stock templates that are
//!    missing, and drops versions whose image is gone.
//! 2. Every change is saved with [`SpaceManager::save_templates_or`], which puts back the old state
//!    on an error.
//! 3. [`SpaceManager::collect_images`] deletes images that no version names any more.
//!
//! Where it fits:
//! - `load.rs` calls it at start; `manage.rs`, `commit.rs` and `data.rs` change templates and save
//!   them here. `start.rs` gets the image to boot from [`SpaceManager::template_base`].

use super::{State, Template, Version, APPLIANCE_STOCK, STOCK};
use crate::{hex, EngineError, SpaceManager};
use sealedoff_storage::BaseImage;
use std::collections::BTreeSet;
use std::fs::{self, File};
use std::path::PathBuf;

/// The templates' sealed record, as a path in the state folder.
pub(crate) const RECORD: &str = "templates/templates.json";

impl SpaceManager {
    /// Returns the folder of everything that belongs to templates, except the keys of their data.
    pub(crate) fn templates_dir(&self) -> PathBuf {
        self.dir.join("templates")
    }

    /// Returns the folder of the versions' images, each named after its hash.
    pub(crate) fn images_dir(&self) -> PathBuf {
        self.templates_dir().join("images")
    }

    /// Returns the signed base's hash.
    pub(crate) fn signed(&self) -> String {
        hex(&self.base.sha256)
    }

    /// Returns the signed base as a version, with nothing built on it yet.
    fn base_version(&self) -> Version {
        let signed = self.signed();
        Version {
            image: None,
            sha256: signed.clone(),
            parent: signed,
            apps: None,
            packages: Vec::new(),
            kits: Vec::new(),
            languages: None,
            at: 0,
            data: None,
            changed: Vec::new(),
            only_apps_since: Vec::new(),
            ran: false,
            kit_files: None,
        }
    }

    /// Returns a template with nothing chosen or built yet, on the signed base.
    fn on_the_base(&self, id: &str) -> Template {
        Template {
            id: id.into(),
            name: None,
            stock: false,
            from: None,
            recipe: Vec::new(),
            kits: Vec::new(),
            current: self.base_version(),
            previous: None,
            change: None,
            updated_at: None,
            failed: None,
            failed_code: None,
            symbol: None,
            color: None,
            draft: None,
            lost: false,
            held: None,
            asks: None,
            may_go: Vec::new(),
        }
    }

    /// Reads what can be read of a record that this version can't read whole. A template that can
    /// be read is as it was. Of any other, what the user chose is kept, on the signed base until it
    /// is built again.
    fn what_can_be_read(&self, record: &[u8]) -> State {
        // Reads one field, or takes its default.
        fn part<T: serde::de::DeserializeOwned + Default>(v: &serde_json::Value, key: &str) -> T {
            serde_json::from_value(v[key].clone()).unwrap_or_default()
        }
        let record: serde_json::Value = serde_json::from_slice(record).unwrap_or_default();
        // Take each template by itself, so that one that can't be read does not cost the others.
        let templates = record["templates"].as_object().into_iter().flatten();
        State {
            templates: templates
                .map(|(id, v)| {
                    let t = serde_json::from_value(v.clone()).unwrap_or_else(|_| Template {
                        name: part(v, "name"),
                        stock: part(v, "stock"),
                        from: part(v, "from"),
                        recipe: part(v, "recipe"),
                        kits: part(v, "kits"),
                        symbol: part(v, "symbol"),
                        color: part(v, "color"),
                        draft: part(v, "draft"),
                        // Which data the template held can't be told any more, so it counts as
                        // lost.
                        lost: part(v, "lost") || !v["current"]["data"].is_null(),
                        ..self.on_the_base(id)
                    });
                    (id.clone(), t)
                })
                .collect(),
            catalog_at: part(&record, "catalog_at"),
        }
    }

    /// Loads the templates at start, and adds any stock template that is missing.
    pub(crate) fn load_templates(&mut self) -> Result<(), EngineError> {
        let (bytes, trusted) = match self.root.read(RECORD) {
            crate::sealed::Record::Missing => (None, true),
            crate::sealed::Record::Trusted(b) => (Some(b), true),
            crate::sealed::Record::Untrusted(b) => (b, false),
        };
        // A record that can't be read whole is kept aside, and what can be read of it is used.
        let mut changed = false;
        let mut state = match bytes.as_deref().map(serde_json::from_slice::<State>) {
            Some(Ok(s)) => s,
            None => State::default(),
            Some(Err(e)) => {
                if trusted {
                    crate::set_aside(&self.dir, RECORD, &e)?;
                    self.unreadable.push(crate::UNREADABLE_TEMPLATES);
                }
                changed = true;
                self.what_can_be_read(&bytes.unwrap_or_default())
            }
        };
        if !trusted {
            self.distrusted.push("templates");
            // The images and hashes that it names may be somebody else's. The recipes, with names
            // and apps, are kept, and every template boots the signed base until it is built again.
            for t in state.templates.values_mut() {
                // Its data can't be told from somebody else's either.
                t.lost |= t.current.data.is_some();
                t.current = self.base_version();
                t.previous = None;
            }
            changed = true;
        }
        // An earlier version of SealedOff kept its one template in the folder `systems`. That
        // record was never sealed, so its image can't be trusted and is never used. The folder is
        // deleted; if that fails, only room is lost.
        let _ = fs::remove_dir_all(self.dir.join("systems"));
        // The template of the developer's VPN test server is not for users.
        #[cfg(not(feature = "dev-hooks"))]
        if state
            .templates
            .remove(crate::appliances::VPN_TEST_TEMPLATE)
            .is_some()
        {
            changed = true;
        }
        // Add the stock templates that this version brings and the record does not have.
        for s in STOCK.iter().chain(APPLIANCE_STOCK) {
            if !state.templates.contains_key(s.id) {
                let t = Template {
                    stock: true,
                    recipe: s.packages.iter().map(|p| p.to_string()).collect(),
                    ..self.on_the_base(s.id)
                };
                state.templates.insert(s.id.into(), t);
                changed = true;
            }
        }
        // A record that can't be read or trusted must not keep the user out of a Space. A Space
        // whose template is not in it opens on the signed base, without apps until they are added.
        if !trusted || self.unreadable.contains(&crate::UNREADABLE_TEMPLATES) {
            for id in self.spaces.values().filter_map(|r| r.template.as_ref()) {
                if !state.templates.contains_key(id) {
                    let t = Template {
                        name: Some(id.clone()),
                        ..self.on_the_base(id)
                    };
                    state.templates.insert(id.clone(), t);
                    changed = true;
                }
            }
        }
        // A version whose image is gone (deleted by hand) falls back to the base, and the next
        // build makes it again.
        let images = self.images_dir();
        for t in state.templates.values_mut() {
            if t.current
                .image
                .as_ref()
                .is_some_and(|f| !images.join(f).exists())
            {
                let data = t.current.data.take();
                t.current = self.base_version();
                t.current.data = data;
                t.previous = None;
                changed = true;
            }
            // The version for *Undo* needs its image too.
            if t.previous
                .as_ref()
                .is_some_and(|v| v.image.as_ref().is_some_and(|f| !images.join(f).exists()))
            {
                t.previous = None;
                changed = true;
            }
        }
        self.templates = state;
        if changed {
            self.write_back("templates", Self::save_templates);
        }
        Ok(())
    }

    /// Writes the templates' record, sealed.
    pub(crate) fn save_templates(&self) -> Result<(), EngineError> {
        self.root
            .write(RECORD, &serde_json::to_vec_pretty(&self.templates)?)?;
        Ok(())
    }

    /// Writes the templates' record. If that fails, all templates go back to `before`.
    pub(crate) fn save_templates_or(&mut self, before: State) -> Result<(), EngineError> {
        let saved = self.save_templates();
        if saved.is_err() {
            self.templates = before;
        }
        saved
    }

    /// Returns the path of the image that version `v` boots.
    pub(crate) fn version_path(&self, v: &Version) -> PathBuf {
        match &v.image {
            None => self.base.image.clone(),
            Some(f) => self.images_dir().join(f),
        }
    }

    /// Returns every template's current image, if it has one of its own: the template's id, the
    /// file and its hash.
    pub(crate) fn template_images(&self) -> Vec<(String, PathBuf, String)> {
        self.templates
            .templates
            .iter()
            .filter(|(_, t)| t.current.image.is_some())
            .map(|(id, t)| {
                (
                    id.clone(),
                    self.version_path(&t.current),
                    t.current.sha256.clone(),
                )
            })
            .collect()
    }

    /// Returns the hash of `v`, a version of template `id`. Fails if the record's hash is damaged.
    fn version_sha(id: &str, v: &Version) -> Result<[u8; 32], EngineError> {
        crate::sha256_of_hex(&v.sha256).ok_or_else(|| EngineError::VersionDamaged(id.into()))
    }

    /// Opens the template's current image, checked against its recorded hash. The whole file is
    /// hashed only when it has changed since the last check.
    pub(crate) fn template_base(&self, id: &str) -> Result<BaseImage<File>, EngineError> {
        let v = &self.template(id)?.current;
        self.verified_base(&self.version_path(v), &Self::version_sha(id, v)?)
    }

    /// Opens the version that a paused Space runs on: the image `image` with the hash `sha`, or the
    /// signed base if that still has this hash.
    pub(crate) fn booted_base(
        &self,
        sha: &str,
        image: Option<&str>,
    ) -> Result<BaseImage<File>, EngineError> {
        let v = Version {
            sha256: sha.into(),
            image: image.map(Into::into),
            ..self.base_version()
        };
        if v.image.is_none() && sha != self.base_version().sha256 {
            return Err(EngineError::VersionDamaged(sha.into()));
        }
        self.verified_base(&self.version_path(&v), &Self::version_sha(sha, &v)?)
    }

    /// Deletes what a build or a fetch left behind when the app stopped in the middle: a throwaway
    /// layer or a half-written version, gigabytes each. This runs when the engine opens, before
    /// anything else can use the files.
    pub(crate) fn tidy_leftovers(&self) {
        let Ok(dir) = fs::read_dir(self.images_dir()) else {
            return;
        };
        for e in dir.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            let left = (n.starts_with("version-") && n.ends_with(".tmp"))
                || (n.starts_with("build-") && n.ends_with(".top"))
                || n == "catalog.top";
            if left {
                crate::remove_said(&e.path());
            }
        }
    }

    /// Deletes the images that no template's current or previous version names any more. A running
    /// Space keeps its open file until it stops.
    pub(crate) fn collect_images(&self) {
        self.collect_data();
        let used: BTreeSet<String> = self
            .templates
            .templates
            .values()
            .flat_map(|t| [Some(&t.current), t.previous.as_ref()])
            .flatten()
            .filter_map(|v| v.image.clone())
            .chain(self.paused_images())
            .collect();
        let Ok(dir) = fs::read_dir(self.images_dir()) else {
            return;
        };
        for e in dir.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.ends_with(".img") && !used.contains(&name) {
                crate::remove_said(&e.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::templates::Change;
    use crate::testkit::{built, manager};
    use sealedoff_policy::Level;
    use sha2::{Digest, Sha256};

    /// Half-written files of a build or a fetch are deleted when the engine opens; a finished image
    /// stays.
    #[test]
    fn what_a_stopped_build_left_is_tidied_when_the_engine_opens() {
        let dir = tempfile::tempdir().unwrap();
        let images = {
            let m = manager(dir.path());
            m.images_dir()
        };
        fs::create_dir_all(&images).unwrap();
        for n in [
            "version-94534.tmp",
            "build-everyday.top",
            "catalog.top",
            "keep.img",
        ] {
            fs::write(images.join(n), b"x").unwrap();
        }
        let _m = manager(dir.path());
        let left: Vec<String> = fs::read_dir(&images)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(left, ["keep.img"]);
    }

    /// The folder of an earlier version's template is deleted, and no template is made of it.
    #[test]
    fn an_unused_light_system_is_tidied_away() {
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path());
        let signed = m.signed();
        drop(m);
        let old = dir.path().join("systems/light");
        fs::create_dir_all(&old).unwrap();
        let v = serde_json::json!({ "current": { "image": null, "sha256": signed, "parent": signed,
            "apps": [{ "id": "dev.sealedoff.probe-client", "name": "Check app", "package": "sealedoff-base" }], "packages": [] } });
        fs::write(old.join("system.json"), serde_json::to_vec(&v).unwrap()).unwrap();
        fs::remove_file(dir.path().join("templates/templates.json")).unwrap();
        let m = manager(dir.path());
        assert!(m.templates().iter().all(|t| t.id != "light"));
        assert!(!dir.path().join("systems").exists());
    }

    /// A version that was changed in the record while SealedOff was not running (another image,
    /// with its matching hash) is not trusted: the template boots the signed base until it is built
    /// again. A version that the engine sealed itself is kept.
    #[test]
    fn a_template_version_rewritten_behind_the_engine_s_back_is_not_trusted() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let b = built(&m, "everyday", 2, &["firefox"], vec![], Change::Install);
        m.commit_build(b).unwrap();
        let mine = m.templates.templates["everyday"].current.clone();
        assert!(mine.image.is_some());
        drop(m);

        // Opened again with nothing changed, the version stays.
        let m = manager(dir.path());
        assert_eq!(m.templates.templates["everyday"].current, mine);
        drop(m);

        // An attacker's image and its hash written into the record.
        let evil = vec![6u8; 64 * 4096];
        let evil_sha = hex(&Sha256::digest(&evil));
        fs::write(dir.path().join("templates/images/evil.img"), &evil).unwrap();
        let path = dir.path().join("templates/templates.json");
        let mut v: serde_json::Value = serde_json::from_str(&crate::testkit::text_of(
            dir.path(),
            "templates/templates.json",
        ))
        .unwrap();
        v["templates"]["everyday"]["current"]["image"] = "evil.img".into();
        v["templates"]["everyday"]["current"]["sha256"] = evil_sha.into();
        fs::write(&path, serde_json::to_vec_pretty(&v).unwrap()).unwrap();

        let m = manager(dir.path());
        let now = &m.templates.templates["everyday"];
        assert_eq!(now.current.image, None, "back on the signed base");
        assert_eq!(now.current, m.base_version());
        assert!(
            now.recipe.contains(&"firefox".to_string()),
            "its recipe is kept"
        );
        drop(m);
        // What the engine made of it is sealed, so it stays after another restart.
        let m = manager(dir.path());
        assert_eq!(m.templates.templates["everyday"].current, m.base_version());
    }

    /// An image planted in an earlier version's folder, with a Space pointed at it, is never used.
    /// The planted record of the Space is untrusted too, so the Space comes up at its safest.
    #[test]
    fn a_planted_old_system_is_never_imported() {
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path());
        let signed = m.signed();
        drop(m);
        let old = dir.path().join("systems/light");
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("evil.img"), vec![1u8; 4096]).unwrap();
        let v = serde_json::json!({ "current": { "image": "evil.img", "sha256": "ab".repeat(32), "parent": signed,
            "apps": [{ "id": "firefox", "name": "Firefox", "package": "firefox" }], "packages": ["firefox"] } });
        fs::write(old.join("system.json"), serde_json::to_vec(&v).unwrap()).unwrap();
        fs::write(dir.path().join("spaces.json"), br##"{"work":{"id":"work","name":"Work","kind":"Work","level":"Relaxed","color":"#60A5FA","disposable":false,"apps":["firefox"],"system":"light","links_to_throwaway":true}}"##).unwrap();
        let mut m = manager(dir.path());
        assert!(
            m.templates().iter().all(|t| t.id != "light"),
            "never imported"
        );
        assert!(!m.images_dir().join("evil.img").exists());
        assert!(!dir.path().join("systems").exists(), "the old folder goes");
        let work = m.space("work").unwrap();
        let mut safest = Level::LockedDown.settings();
        safest.network = sealedoff_policy::Network::None;
        safest.sound = false;
        assert_eq!(
            work.settings(),
            safest,
            "an untrusted record is at its safest"
        );
        assert_eq!(work.internet, crate::appliances::Internet::Off);
        assert!(!work.links_to_throwaway);
        assert!(m.take_distrusted().contains(&"spaces"));
    }
}
