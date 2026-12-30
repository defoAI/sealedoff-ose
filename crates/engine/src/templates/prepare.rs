// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Works out what a build has to do, and packs everything it needs into a [`BuildJob`].
//!
//! This happens while the engine's lock is held, so that the build itself can run without it. A
//! build either starts from the signed base and installs everything, or starts from the current
//! version and applies only the difference.
//!
//! How it works:
//! 1. The request is checked, and kits are told apart from packages.
//! 2. What the template should hold is compared with what it holds: that gives the packages to add
//!    and remove.
//! 3. The kits' files and downloads are collected, with the hosts they come from, and the languages
//!    its Spaces need.
//! 4. It is decided whether the build writes a version in any case or only if a package changes.
//!
//! Where it fits:
//! - Called by the app when a job starts (`crates/host/src/jobs.rs`). `build.rs` runs the job,
//!   and what kits hold is in `kits.rs`.

use super::{
    build_steps, is_appliance_template, sorted, stock, with_companions, BuildJob, BuildRequest,
    Change, Template, TRANSLATIONS,
};
use crate::{hex, kits, EngineError, SpaceManager};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs;

/// Returns one digest over the kits' files and downloads of a build, by which a later build sees
/// whether they changed.
pub(crate) fn kit_digest(
    write: &[sealedoff_protocol::KitFile],
    fetch: &[sealedoff_protocol::KitFetch],
) -> String {
    let mut h = Sha256::new();
    for f in write {
        h.update((f.path.len() as u64).to_le_bytes());
        h.update(f.path.as_bytes());
        h.update(f.mode.to_le_bytes());
        h.update((f.data.len() as u64).to_le_bytes());
        h.update(&f.data);
    }
    for f in fetch {
        for part in [&f.name, &f.url, &f.sha256] {
            h.update((part.len() as u64).to_le_bytes());
            h.update(part.as_bytes());
        }
        h.update(f.size.to_le_bytes());
    }
    hex(&h.finalize())
}

/// Returns a short form of a template's id for the name of a socket, because paths of Unix sockets
/// must be short.
pub(crate) fn short(id: &str) -> String {
    let h = hex(&Sha256::digest(id.as_bytes()));
    format!("{}-{}", id.chars().take(12).collect::<String>(), &h[..6])
}

/// Moves kits out of the request's packages, and checks everything it names. A kit is listed on the
/// screen as a package of its own (`kit-<id>`), so installing or removing that means adding or
/// taking out the kit.
fn with_its_kits(req: &mut BuildRequest) -> Result<(), EngineError> {
    for (list, kits) in [
        (&mut req.add, &mut req.add_kits),
        (&mut req.remove, &mut req.remove_kits),
    ] {
        list.retain(|p| match kits::kit_of_package(p) {
            Some(k) => {
                kits.push(k.id.to_string());
                false
            }
            None => true,
        });
    }
    for p in req.add.iter().chain(&req.remove) {
        if !sealedoff_protocol::package_ok(p) {
            return Err(EngineError::NotAPackage(p.clone()));
        }
    }
    for k in req.add_kits.iter().chain(&req.remove_kits) {
        if kits::get(k).is_none() {
            return Err(EngineError::NotAKit(k.clone()));
        }
    }
    Ok(())
}

/// What a template is to hold after the build: its own packages, and its kits.
struct Wanted {
    packages: Vec<String>,
    kits: Vec<String>,
}

impl Wanted {
    /// Returns what template `t` holds after the change `req`.
    fn of(t: &Template, req: &BuildRequest) -> Self {
        let after = |have: &[String], out: &[String], put_in: &[String]| {
            let mut all: Vec<String> = have.iter().filter(|x| !out.contains(x)).cloned().collect();
            for x in put_in {
                if !all.contains(x) {
                    all.push(x.clone());
                }
            }
            all
        };
        Wanted {
            packages: after(&t.recipe, &req.remove, &req.add),
            kits: after(&t.kits, &req.remove_kits, &req.add_kits),
        }
    }
}

/// Returns the packages to ask apk for: the template's own and its kits', each once.
fn packages_with(own: &[String], kits: &[String]) -> Vec<String> {
    let mut all = own.to_vec();
    for p in kits::packages(kits) {
        let name = kits::package_name(&p);
        if !all.iter().any(|a| kits::package_name(a) == name) {
            all.push(p);
        }
    }
    with_companions(all)
}

/// Returns what the screen calls the change that `req` asks for.
fn change_of(req: &BuildRequest) -> Change {
    if req.from_base {
        Change::Reset
    } else if !req.add.is_empty() || !req.add_kits.is_empty() {
        Change::Install
    } else if !req.remove.is_empty() || !req.remove_kits.is_empty() {
        Change::Remove
    } else if req.upgrade {
        Change::Update
    } else {
        Change::Build
    }
}

