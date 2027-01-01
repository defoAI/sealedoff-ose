// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Reads the state folder when SealedOff starts, and writes its records back.
//!
//! A record decides what a Space may do, so a record that somebody changed from outside must not be
//! believed. Each is read through its seal ([`crate::sealed`]). If the seal does not hold, the
//! Spaces are kept, because their disks are the user's, but at their safest settings, and the user
//! is told. If the key of the seals is missing, because Touch ID was refused or the folder comes
//! from another computer, nothing in the folder is used or changed.
//!
//! How it works:
//! 1. `load` gets the key of the records, and stops there if it is missing.
//! 2. `read_records` reads the Spaces, the keyring and the rules.
//! 3. `put_right` fills in what old records lack, tidies what a quit cut short, seals the corrected
//!    records, and notes in the Audit log what was not trusted.
//! 4. Later, `save` and `save_change` write the Spaces' records after a change.
//!
//! Where it fits:
//! - `manager.rs` calls `load` when the engine opens, and the app calls `ask` when the user tries
//!   Touch ID again.
//! - A folder from another computer is opened in `getback.rs`.

use crate::error::{said, say};
use crate::{reachable_names, sealed, slug, EngineError, SpaceManager, SpaceRecord};
use sealedoff_hypervisor::PlatformError;
use sealedoff_policy::Endpoint;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// Why the records are not open.
#[derive(Debug)]
pub(crate) enum Shut {
    /// The folder is new, and the first run has not asked for Touch ID yet.
    NotYet,
    /// The key was asked for and not given. The reason is kept here until it has been reported.
    Refused(Option<PlatformError>),
}

/// The line, in the feed and on the screen, that says that the rules could not be read.
const UNREADABLE_RULES: &str = "feed.safety.unreadable.rules";

/// The line that says that some Spaces' records could not be read.
const UNREADABLE_SPACES: &str = "feed.safety.unreadable.spaces";

/// The line that says that the templates could not be read.
pub(crate) const UNREADABLE_TEMPLATES: &str = "feed.safety.unreadable.templates";

/// Renames record `rel`, which this version can't read, for example because a later version wrote
/// it. It holds the user's choices, so it is kept beside the new record that takes its place.
pub(crate) fn set_aside(dir: &Path, rel: &str, why: &dyn std::fmt::Display) -> std::io::Result<()> {
    let kept = (1..)
        .map(|n| format!("{rel}.unreadable-{n}"))
        .find(|to| !dir.join(to).exists())
        .expect("a free name");
    say(format_args!(
        "{rel} can't be read by this version ({why}): kept as {kept}"
    ));
    fs::rename(dir.join(rel), dir.join(kept))
}

/// Returns whether `key` is the id of `r`, and one that the engine could have made.
fn is_an_id(key: &str, r: &SpaceRecord) -> bool {
    key == r.id && !r.id.is_empty() && slug(&r.id) == r.id
}

/// Reads the records of the Spaces in `bytes` one by one, so that one damaged record does not take
/// the others with it. Returns those that can be read, and the first error if there was one.
pub(crate) fn those_that_read(
    bytes: &[u8],
) -> (BTreeMap<String, SpaceRecord>, Option<serde_json::Error>) {
    let all: BTreeMap<String, serde_json::Value> = match serde_json::from_slice(bytes) {
        Ok(all) => all,
        Err(e) => return (BTreeMap::new(), Some(e)),
    };
    let (mut read, mut why) = (BTreeMap::new(), None);
    for (id, value) in all {
        match serde_json::from_value(value) {
            Ok(r) => {
                read.insert(id, r);
            }
            Err(e) => {
                why.get_or_insert(e);
            }
        }
    }
    (read, why)
}

impl SpaceManager {
    /// Returns whether the state folder has a Space, or something that may be one, whoever sealed
    /// it.
    fn holds_spaces(&self) -> bool {
        let listed = match fs::read(self.dir.join("spaces.json")) {
            // It can't be read without the key. Without a keyring the first run was never finished.
            Ok(b) if sealed::is_encrypted(&b) => self.dir.join("keyring.json").exists(),
            Ok(b) => serde_json::from_slice::<BTreeMap<String, serde_json::Value>>(&b)
                .map_or(true, |s| !s.is_empty()),
            Err(e) => e.kind() != std::io::ErrorKind::NotFound,
        };
        let has_keys = fs::read_dir(self.dir.join("keys")).is_ok_and(|mut d| d.next().is_some());
        listed || has_keys
    }

