// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Clones a Space: makes another one like it, with everything in it or with its apps and settings
//! only.
//!
//! A clone is a Space of its own. It has its own disk under its own key, so nothing that happens in
//! one is seen in the other, and either can be deleted. It is never protected less than the Space it
//! was made from.
//!
//! How it works:
//! 1. [`like`] makes the clone's record from the Space's own. It names every field of a record, so a
//!    new field does not compile until somebody has decided whether a clone gets it.
//! 2. Without files, [`SpaceManager::clone_set_up`] makes the Space with an empty home.
//! 3. With files, [`SpaceManager::prepare_clone`] first makes a still copy of the Space's encrypted
//!    disk, or of the snapshot from its last stop. On APFS that takes no time and no room. The slow
//!    copy under the new key reads the still copy, so the Space can start again meanwhile, and no
//!    rule for snapshots can delete what is being read. [`SpaceManager::restart_cloning`] does this
//!    for a Space that runs.
//!
//! Where it fits:
//! - Called by the app (`crates/host/src/clone.rs`) and the CLI. The copying itself is in `copy.rs`.
//! - A copy is made of everything that was ever written to the disk, deleted files too. The user is
//!   told so before.

use super::copy::{Becomes, Done, Part};
use super::*;
use crate::appliances::{ApplianceKind, Internet};
use crate::microphone::Microphone;
use crate::snapshots::Snapshot;

/// Why a Space can't be cloned, or only without its files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NotCloned {
    /// A Mac Space is a whole Mac, which is not copied yet.
    Mac,
    /// It keeps no files, so there is nothing to copy.
    Forgets,
    /// Two personas with the same accounts would no longer be apart.
    Persona,
    /// Its files open with its own password only, and a clone would have another key.
    OwnPassword,
    /// Made before there were templates. It can't start either.
    Legacy,
}

/// Which of a Space's files a clone gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Files {
    /// Those it has now. The Space must be stopped or paused. A paused one has written its files
    /// out, and what was not saved in its windows does not come along.
    Now,
    /// Those of this snapshot, by its name. The Space may run.
    Snapshot(String),
}

/// What the user chooses for a clone.
#[derive(Debug, Clone, Default)]
pub struct NewClone {
    pub name: String,
    /// Its colour; `None` lets SealedOff choose a free one.
    pub color: Option<Color>,
}

/// What became of a Space that was closed to be cloned as it is.
pub struct Restarted {
    /// The clone, ready to be copied, or why there is none.
    pub job: Result<CopyJob, EngineError>,
    /// Whether the Space runs again.
    pub back: Result<(), EngineError>,
}