/// What a build brings from outside Alpine, for its kits and for the files its stock template
/// downloads: files to write and to remove, downloads to fetch and to remove.
struct KitParts {
    /// Files to write before the packages are installed.
    write: Vec<sealedoff_protocol::KitFile>,
    /// Paths of files to remove after the packages.
    remove: Vec<String>,
    /// Downloads to fetch.
    fetch: Vec<sealedoff_protocol::KitFetch>,
    /// Names of downloads to remove.
    unfetch: Vec<String>,
    /// The hosts all of it comes from.
    hosts: Vec<String>,
}

impl KitParts {
    /// Returns the parts for template `t`, which is to hold `kits`.
    fn of(t: &Template, kits: &[String]) -> Self {
        // A kit's files are written at every build, so that a template never holds an old copy. The
        // files of kits that were taken out are removed.
        let kit_write: Vec<_> = kits
            .iter()
            .filter_map(|k| kits::get(k))
            .flat_map(|k| k.files())
            .collect();
        let kept: BTreeSet<String> = kit_write.iter().map(|f| f.path.clone()).collect();
        let mut kit_remove: Vec<String> = t
            .current
            .kits
            .iter()
            .chain(&t.kits)
            .filter(|k| !kits.contains(k))
            .filter_map(|k| kits::get(k))
            .flat_map(|k| k.paths())
            .filter(|p| !kept.contains(p))
            .collect();
        kit_remove.sort();
        kit_remove.dedup();
        // The downloads of the kits and of the stock template itself, with the hosts they come
        // from.
        let own_fetch = stock(&t.id).map(|s| s.fetch).unwrap_or_default();
        let kit_fetch: Vec<_> = kits::fetches(kits)
            .into_iter()
            .chain(own_fetch.iter().copied())
            .map(|f| f.message())
            .collect();
        let mut hosts = kits::hosts(kits);
        hosts.extend(
            own_fetch
                .iter()
                .flat_map(|f| f.hosts.iter().map(|h| h.to_string())),
        );
        hosts.sort();
        hosts.dedup();
        // Downloads that only a kit taken out needed are removed.
        let had: Vec<String> = t.current.kits.iter().chain(&t.kits).cloned().collect();
        let mut kit_unfetch: Vec<String> = kits::fetches(&had)
            .into_iter()
            .filter(|f| !kit_fetch.iter().any(|k| k.name == f.name))
            .map(|f| f.name.to_string())
            .collect();
        kit_unfetch.sort();
        kit_unfetch.dedup();
        KitParts {
            write: kit_write,
            remove: kit_remove,
            fetch: kit_fetch,
            unfetch: kit_unfetch,
            hosts,
        }
    }
}

impl SpaceManager {
    /// Returns the request for a build that resets a stock template to its stock apps, from the
    /// signed base.
    pub fn reset_request(&self, id: &str) -> Result<BuildRequest, EngineError> {
        let t = self.template(id)?;
        let s = stock(&t.id)
            .filter(|_| t.stock)
            .ok_or_else(|| EngineError::NotStock(id.into()))?;
        let target: Vec<String> = s.packages.iter().map(|p| p.to_string()).collect();
        Ok(BuildRequest {
            add: target
                .iter()
                .filter(|p| !t.recipe.contains(p))
                .cloned()
                .collect(),
            remove: t
                .recipe
                .iter()
                .filter(|p| !target.contains(p))
                .cloned()
                .collect(),
            from_base: true,
            // After a reset the template holds no kit.
            remove_kits: t.kits.clone(),
            ..Default::default()
        })
    }