    /// Returns whether the state folder has no record at all, because nobody has used it yet.
    fn holds_nothing(&self) -> bool {
        !self.holds_spaces()
            && !["state.root", "keyring.json"]
                .iter()
                .any(|f| self.dir.join(f).exists())
    }

    /// Asks for the key of the records (Touch ID, or the Mac's password) if it was refused or not
    /// asked for yet, and then reads everything as at a start. If the user refuses, nothing has
    /// changed.
    pub fn ask(&mut self) -> Result<(), EngineError> {
        if self.shut.is_none() {
            return Ok(());
        }
        let later = std::mem::take(&mut self.ask_later);
        self.load()?;
        if let Some(Shut::Refused(e)) = &mut self.shut {
            let e = e.take().unwrap_or(PlatformError::Cancelled);
            if later {
                self.ask_later = true;
                self.shut = Some(Shut::NotYet);
            }
            return Err(e.into());
        }
        if !self.away {
            if let Some(a) = self.agreed_away.take() {
                self.record_agreement(&a)?;
            }
        }
        Ok(())
    }

    /// Returns whether nothing in the folder may be used or changed for now, because the key of the
    /// records is missing or the folder is another computer's.
    pub fn is_shut(&self) -> bool {
        self.away || self.shut.is_some()
    }

    /// Reads every record of the state folder, and corrects what can't be trusted. A folder from
    /// another computer is not touched until the user's master password or recovery key opens it
    /// ([`Self::get_back_in`]).
    pub(crate) fn load(&mut self) -> Result<(), EngineError> {
        // A folder from another computer without any Space, such as one left by an unfinished first
        // run, is treated as new.
        let as_new = self.as_new || (self.keys.made_elsewhere() && !self.holds_spaces());
        if as_new {
            self.as_new = true;
            self.keys.start_here()?;
        }
        if self.ask_later && self.holds_nothing() {
            self.root = sealed::StateRoot::shut(&self.dir);
            self.shut = Some(Shut::NotYet);
            return Ok(());
        }
        // Get the key of the records. This may ask for Touch ID.
        let key = self.keys.integrity_key();
        self.away = self.keys.made_elsewhere();
        if self.away {
            say("this folder was made by another computer: nothing in it is used yet");
            self.root = sealed::StateRoot::shut(&self.dir);
            self.held = self.root.keyring_as_it_is();
            self.shut = None;
            return Ok(());
        }
        let root = match key {
            Ok(k) => sealed::StateRoot::open_newest(&self.dir, Some(k), self.keys.outside()),
            // Without the key the records are not untrusted, only unread. If they were put at their
            // safest now and written back, a cancelled prompt would cost the user every setting.
            Err(e) => {
                say(format_args!(
                    "no key for the records ({e}): nothing is read or changed"
                ));
                self.root = sealed::StateRoot::shut(&self.dir);
                self.shut = Some(Shut::Refused(Some(e)));
                return Ok(());
            }
        };
        if root.is_from_elsewhere() {
            say("the move to this computer was not finished: nothing in the folder is used yet");
            self.root = sealed::StateRoot::shut(&self.dir);
            self.held = self.root.keyring_as_it_is();
            self.away = true;
            self.shut = None;
            return Ok(());
        }
        self.shut = None;
        let forgotten_rules = self.read_records(root, as_new)?;
        self.put_right(forgotten_rules)
    }