/// Returns the record of a clone of `r`, with an id, a name and a colour of its own. `files` says
/// whether it gets the files too.
fn like(r: &SpaceRecord, id: String, name: String, color: Color, files: bool) -> SpaceRecord {
    let microphone = crate::microphone::may_listen(r);
    // Every field is named here on purpose. One that is left out does not compile.
    let SpaceRecord {
        id: _,
        name: _,
        kind,
        mut protection,
        color: _,
        symbol,
        disposable: _,
        allowlist,
        apps,
        added,
        template,
        fresh,
        retention,
        links_to_throwaway,
        internet,
        // The file of a VPN is a key to somebody's network. The user gives it again.
        vpn: _,
        throwaway: _,
        opened_for: _,
        blocked,
        rules,
        follow,
        wall,
        exact_wins: _,
        limits: _,
        pihole_allowed,
        keys_bound: _,
        key_mark: _,
        fallback_is_stored: _,
        opens,
        own,
        volume,
        microphone: _,
        // A Mac Space is not cloned.
        mac: _,
        // It would start by itself, with the same sign-ins as the other.
        keep_running: _,
        size,
        language,
        kits,
        without_asking,
        startup,
        // A persona is not cloned.
        persona: _,
        setup: _,
        from_data,
        // The project is among the files already, if they come along.
        project: _,
        origin,
        by_assistant: _,
    } = r.clone();
    // Which devices may be handed to a Space is chosen for each one.
    protection.devices = Default::default();
    // Without its VPN's file the clone stays offline. It must never go online the ordinary way
    // instead, because then websites would see what the VPN hides.
    let internet = match internet {
        Internet::Through(all) if all.contains(&ApplianceKind::Vpn) => Internet::Off,
        other => other,
    };
    let mut new = SpaceRecord::new(
        id,
        name,
        kind,
        kind.defaults().level,
        color,
        symbol.unwrap_or(kind.defaults().symbol),
    );
    new.protection = protection;
    new.allowlist = allowlist;
    new.apps = apps;
    new.added = added;
    new.template = template;
    new.fresh = fresh;
    new.retention = retention;
    new.links_to_throwaway = links_to_throwaway;
    new.internet = internet;
    new.blocked = blocked;
    new.rules = rules;
    new.follow = follow;
    new.wall = wall;
    new.pihole_allowed = pihole_allowed;
    // A password of its own does not come along. The clone then asks for Touch ID each time.
    new.opens = match own {
        Some(_) => Some(sealedoff_policy::Unlock::TouchIdEveryOpen),
        None => opens,
    };
    new.volume = volume;
    // Permission to listen is not handed on, but a refusal is.
    new.microphone = (microphone == Some(Microphone::Block)).then_some(Microphone::Block);
    new.size = size;
    new.language = language;
    new.kits = kits;
    new.without_asking = without_asking;
    // A clone starts set up as the Space it is of: the same script, the same names of its own, and
    // the yes, which its owner gave for this very folder on this Mac. The folder is copied by
    // [`SpaceManager::clone_of`]; without it nothing runs.
    new.startup = startup;
    // These two say where the files came from.
    new.from_data = from_data && files;
    new.origin = origin.filter(|_| files);
    new
}

impl SpaceManager {
    /// Returns why Space `id` can't be cloned, or `None` if it can. `files` asks about a clone with
    /// its files.
    pub fn not_cloned(&self, id: &str, files: bool) -> Result<Option<NotCloned>, EngineError> {
        let r = self.record(id)?;
        // A set-up, or a Space whose files are still coming in, is in no list.
        if r.setup || r.origin.as_ref().is_some_and(|o| o.pending) {
            return Err(EngineError::NoSuchSpace(id.into()));
        }
        Ok(if r.is_mac() {
            Some(NotCloned::Mac)
        } else if r.throwaway || r.disposable {
            Some(NotCloned::Forgets)
        } else if r.is_persona() || r.persona.is_some() {
            Some(NotCloned::Persona)
        } else if r.template.is_none() {
            Some(NotCloned::Legacy)
        } else if files && r.own.is_some() {
            Some(NotCloned::OwnPassword)
        } else {
            None
        })
    }

    /// Fails if Space `id` can't be cloned.
    fn may_clone(&self, id: &str, files: bool) -> Result<(), EngineError> {
        match self.not_cloned(id, files)? {
            Some(why) => Err(EngineError::CannotClone(self.record(id)?.name.clone(), why)),
            None => Ok(()),
        }
    }

    /// Returns the snapshot that was taken when Space `id` last stopped, if it is still kept.
    pub fn last_stop(&self, id: &str) -> Option<Snapshot> {
        let mut all = self.snapshots(id).into_iter().map(|s| s.snapshot);
        all.find(|s| {
            s.reason == crate::snapshots::Reason::Lock && self.snapshot_path(id, s).exists()
        })
    }

    /// Checks everything about a clone that can be known before Space `id` is closed for it: that it
    /// can be cloned, that the name is free, and with `files` that the Mac has room for them.
    pub fn check_clone(&self, id: &str, new: &NewClone, files: bool) -> Result<(), EngineError> {
        self.require_terms()?;
        self.may_clone(id, files)?;
        // A Space that an assistant made is shown to the user before anything happens with it.
        if self.not_shown_yet(id) {
            return Err(EngineError::NotShown(self.record(id)?.name.clone()));
        }
        self.new_space_id(Some(&new.name), self.record(id)?.kind)?;
        match files {
            true => self.room_for(self.volume_bytes(id)),
            false => Ok(()),
        }
    }