    /// Prepares a build of template `id`, and marks it as being built. [`BuildJob::run`] then runs
    /// without the engine's lock. Fails if the template is being built already, if the request
    /// names something that can't be installed, or if the disk has too little room.
    pub fn prepare_build(
        &mut self,
        id: &str,
        mut req: BuildRequest,
    ) -> Result<BuildJob, EngineError> {
        self.require_terms()?;
        if self.building.contains(id) {
            return Err(EngineError::Building(id.into()));
        }
        // Check the request, the boot files and the room on the disk before anything is worked out.
        with_its_kits(&mut req)?;
        self.verify_boot_files()?;
        fs::create_dir_all(self.images_dir())?;
        if let Some(free) = crate::free_bytes(&self.images_dir()) {
            if free < self.build_room {
                return Err(EngineError::DiskFull {
                    free_mb: free >> 20,
                    need_mb: self.build_room >> 20,
                });
            }
        }
        // Compare what the template should hold with what it holds. Packages are compared by name,
        // because a kit's package also carries a tag.
        let signed = self.signed();
        let t = self.template(id)?.clone();
        let wanted = Wanted::of(&t, &req);
        let want = packages_with(&wanted.packages, &wanted.kits);
        let have = packages_with(&t.current.packages, &t.current.kits);
        let named = |v: &[String], p: &str| v.iter().any(|x| kits::package_name(x) == p);
        // Start from the signed base if that is new, if nothing is built yet, or for a reset.
        // Otherwise apply only the difference to the current version.
        let from_base = req.from_base || t.current.parent != signed || t.current.image.is_none();
        let (start, start_table, start_sha, add, remove) = if from_base {
            let table = self.base_image()?.table();
            (
                self.base.image.clone(),
                table,
                signed.clone(),
                want.clone(),
                Vec::new(),
            )
        } else {
            let table = self.template_base(id)?.table();
            let add: Vec<String> = want
                .iter()
                .filter(|p| !named(&have, kits::package_name(p)))
                .cloned()
                .collect();
            // Packages are removed by name, without a tag. A package that a kit still needs stays.
            let remove: Vec<String> = have
                .iter()
                .map(|p| kits::package_name(p).to_string())
                .filter(|p| !named(&want, p))
                .collect();
            (
                self.version_path(&t.current),
                table,
                t.current.sha256.clone(),
                add,
                remove,
            )
        };
        let kits = KitParts::of(&t, &wanted.kits);
        let mut hosts = kits.hosts.clone();
        // Translations are fetched whenever a build goes online anyway, but they never make a build
        // go online that would not: taking an app out works without the internet. An image without
        // apps needs none.
        let online = !add.is_empty() || req.upgrade;
        let languages =
            ((req.languages || online) && !want.is_empty() && !is_appliance_template(id))
                .then(|| self.languages_for(id));
        if languages.as_ref().is_some_and(|l| !l.is_empty()) {
            hosts.extend(TRANSLATIONS.iter().map(|h| h.to_string()));
        }
        let for_languages = req.languages && add.is_empty() && remove.is_empty() && !from_base;
        let languages_kept = t.current.languages.clone().filter(|_| !from_base);
        // A new version of SealedOff can bring new files for the same kits. In a version of the
        // template without a recorded digest, the files count as changed.
        let kit_digest = kit_digest(&kits.write, &kits.fetch);
        let kit_files_changed = match &t.current.kit_files {
            Some(had) => *had != kit_digest,
            None => !kits.write.is_empty() || !kits.fetch.is_empty(),
        };
        let kits_changed =
            sorted(&wanted.kits) != sorted(&t.current.kits) || req.upgrade && kit_files_changed;
        // An update writes a version only when its builder says that a package changed (UP-17). A
        // build from the base installs everything anew, so it always gives a version.
        let always_write = from_base && (!want.is_empty() || req.upgrade)
            || t.current.parent != signed
            || kits_changed
            || req.languages && languages.is_some();
        // Everything is known. Pack it into the job.
        let change = change_of(&req);
        let steps = build_steps(
            &add,
            &remove,
            req.upgrade,
            languages.is_some(),
            always_write || req.upgrade,
        );
        let job = BuildJob {
            template: id.to_string(),
            hypervisor: self.hypervisor.clone(),
            kernel: self.base.kernel.clone(),
            initramfs: self.base.initramfs.clone(),
            start,
            start_table,
            start_sha,
            parent: signed,
            images: self.images_dir(),
            nbd: self
                .run_dir
                .join(format!("{}-tpl-{}.nbd", self.socket_tag(), short(id))),
            log_name: format!("template-{}", short(id)),
            add,
            remove,
            // A build from the base fetches the newest packages anyway.
            upgrade: req.upgrade && !from_base,
            recipe: wanted.packages,
            change,
            always_write,
            without: req.without,
            kit_digest: Some(kit_digest),
            from_base,
            hosts,
            kits: wanted.kits,
            kit_write: kits.write,
            kit_remove: kits.remove,
            kit_fetch: kits.fetch,
            kit_unfetch: kits.unfetch,
            languages,
            for_languages,
            languages_kept,
            monitor: self.monitor.clone(),
            steps,
            control: crate::jobs::Control::new(|| true),
        };
        self.building.insert(id.to_string());
        Ok(job)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kinds::Kind;
    use crate::testkit::{app, built, manager};

    /// After an update of the app, a template waits for its build, and its Spaces keep their
    /// language meanwhile. Only a Space on an image from before there were languages is told
    /// nothing.
    #[test]
    fn a_space_keeps_its_language_while_its_template_waits_for_a_build() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        m.set_own_language("de", "AT", Some("Europe/Vienna"));
        let id = m.create_on(Kind::Work, None, "browser").unwrap().id;
        for (n, languages, told) in [(1, Some(vec!["de".to_string()]), true), (2, None, false)] {
            let firefox = vec![app("firefox", "firefox")];
            let mut b = built(&m, "browser", n, &["firefox"], firefox, Change::Build);
            b.parent = "an earlier image".into();
            b.languages = languages;
            m.commit_build(b).unwrap();
            assert!(m.template("browser").unwrap().needs_build_now(&m.signed()));
            m.start(&id).unwrap();
            assert_eq!(m.language_message(&id).is_some(), told);
            m.lock(&id).unwrap();
        }
    }