    /// Reads the records whose seals `root` checks. What it does not vouch for is put at its
    /// safest, or held apart. `as_new` says that nothing in the folder belonged to a user, so
    /// nobody is told about it. Returns whether rules of deleted Spaces were dropped, so that the
    /// rules must be written.
    fn read_records(&mut self, root: sealed::StateRoot, as_new: bool) -> Result<bool, EngineError> {
        let mut distrusted = Vec::new();
        let mut unreadable = Vec::new();
        // The Spaces.
        let mut spaces: BTreeMap<String, SpaceRecord> = match root.read("spaces.json") {
            sealed::Record::Missing => BTreeMap::new(),
            sealed::Record::Trusted(b) => serde_json::from_slice(&b)?,
            sealed::Record::Untrusted(b) => {
                distrusted.push("spaces");
                let there = b.is_some();
                let (mut spaces, unread) = b.map(|b| those_that_read(&b)).unwrap_or_default();
                let read = spaces.len();
                spaces.retain(|k, r| is_an_id(k, r));
                let why = match unread {
                    Some(e) => Some(e.to_string()),
                    None if !there => Some("it does not open".into()),
                    None => (spaces.len() < read).then(|| "a Space in it has no id".into()),
                };
                // What is not in the list is taken from the copy. One that nobody changed counts even
                // if the list can be read: a list that was damaged or put back may lack a Space.
                let copy = match root.read(sealed::SPACES_COPY) {
                    sealed::Record::Trusted(b) => Some(b),
                    sealed::Record::Untrusted(b) => b.filter(|_| why.is_some()),
                    sealed::Record::Missing => None,
                };
                if let Some(copy) = copy.filter(|_| !as_new) {
                    for (id, r) in those_that_read(&copy).0 {
                        spaces.entry(id).or_insert(r);
                    }
                }
                if let Some(why) = why.filter(|_| !as_new) {
                    if self.dir.join(sealed::SPACES).exists() {
                        set_aside(&self.dir, sealed::SPACES, &why)?;
                        unreadable.push(UNREADABLE_SPACES);
                    }
                }
                // The Spaces are kept, because their disks are the user's, but each at its safest
                // settings.
                spaces.values_mut().for_each(SpaceRecord::make_safest);
                spaces
            }
        };
        // A Space's id names its files, so only an id that the engine could have made is accepted.
        spaces.retain(|k, r| is_an_id(k, r));
        let mut held = None;
        // The keyring.
        let keyring = match root.read("keyring.json") {
            sealed::Record::Missing => None,
            sealed::Record::Trusted(b) => Some(
                serde_json::from_slice(&b).map_err(|_| sealedoff_keyring::KeyringError::Damaged)?,
            ),
            sealed::Record::Untrusted(b) => {
                distrusted.push("keyring");
                // It is held apart, and used only once the user's master password or recovery key
                // opens it.
                held = b.and_then(|b| serde_json::from_slice(&b).ok());
                None
            }
        };
        // The *Always allow* rules.
        let mut rules: sealedoff_policy::Rules = match root.read("rules.json") {
            sealed::Record::Missing => Default::default(),
            sealed::Record::Trusted(b) => match serde_json::from_slice(&b) {
                Ok(r) => r,
                Err(e) => {
                    set_aside(&self.dir, "rules.json", &e)?;
                    unreadable.push(UNREADABLE_RULES);
                    Default::default()
                }
            },
            sealed::Record::Untrusted(_) => {
                distrusted.push("rules");
                Default::default()
            }
        };
        // A rule about a deleted Space is dropped, because a new Space with the same id would
        // inherit it.
        let gone: Vec<Endpoint> = rules
            .list()
            .iter()
            .flat_map(|(_, from, to)| [from, to])
            .filter(|e| matches!(e, Endpoint::Space(id) if !spaces.contains_key(id)))
            .cloned()
            .collect();
        for e in &gone {
            rules.forget(e);
        }
        if as_new {
            held = None;
            distrusted.clear();
            self.as_new = false;
        }
        // The keyring can't be relied on until the user's password opens it, so the records' key is not
        // wrapped to it. Encrypted records could then not be opened on another computer.
        root.set_plain(held.is_some() && !self.dir.join(sealed::RECORDS_KEY).exists());
        self.root = root;
        self.distrusted = distrusted;
        self.unreadable = unreadable;
        self.spaces = spaces;
        self.keyring = keyring;
        self.held = held;
        self.rules = rules;
        Ok(!gone.is_empty())
    }