    /// Returns the record of a new clone of Space `id`.
    fn clone_of(&self, id: &str, new: &NewClone, files: bool) -> Result<SpaceRecord, EngineError> {
        let r = self.record(id)?;
        let (space, name) = self.new_space_id(Some(&new.name), r.kind)?;
        let color = new.color.unwrap_or_else(|| self.free_color(r.color));
        let mut clone = like(r, space, name, color, files);
        // The script's folder is a record of its own under the Space's id, so the clone gets a copy.
        // A clone whose copy could not be made has no script, and not one that can't run.
        if clone.startup.is_some() && !self.copy_startup(id, &clone.id) {
            clone.startup = None;
        }
        Ok(clone)
    }

    /// Returns the first colour that no Space has, leaving out Red. If all are taken, it is the
    /// first that is not `but`.
    fn free_color(&self, but: Color) -> Color {
        let all = || {
            Color::ALL
                .into_iter()
                .filter(move |c| *c != Color::Red && *c != but)
        };
        let free = all().find(|c| !self.spaces().any(|r| r.color == *c));
        free.or_else(|| all().next()).unwrap_or(but)
    }

    /// Clones Space `id` without its files: a new Space with its apps and settings, and an empty home.
    pub fn clone_set_up(&mut self, id: &str, new: &NewClone) -> Result<SpaceRecord, EngineError> {
        self.check_clone(id, new, false)?;
        let mut record = self.clone_of(id, new, false)?;
        let key = VolumeKey::generate()?;
        Layered::create(
            self.private_base()?,
            file_rw(&self.top_path(&record.id), true)?,
            &key,
        )?;
        record.key_mark = self.store_key(&record.id, &key)?;
        self.add_space(record.clone())?;
        self.note_clone("feed.clone.apps", id, &record.id);
        Ok(record)
    }

    /// Restarts Space `id`, which runs, and on the way prepares a clone of it as it is now.
    ///
    /// The key it runs with is used for both, so nothing is asked. The Space is started again whether
    /// or not the clone could be prepared.
    pub fn restart_cloning(&mut self, id: &str, new: &NewClone) -> Restarted {
        // A pause or a resume that has begun is not cut short for a clone. Nothing was closed yet.
        if let Err(e) = self.settled(id) {
            return Restarted {
                job: Err(e),
                back: Ok(()),
            };
        }
        // One copy of the key for the clone, and one to start the Space again.
        let held = |m: &Self| m.running_key(id).filter(|_| !m.is_paused(id));
        let (for_clone, key) = (held(self), held(self));
        // Stopping it for the clone is a stop like any other, so it keeps a snapshot.
        let job = self.lock(id).and_then(|()| {
            let how = for_clone.map_or(Unlock::KeyStore, Unlock::Held);
            self.prepare_clone_with(id, &Files::Now, new, how)
        });
        let back = match key {
            _ if self.is_running(id) => Ok(()),
            Some(key) => self.start_unlocked(id, Unlock::Held(key)),
            None => self.start(id),
        };
        Restarted { job, back }
    }

    /// Prepares a clone of Space `id` with its files. Once this returns, the Space can start again
    /// and be used; the copy reads a still copy of its disk.
    pub fn prepare_clone(
        &mut self,
        id: &str,
        files: &Files,
        new: &NewClone,
    ) -> Result<CopyJob, EngineError> {
        self.prepare_clone_with(id, files, new, Unlock::KeyStore)
    }