    /// Translations are fetched when a build goes online anyway, never by themselves, and fetching
    /// them changes nothing about what *Undo* goes back to.
    #[test]
    fn a_build_brings_the_translations_its_spaces_need() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        m.set_own_language("de", "AT", Some("Europe/Vienna"));
        let firefox = || vec![app("firefox", "firefox")];
        let id = m.create_on(Kind::Work, None, "browser").unwrap().id;
        let prepared = |m: &mut SpaceManager, req: BuildRequest| {
            let job = m.prepare_build("browser", req).unwrap();
            m.build_stopped("browser");
            job
        };
        let first = prepared(&mut m, BuildRequest::default());
        assert_eq!(first.languages, Some(vec!["de".to_string()]));
        assert!(!first.for_languages, "its first build is for its apps");
        assert!(first.reach().iter().any(|h| h == "releases.mozilla.org"));
        let mut b = built(&m, "browser", 1, &["firefox"], firefox(), Change::Build);
        b.languages = None;
        m.commit_build(b).unwrap();
        // A version without translations is not built again for that alone.
        let t = m.template("browser").unwrap();
        assert!(!t.needs_build_now(&m.signed()) && t.current.languages.is_none());
        assert!(m.templates_to_build().is_empty());

        let taken = prepared(
            &mut m,
            BuildRequest {
                remove: vec!["firefox".into()],
                add: vec![],
                ..Default::default()
            },
        );
        assert!(taken.languages.is_none() && taken.reach().is_empty());

        let update = prepared(
            &mut m,
            BuildRequest {
                upgrade: true,
                ..Default::default()
            },
        );
        assert_eq!(update.languages, Some(vec!["de".to_string()]));
        assert!(!update.for_languages);

        // After an install and then a new language, *Undo* still takes the app out.
        let two = vec![app("firefox", "firefox"), app("gimp", "gimp")];
        let b = built(
            &m,
            "browser",
            2,
            &["firefox", "gimp"],
            two.clone(),
            Change::Install,
        );
        m.commit_build(b).unwrap();
        m.set_language(&id, Some("ja")).unwrap();
        let asked = prepared(
            &mut m,
            BuildRequest {
                languages: true,
                ..Default::default()
            },
        );
        assert!(asked.for_languages && asked.always_write && asked.add.is_empty());
        let steps: Vec<_> = asked.steps().list().iter().map(|s| s.key).collect();
        assert_eq!(steps, ["start", "languages", "apps", "seal"]);
        let mut b = built(&m, "browser", 3, &["firefox", "gimp"], two, Change::Build);
        b.for_languages = true;
        let info = m.commit_build(b).unwrap();
        assert!(m.language_ready(&id));
        assert!(info.can_undo && info.change == Some(Change::Install));
        // A duplicate has the same translations.
        let copy = m.duplicate("browser", "Mine").unwrap();
        let of = |m: &SpaceManager, t: &str| m.template(t).unwrap().current.languages.clone();
        assert_eq!(of(&m, &copy), of(&m, "browser"));
        m.undo("browser").unwrap();
        assert!(!m.installed("browser", "gimp") && !m.language_ready(&id));

        // An appliance has no apps to translate.
        let job = m
            .prepare_build("tor-gateway", BuildRequest::default())
            .unwrap();
        assert!(job.languages.is_none());
        assert!(!job.reach().iter().any(|h| h.contains("mozilla")));
    }

    /// The digest changes when a kit's file changes, so new files in a new version of SealedOff are
    /// noticed.
    #[test]
    fn a_kits_files_are_told_apart_by_what_is_in_them() {
        let file = |data: &[u8]| sealedoff_protocol::KitFile {
            path: "/etc/apk/keys/kit.pub".into(),
            mode: 0o644,
            data: data.to_vec(),
        };
        assert_eq!(
            kit_digest(&[file(b"a")], &[]),
            kit_digest(&[file(b"a")], &[])
        );
        assert_ne!(
            kit_digest(&[file(b"a")], &[]),
            kit_digest(&[file(b"b")], &[])
        );
        assert_ne!(kit_digest(&[], &[]), kit_digest(&[file(b"")], &[]));
    }
}