    /// Fills in what older records lack, tidies what a quit cut short, seals the corrected records,
    /// and notes what was not trusted. Only the templates' record can make this fail. Everything
    /// else is done as far as possible, because none of it may keep the user out of their Spaces.
    fn put_right(&mut self, rules_changed: bool) -> Result<(), EngineError> {
        // Records from an earlier version get the symbol of their kind.
        let mut filled = false;
        for r in self.spaces.values_mut() {
            r.allowlist = reachable_names(std::mem::take(&mut r.allowlist));
            r.allowlist.truncate(sealedoff_protocol::MAX_RULE_NAMES);
            r.one_firewall();
            if r.symbol.is_none() {
                r.symbol = Some(r.kind.defaults().symbol);
                filled = true;
            }
        }
        if filled {
            self.write_back("Spaces", Self::save);
        }
        // The paused Spaces come before the templates, so that an image one of them runs on is not
        // deleted.
        self.load_paused();
        // Read the other records.
        self.load_templates()?;
        self.load_device_rules();
        self.load_firewall();
        self.load_sound();
        self.load_microphone();
        self.load_updates();
        // These records are otherwise read only when they are needed. They are checked once here,
        // so that the user can be told now if something is wrong.
        self.check_door();
        self.check_app_choices();
        self.check_kept_images();
        self.check_snapshot_lists();
        // Tidy what a quit cut short.
        let tidied = self.tidy_copies();
        said("what a quit cut short was not tidied", tidied);
        self.tidy_files();
        // Write back what was not trusted, at its safest and sealed, so that the records hold only
        // what the engine wrote. The app tells the user what happened.
        if self.distrusted.contains(&"spaces") {
            self.write_back("Spaces", Self::save);
        }
        if self.distrusted.contains(&"rules")
            || self.unreadable.contains(&UNREADABLE_RULES)
            || rules_changed
        {
            self.write_back("rules", Self::save_rules);
        }
        if !self.distrusted.is_empty() {
            say(format_args!(
                "not trusted, put at their safest: {}",
                self.distrusted.join(", ")
            ));
        }
        // Encrypt what an earlier version left plain, but only once the way back in on another
        // computer is there.
        if let Some(ring) = &self.keyring {
            said(
                "wraps for the keyring are not all in place",
                self.settle_wraps(ring),
            );
            let done = match self.records_key_is_for(ring) {
                true => Ok(()),
                false => self.keep_records_key(&[ring]),
            };
            // Without that key nothing would open encrypted records on another computer. So after an update
            // from an earlier version every record stays as it was until the key is there; the next start
            // tries again. Once one is encrypted they all stay so, or whoever keeps the key's file from
            // being written could have the records written plain.
            if done.is_err() && !self.root.any_encrypted() {
                self.root.set_plain(true);
            }
            let done = done.and_then(|()| {
                self.root.encrypt_old()?;
                self.root.encrypt_old_lines(crate::audit::LOG)?;
                // An earlier version kept no copy of the Spaces' list.
                match self.root.read(sealed::SPACES_COPY) {
                    sealed::Record::Trusted(_) => Ok(()),
                    _ => self.save(),
                }
            });
            said("records from an earlier version were not encrypted", done);
        }
        // End the Touch ID periods from before the Mac was last started, and delete old key files.
        self.sweep_periods();
        self.sweep_replaced_wraps();
        self.sweep_doubtful_fallbacks();
        self.tidy_leftovers();
        self.sweep_forgotten();
        // Drop old lines from the Audit log, and note there what was not trusted.
        let pruned = self.prune_audit();
        said("the audit log was not tidied", pruned);
        let untrusted = self
            .distrusted
            .iter()
            .map(|what| format!("feed.safety.distrusted.{what}"));
        let unread = self.unreadable.iter().map(|key| key.to_string());
        for line in untrusted.chain(unread) {
            said(
                format_args!("{line}: not in the log"),
                self.note(&line, Endpoint::Mac, Endpoint::Mac, None, None),
            );
        }
        Ok(())
    }

    /// Writes a record that was corrected at start. A failure is only printed: a full disk must not
    /// keep the user out of their Spaces. What is in memory is right already, and the next start
    /// corrects the file again.
    pub(crate) fn write_back(&self, what: &str, save: fn(&Self) -> Result<(), EngineError>) {
        said(
            format_args!("the {what} put right at this start could not be written"),
            save(self),
        );
    }