    /// Prepares a clone as [`Self::prepare_clone`] does, with the Space's key opened by `how`.
    fn prepare_clone_with(
        &mut self,
        id: &str,
        files: &Files,
        new: &NewClone,
        how: Unlock<'_>,
    ) -> Result<CopyJob, EngineError> {
        self.check_clone(id, new, true)?;
        let source = self.record(id)?.clone();
        if self.copying.contains_key(id) {
            return Err(EngineError::Copying(source.name));
        }
        let disk = match files {
            Files::Now if self.running.contains_key(id) => {
                return Err(EngineError::Running(source.name))
            }
            Files::Now => {
                self.settled(id)?;
                self.top_path(id)
            }
            Files::Snapshot(name) => {
                let all = self.snapshots(id);
                let s = all.iter().find(|s| s.snapshot.name == *name);
                let s = s.ok_or_else(|| EngineError::NoSuchSnapshot(name.clone()))?;
                self.snapshot_path(id, &s.snapshot)
            }
        };
        let record = self.clone_of(id, new, true)?;
        // This may ask for Touch ID, so it comes before anything is made.
        let key = self.open_key(id, &source, how)?.key;
        let to = self.top_path(&record.id);
        // Its name marks it as half made, so it goes at the next start if this is cut short.
        let mut still = to.clone().into_os_string();
        still.push(format!(".still{PART}"));
        let still = Part(PathBuf::from(still));
        fs::copy(&disk, &still.0)?;
        let from = Layered::open(self.private_base()?, file_rw(&still.0, false)?, &key)?;
        let mut job = self.job(
            from,
            Done {
                id: record.id.clone(),
                becomes: Becomes::Clone(Box::new(record), id.into()),
                part_of: to,
                source: None,
                template: None,
            },
            None,
        )?;
        job.still = Some(still);
        Ok(job)
    }

    /// Records a clone whose files were copied. `of` is the Space it was made from.
    pub(super) fn record_clone(
        &mut self,
        mut r: SpaceRecord,
        of: &str,
    ) -> Result<Made, EngineError> {
        // The template may have been deleted while the copy ran. The Space it was made from has moved
        // to another one then, and so does the clone.
        let there = r
            .template
            .as_ref()
            .is_some_and(|t| self.template(t).is_ok());
        if !there {
            let now = self.record(of)?;
            (r.template, r.apps, r.added) =
                (now.template.clone(), now.apps.clone(), now.added.clone());
            (r.kits, r.fresh) = (now.kits.clone(), now.fresh);
        }
        // Its apps may have been installed or removed while the copy ran. Recorded Spaces were told then.
        let signed = hex(&self.base.sha256);
        let t = r.template.as_deref().and_then(|t| self.template(t).ok());
        let apps = t.filter(|t| !t.needs_build_now(&signed));
        if let Some(apps) = apps.and_then(|t| t.current.apps.as_ref()) {
            if r.fresh {
                r.apps = default_apps(apps);
                r.fresh = false;
            }
            r.apps.retain(|a| {
                crate::templates::is_dev_app(a) || apps.iter().any(|installed| installed.id == *a)
            });
        }
        // Whatever fails from here on, the caller deletes the disk and the key.
        let id = r.id.clone();
        self.spaces.insert(id.clone(), r.clone());
        if let Err(e) = self.save() {
            self.spaces.remove(&id);
            return Err(e);
        }
        self.note_clone("feed.clone.files", of, &id);
        Ok(Made::Space(Box::new(r)))
    }

    /// Writes a line about a clone in the log. The clone is recorded already, so a failure is only
    /// printed.
    fn note_clone(&self, line: &str, of: &str, id: &str) {
        said(
            format_args!("{line}: not in the log"),
            self.record_feed(line, Endpoint::Space(of.into()), Endpoint::Space(id.into())),
        );
    }