    /// Returns which records were not trusted at start, and forgets them, so that the app tells the
    /// user only once. Each is the last word of its line in the feed: `spaces`, `rules`,
    /// `templates`, `keyring`, `devices`, `sound`, `firewall`.
    pub fn take_distrusted(&mut self) -> Vec<&'static str> {
        std::mem::take(&mut self.distrusted)
    }

    /// Returns the records that this version could not read at start although nobody had changed
    /// them, and forgets them, so that the app tells the user only once. Each is the key of the
    /// line that says so. The old file is kept beside the new one.
    pub fn take_unreadable(&mut self) -> Vec<&'static str> {
        std::mem::take(&mut self.unreadable)
    }

    /// Writes every Space's record, sealed. Throwaways are left out.
    pub(crate) fn save(&self) -> Result<(), EngineError> {
        // A throwaway must leave no trace on the disk.
        let kept: BTreeMap<&String, &SpaceRecord> =
            self.spaces.iter().filter(|(_, r)| !r.throwaway).collect();
        let bytes = serde_json::to_vec_pretty(&kept)?;
        self.root.write(sealed::SPACES, &bytes)?;
        // The list is saved. Its copy is only for when it gets damaged.
        let copied = self.root.write_in_order(sealed::SPACES_COPY, &bytes);
        said("the copy of the Spaces' list was not written", copied);
        Ok(())
    }

    /// Saves a change to the record of Space `id`, which was `before`. If saving fails, the record
    /// in memory becomes what [`SpaceRecord::unless_kept`] returns, and the caller must bring a
    /// running Space into line with that.
    pub(crate) fn save_change(&mut self, id: &str, before: SpaceRecord) -> Result<(), EngineError> {
        let saved = self.save();
        if saved.is_err() {
            self.not_kept(id, before);
        }
        saved
    }

    /// Takes back a change to the record of Space `id` that could not be saved, except for what
    /// makes the Space stricter ([`SpaceRecord::unless_kept`]).
    pub(crate) fn not_kept(&mut self, id: &str, before: SpaceRecord) {
        if let Some(now) = self.spaces.get_mut(id) {
            *now = before.unless_kept(now);
        }
    }

    /// Adds `record`, whose disk and key are made already, to the Spaces. If saving fails, disk and
    /// key are deleted again.
    pub(crate) fn add_space(&mut self, record: SpaceRecord) -> Result<(), EngineError> {
        let id = record.id.clone();
        self.spaces.insert(id.clone(), record);
        let saved = self.save();
        if saved.is_err() {
            self.spaces.remove(&id);
            self.forget_key_files(&id);
            crate::remove_said(&self.top_path(&id));
        }
        saved
    }

    /// Writes the *Always allow* rules, sealed.
    pub(crate) fn save_rules(&self) -> Result<(), EngineError> {
        self.root
            .write("rules.json", &serde_json::to_vec_pretty(&self.rules)?)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kinds::Kind;
    use crate::testkit::manager;

    /// If one record in a file that somebody else wrote can't be read, every other Space is still
    /// there, and the file is kept as it was found.
    #[test]
    fn a_record_that_cannot_be_read_takes_no_other_space_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        m.create(Kind::Work, None).unwrap();
        m.create(Kind::Money, None).unwrap();
        drop(m);
        let path = dir.path().join("spaces.json");
        let mut spaces: serde_json::Value =
            serde_json::from_str(&crate::testkit::text_of(dir.path(), "spaces.json")).unwrap();
        spaces["money"]["kind"] = "nothing we know".into();
        let edited = serde_json::to_vec(&spaces).unwrap();
        fs::write(&path, &edited).unwrap();
        let mut m = manager(dir.path());
        assert!(m.space("work").is_some());
        assert!(m.space("money").is_some(), "from the copy");
        assert_eq!(m.take_unreadable(), [UNREADABLE_SPACES]);
        assert_eq!(m.take_distrusted(), ["spaces"]);
        let kept = dir.path().join("spaces.json.unreadable-1");
        assert_eq!(fs::read(&kept).unwrap(), edited);
        assert!(m.key_path("money").exists() && m.top_path("money").exists());
        drop(m);
        // The file is not even a list of Spaces.
        fs::write(&path, b"nothing").unwrap();
        let mut m = manager(dir.path());
        assert_eq!(m.take_unreadable(), [UNREADABLE_SPACES]);
        let kept = dir.path().join("spaces.json.unreadable-2");
        assert_eq!(fs::read(kept).unwrap(), b"nothing");
    }

    /// Wherever the list of Spaces is damaged, no Space is lost: each is at its safest, and the damaged
    /// file is kept.
    #[test]
    fn a_damaged_list_loses_no_space() {
        for at in [0, 10, 20, 38, 39, 60] {
            let dir = tempfile::tempdir().unwrap();
            let mut m = manager(dir.path());
            m.create(Kind::Work, None).unwrap();
            m.create(Kind::Money, None).unwrap();
            drop(m);
            let path = dir.path().join("spaces.json");
            let mut bytes = fs::read(&path).unwrap();
            bytes[at] ^= 1;
            fs::write(&path, &bytes).unwrap();
            for start in 1..3 {
                let m = manager(dir.path());
                for id in ["work", "money"] {
                    assert!(m.space(id).is_some(), "byte {at}, start {start}: {id}");
                }
            }
            let kept = fs::read(dir.path().join("spaces.json.unreadable-1"));
            assert_eq!(kept.unwrap(), bytes, "byte {at}");
        }
    }

    /// The records' key can't be written at a start. What an earlier version left plain stays plain, so that the
    /// password still opens it on another computer. What is encrypted stays encrypted, whoever is in the way.
    #[test]
    fn records_become_plain_never_and_encrypted_only_with_their_key() {
        use crate::sealed::{is_encrypted, RECORDS_KEY};
        for before in ["plain", "encrypted"] {
            let dir = tempfile::tempdir().unwrap();
            let mut m = manager(dir.path());
            let kdf = sealedoff_keyring::KdfParams {
                memory_kib: 64,
                iterations: 1,
                parallelism: 1,
            };
            m.set_up_keyring_with("correct horse battery", kdf).unwrap();
            m.create(Kind::Work, None).unwrap();
            if before == "plain" {
                m.root.set_plain(true);
                for rel in m.root.names() {
                    if let sealed::Record::Trusted(b) = m.root.read(&rel) {
                        m.root.write(&rel, &b).unwrap();
                    }
                }
            }
            drop(m);
            let list = || is_encrypted(&fs::read(dir.path().join("spaces.json")).unwrap());
            assert_eq!(list(), before == "encrypted");
            fs::remove_file(dir.path().join(RECORDS_KEY)).unwrap();
            let block = dir.path().join(format!("{RECORDS_KEY}.new.tmp"));
            fs::create_dir(&block).unwrap();
            let mut m = manager(dir.path());
            m.create(Kind::Money, None).unwrap();
            assert_eq!(list(), before == "encrypted", "{before}");
            drop(m);
            // Once nothing is in the way, the next start puts it right.
            fs::remove_dir(&block).unwrap();
            let m = manager(dir.path());
            assert!(list() && dir.path().join(RECORDS_KEY).exists());
            assert!(m.space("work").is_some() && m.space("money").is_some());
        }
    }

    /// A bit flipped anywhere in the list, also inside a Space's id where the list still reads, loses no
    /// Space, and a new Space never takes the files of one that is not listed.
    #[test]
    fn no_flipped_bit_loses_a_space() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        m.create(Kind::Work, None).unwrap();
        m.create(Kind::Money, None).unwrap();
        drop(m);
        let files = ["spaces.json", "spaces.copy.json", "state.root"].map(|f| dir.path().join(f));
        let was = files.each_ref().map(|f| fs::read(f).unwrap());
        for at in 0..was[0].len() {
            files
                .iter()
                .zip(&was)
                .for_each(|(f, b)| fs::write(f, b).unwrap());
            let mut bytes = was[0].clone();
            bytes[at] ^= 1;
            fs::write(&files[0], &bytes).unwrap();
            let m = manager(dir.path());
            for id in ["work", "money"] {
                assert!(m.space(id).is_some(), "byte {at}: {id}");
            }
        }
        // Both lists are gone. The files are still the user's, so their name is not given away.
        fs::remove_file(&files[0]).unwrap();
        fs::remove_file(&files[1]).unwrap();
        let mut m = manager(dir.path());
        assert!(m.space("work").is_none());
        let key = fs::read(m.key_path("work")).unwrap();
        assert_ne!(m.create(Kind::Work, None).unwrap().id, "work");
        assert_eq!(fs::read(m.key_path("work")).unwrap(), key);
    }
}