    /// Returns what a clone of Space `id` without files would allow that a new Space of its kind does
    /// not. The user is asked about that.
    pub fn clone_loosens(&self, id: &str) -> Result<Vec<crate::assistants::Differs>, EngineError> {
        let r = self.record(id)?;
        let mut usual = SpaceRecord::new(
            r.id.clone(),
            r.name.clone(),
            r.kind,
            r.kind.defaults().level,
            r.color,
            r.symbol.unwrap_or(r.kind.defaults().symbol),
        );
        usual.internet = r.kind.defaults().internet;
        let clone = like(r, r.id.clone(), r.name.clone(), r.color, false);
        Ok(self.looser_than(&usual, &clone))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::snapshots::Retention;
    use crate::templates::BuildRequest;
    use crate::testkit::{app, built, can_write, manager};
    use sealedoff_policy::{Network, Verdict};

    /// Opens Space `id`'s home as the Space itself would.
    fn home(m: &mut SpaceManager, id: &str) -> Layered<File, File> {
        let r = m.record(id).unwrap().clone();
        let key = m.open_key(id, &r, Unlock::KeyStore).unwrap().key;
        let file = file_rw(&m.top_path(id), false).unwrap();
        Layered::open(m.private_base().unwrap(), file, &key).unwrap()
    }
    fn write(m: &mut SpaceManager, id: &str, n: u64, byte: u8) {
        home(m, id).write_sector(n, &[byte; SECTOR]).unwrap();
    }
    fn read(m: &mut SpaceManager, id: &str, n: u64) -> u8 {
        let mut b = [0u8; SECTOR];
        home(m, id).read_sector(n, &mut b).unwrap();
        b[0]
    }
    fn called(name: &str) -> NewClone {
        NewClone {
            name: name.into(),
            color: None,
        }
    }
    fn finish(m: &mut SpaceManager, job: CopyJob) -> SpaceRecord {
        match m.finish_copy(job.run()).unwrap() {
            Made::Space(r) => *r,
            other => panic!("{other:?}"),
        }
    }
    /// Returns the names of all files of half-made copies.
    fn half(m: &SpaceManager) -> Vec<String> {
        fs::read_dir(m.dir().join("volumes"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(PART))
            .collect()
    }
    /// Makes an engine with a Space on a template that is built, and 0x11 in sector 1 of its home.
    fn work(dir: &std::path::Path) -> (SpaceManager, String) {
        let mut m = manager(dir);
        m.prepare_build("developer", BuildRequest::default())
            .unwrap();
        let apps = ["foot", "geany"].map(|p| app(p, p)).to_vec();
        let build = built(&m, "developer", 1, &["foot", "geany"], apps, Change::Build);
        m.commit_build(build).unwrap();
        let id = m
            .create_on(Kind::Work, Some("Work"), "developer")
            .unwrap()
            .id;
        write(&mut m, &id, 1, 0x11);
        (m, id)
    }

    /// A clone begins with the files, and from then on neither Space sees what the other writes.
    /// Each has its own key, and deleting the first leaves the second whole.
    #[test]
    fn a_clone_has_the_files_and_goes_its_own_way() {
        let dir = tempfile::tempdir().unwrap();
        let (mut m, a) = work(dir.path());
        m.set_app(&a, "geany", false).unwrap();
        let job = m.prepare_clone(&a, &Files::Now, &called("Work 2")).unwrap();
        // The first can be used while its files are copied, and what it writes now stays its own.
        m.start(&a).unwrap();
        m.lock(&a).unwrap();
        write(&mut m, &a, 1, 0x99);
        let b = finish(&mut m, job);
        assert_eq!((b.id.as_str(), b.name.as_str()), ("work-2", "Work 2"));
        assert_eq!(b.apps, ["foot"], "what is off there is off here");
        assert_ne!(b.color, m.space(&a).unwrap().color);
        assert_eq!((read(&mut m, &a, 1), read(&mut m, &b.id, 1)), (0x99, 0x11));
        write(&mut m, &b.id, 2, 0x22);
        assert_eq!(read(&mut m, &a, 2), 0);
        assert!(half(&m).is_empty());
        m.delete(&a).unwrap();
        drop(m);
        let mut m = manager(dir.path());
        m.start(&b.id).unwrap();
        m.lock(&b.id).unwrap();
        assert_eq!(
            (read(&mut m, &b.id, 1), read(&mut m, &b.id, 2)),
            (0x11, 0x22)
        );
    }

    /// The files of the last stop are cloned while the Space runs, and a rule that keeps no snapshots
    /// can't take them away meanwhile.
    #[test]
    fn a_running_space_is_cloned_as_it_last_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let (mut m, a) = work(dir.path());
        assert!(m.last_stop(&a).is_none(), "it never stopped");
        m.start(&a).unwrap();
        m.lock(&a).unwrap();
        let last = m.last_stop(&a).unwrap();
        write(&mut m, &a, 1, 0x99);
        m.start(&a).unwrap();
        assert!(matches!(
            m.prepare_clone(&a, &Files::Now, &called("No")),
            Err(EngineError::Running(_))
        ));
        let files = Files::Snapshot(last.name);
        let job = m.prepare_clone(&a, &files, &called("Then")).unwrap();
        let none = Retention {
            hours: 0,
            days: 0,
            weeks: 0,
        };
        let _ = m.set_retention(&a, none);
        m.delete_snapshots(&a);
        assert!(m.is_running(&a));
        let b = finish(&mut m, job);
        assert_eq!(read(&mut m, &b.id, 1), 0x11);
        assert!(m.prepare_clone(&a, &files, &called("Gone")).is_err());
        assert!(half(&m).is_empty());
    }

    /// A running Space is closed for its clone and runs again with the key it had. It does so even if
    /// there is no clone, and that stop is the last one from then on.
    #[test]
    fn a_running_space_is_cloned_as_it_is_and_runs_again() {
        let dir = tempfile::tempdir().unwrap();
        let (mut m, a) = work(dir.path());
        m.start(&a).unwrap();
        m.copy_room = u64::MAX / 2;
        let r = m.restart_cloning(&a, &called("No"));
        assert!(matches!(r.job, Err(EngineError::NoRoom { .. })) && r.back.is_ok());
        assert!(m.is_running(&a) && half(&m).is_empty());
        m.copy_room = 0;
        assert!(m.last_stop(&a).is_some());
        let r = m.restart_cloning(&a, &called("Twin"));
        assert!(r.back.is_ok() && m.is_running(&a));
        let b = finish(&mut m, r.job.unwrap());
        assert_eq!(read(&mut m, &b.id, 1), 0x11);
    }

    /// An app that left the template while the files were copied is not on in the clone.
    #[test]
    fn a_clone_has_only_apps_that_are_still_there() {
        let dir = tempfile::tempdir().unwrap();
        let (mut m, a) = work(dir.path());
        let job = m.prepare_clone(&a, &Files::Now, &called("Twin")).unwrap();
        m.prepare_build("developer", BuildRequest::default())
            .unwrap();
        let apps = vec![app("foot", "foot")];
        m.commit_build(built(&m, "developer", 2, &["foot"], apps, Change::Build))
            .unwrap();
        assert_eq!(finish(&mut m, job).apps, ["foot"]);
    }

    /// Without files the clone has the apps and the settings, and nothing that was written.
    #[test]
    fn apps_only_brings_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let (mut m, a) = work(dir.path());
        m.start(&a).unwrap();
        let b = m.clone_set_up(&a, &called("Clean")).unwrap();
        assert!(m.is_running(&a), "it was not closed");
        assert_eq!(read(&mut m, &b.id, 1), 0);
        assert_eq!(b.apps, ["foot", "geany"]);
        m.start(&b.id).unwrap();
    }

    /// A clone is never protected less than the Space it was made from, and gets nothing that is a
    /// key, a permission for one Space, or a promise about one.
    #[test]
    fn a_clone_is_as_strict_and_gets_no_permission() {
        let dir = tempfile::tempdir().unwrap();
        let (mut m, a) = work(dir.path());
        let r = m.spaces_mut().get_mut(&a).unwrap();
        r.protection.network = Network::Allowlist;
        r.protection.files = Verdict::Block;
        r.protection.devices.drives = true;
        r.allowlist = vec!["example.com".into()];
        r.blocked = vec!["ads.example".into()];
        r.internet = Internet::Through(vec![ApplianceKind::Tor, ApplianceKind::Vpn]);
        r.microphone = Some(Microphone::Block);
        r.opens = Some(sealedoff_policy::Unlock::TouchIdEveryOpen);
        r.keep_running = true;
        r.without_asking = true;
        r.from_data = true;
        r.project = Some("acme/shop".into());
        r.language = Some("de".into());
        let r = r.clone();
        for files in [true, false] {
            let c = like(&r, "x".into(), "X".into(), Color::Teal, files);
            assert_eq!(c.protection.network, Network::Allowlist);
            assert_eq!(c.protection.files, Verdict::Block);
            assert!(!c.protection.devices.drives && !c.keep_running);
            assert_eq!((&c.allowlist, &c.blocked), (&r.allowlist, &r.blocked));
            assert_eq!(
                c.internet,
                Internet::Off,
                "never past the VPN it has no file for"
            );
            assert!(c.vpn.is_none() && c.project.is_none());
            assert_eq!(c.microphone, Some(Microphone::Block));
            assert_eq!(c.opens, Some(sealedoff_policy::Unlock::TouchIdEveryOpen));
            assert_eq!((c.without_asking, c.from_data), (true, files));
            assert_eq!(c.language.as_deref(), Some("de"));
        }
        // Leave to listen is not handed on: the clone has what its kind starts with.
        let mut r = r;
        r.microphone = Some(Microphone::Ask);
        assert_eq!(
            like(&r, "x".into(), "X".into(), Color::Teal, true).microphone,
            None
        );
        // Tor needs no file, so it stays.
        r.internet = Internet::Through(vec![ApplianceKind::Tor]);
        let c = like(&r, "x".into(), "X".into(), Color::Teal, true);
        assert_eq!(c.internet, r.internet);
    }

    /// A Space that is never online is cloned, and its clone is never online either.
    #[test]
    fn the_clone_of_an_airgapped_space_is_airgapped() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let v = m.create(Kind::Vault, None).unwrap().id;
        assert_eq!(m.not_cloned(&v, true).unwrap(), None);
        write(&mut m, &v, 1, 0x77);
        let job = m.prepare_clone(&v, &Files::Now, &called("Second")).unwrap();
        let c = finish(&mut m, job);
        assert!(c.airgapped() && c.settings() == m.space(&v).unwrap().settings());
        assert_eq!(read(&mut m, &c.id, 1), 0x77);
        assert!(m.clone_loosens(&v).unwrap().is_empty());
    }

    /// What keeps no files, or must stay apart, is not cloned.
    #[test]
    fn some_spaces_are_not_cloned() {
        let dir = tempfile::tempdir().unwrap();
        let (mut m, a) = work(dir.path());
        let i = m.create(Kind::Incognito, None).unwrap().id;
        let who = crate::personas::Who::parse("me").unwrap();
        let p = m.create_persona("Ann", who, None, &[], None).unwrap().id;
        for (id, why) in [(&i, NotCloned::Forgets), (&p, NotCloned::Persona)] {
            for files in [true, false] {
                assert_eq!(m.not_cloned(id, files).unwrap(), Some(why));
            }
            assert!(m.prepare_clone(id, &Files::Now, &called("No")).is_err());
            assert!(m.clone_set_up(id, &called("No")).is_err());
        }
        // With a password of its own, only the set-up can be cloned. It then asks for Touch ID.
        m.spaces_mut().get_mut(&a).unwrap().own = Some(Default::default());
        assert_eq!(
            m.not_cloned(&a, true).unwrap(),
            Some(NotCloned::OwnPassword)
        );
        let b = m.clone_set_up(&a, &called("Without")).unwrap();
        assert!(b.own.is_none());
        assert_eq!(b.opens, Some(sealedoff_policy::Unlock::TouchIdEveryOpen));
    }

    /// Whatever cuts a clone short leaves nothing of it, and the first Space as it was.
    #[test]
    fn a_clone_that_is_cut_short_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let (mut m, a) = work(dir.path());
        let before = fs::read_dir(m.dir().join("keys")).unwrap().count();
        let nothing_left = |m: &mut SpaceManager| {
            assert_eq!(m.spaces().count(), 1);
            assert!(half(m).is_empty());
            assert!(!m.top_path("half").exists() && !m.key_path("half").exists());
            assert_eq!(fs::read_dir(m.dir().join("keys")).unwrap().count(), before);
            assert_eq!(read(m, &a, 1), 0x11);
        };
        // A name that is taken, and too little room, are said before anything is made.
        assert!(matches!(
            m.check_clone(&a, &called("work"), true),
            Err(EngineError::SpaceNameTaken(_))
        ));
        m.copy_room = u64::MAX / 2;
        assert!(matches!(
            m.check_clone(&a, &called("Half"), true),
            Err(EngineError::NoRoom { .. })
        ));
        m.copy_room = 0;
        // Cancelled.
        let job = m.prepare_clone(&a, &Files::Now, &called("Half")).unwrap();
        assert!(matches!(
            m.check_clone(&a, &called("half"), true),
            Err(EngineError::SpaceNameTaken(_))
        ));
        job.cancel().store(true, SeqCst);
        assert!(m.finish_copy(job.run()).is_err());
        nothing_left(&mut m);
        // The record can't be written.
        let job = m.prepare_clone(&a, &Files::Now, &called("Half")).unwrap();
        can_write(dir.path(), "spaces.json", false);
        assert!(m.finish_copy(job.run()).is_err());
        can_write(dir.path(), "spaces.json", true);
        nothing_left(&mut m);
        // SealedOff ended in the middle: nothing was dropped in order.
        let job = m.prepare_clone(&a, &Files::Now, &called("Half")).unwrap();
        std::mem::forget(job);
        assert_eq!(half(&m).len(), 2);
        drop(m);
        let mut m = manager(dir.path());
        nothing_left(&mut m);
    }

    /// The user is asked about a set-up that allows more than a new Space of its kind.
    #[test]
    fn a_looser_set_up_is_told() {
        let dir = tempfile::tempdir().unwrap();
        let (mut m, a) = work(dir.path());
        assert!(m.clone_loosens(&a).unwrap().is_empty());
        let r = m.spaces_mut().get_mut(&a).unwrap();
        r.protection.files = Verdict::Allow;
        r.protection.paste_out = Verdict::Block;
        let said: Vec<_> = m
            .clone_loosens(&a)
            .unwrap()
            .iter()
            .map(|d| d.field)
            .collect();
        assert_eq!(said, ["files"]);
    }

    /// A clone, with files or without, has the Space's start-up script, its names and its yes, and
    /// a folder of its own: it still runs after the other Space's script is taken out. A clone of a
    /// Space whose folder is not the one kept has no script.
    #[test]
    fn a_clone_has_the_start_up_script_and_runs_it() {
        use crate::startup::StartupFile;
        let dir = tempfile::tempdir().unwrap();
        let (mut m, a) = work(dir.path());
        let folder = vec![StartupFile {
            path: "run".into(),
            mode: 0o755,
            data: b"#!/bin/sh\necho ready\n".to_vec(),
        }];
        m.set_startup(&a, folder.clone(), &["files.example.org".to_string()])
            .unwrap();
        m.allow_startup(&a).unwrap();
        let without = m.clone_set_up(&a, &called("Apps only")).unwrap();
        let job = m
            .prepare_clone(&a, &Files::Now, &called("With files"))
            .unwrap();
        let with = finish(&mut m, job);
        m.remove_startup(&a).unwrap();
        for c in [&without, &with] {
            assert_eq!(
                m.startup_folder(&c.id).unwrap().unwrap().files,
                folder,
                "{}",
                c.name
            );
            assert_eq!(
                m.startup(&c.id).unwrap().unwrap().names,
                ["files.example.org"]
            );
            assert!(!m
                .rules_of(m.record(&c.id).unwrap())
                .may_look_up("files.example.org"));
            assert!(m.startup_runs(&c.id).is_empty());
        }
        // The folder of the second is lost: a clone of it has no script, and not one that can't run.
        m.root.remove("startup/with-files/folder").unwrap();
        let third = m.clone_set_up(&with.id, &called("Third")).unwrap();
        assert_eq!(m.startup(&third.id).unwrap(), None);
        assert_eq!(with.id, "with-files");
    }
}
