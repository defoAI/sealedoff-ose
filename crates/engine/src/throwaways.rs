// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes and ends throwaways, and the other Spaces that forget.
//!
//! A Space that forgets (`SpaceRecord::disposable`: Incognito, or any Space set to erase its files
//! each time it stops) gets a new home under a key held only in memory at every start. When it
//! stops, its two disk layers are deleted and the key is wiped. So a lock only pauses it, because
//! stopping it would erase its files.
//!
//! A throwaway is a Space that forgets, made for one job from Incognito's record. It is numbered
//! and never saved, has no stored key and asks for no Touch ID. Nothing about it is recorded: no
//! entry in `spaces.json`, no line in the feed, no rule.
//!
//! How it works:
//! 1. [`SpaceManager::new_throwaway_for`] makes the record. If it is opened for another Space, from
//!    a link or a file, it is as strict as both that Space and Incognito in every setting
//!    ([`keep_protection`]).
//! 2. [`SpaceManager::forget`] ends it: the VM stops, its files are deleted, and the app gets a
//!    note to show.
//! 3. [`SpaceManager::sweep_forgotten`] deletes at start what a crash or a power cut left behind.
//!
//! Where it fits:
//! - The Mac host session makes throwaways for links and files
//!   (`crates/desktop-macos/src/elsewhere.rs`), and the app when the user asks for one. `start.rs`
//!   makes the new disks, and `stop.rs` pauses.

use crate::appliances::{ApplianceKind, Internet};
use crate::kinds::Kind;
use crate::{now, EngineError, SpaceManager, SpaceRecord};
use sealedoff_policy::{Endpoint, Network, Settings, Unlock};
use sealedoff_protocol::VpnSetup;
use sealedoff_storage::{Layered, VolumeKey};
use std::fs;

/// What every throwaway's id begins with. An id made from a name never has an underscore, so no
/// Space the user names can get a throwaway's id, files or sockets.
pub const PREFIX: &str = "throwaway_";

/// Why a Space that forgets ended, for the note the app shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Ended {
    /// The user closed its last window.
    Closed,
    /// Its app closed the last window by itself, or crashed.
    AppQuit,
    /// The user chose *Forget now*, or the Space was stopped or deleted.
    Forgotten,
    /// Its app did not show a window in time.
    NoWindow,
}

/// A Space that forgets and has ended, kept until the app has shown its note.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct EndedSpace {
    pub id: String,
    pub name: String,
    /// Whether it was a throwaway, which is gone, or a Space that stays in the list.
    pub throwaway: bool,
    /// Why it ended.
    pub how: Ended,
    /// When it ended (seconds since 1970).
    pub at: u64,
}

/// How many throwaways may be open for one Space at once.
pub const MAX_THROWAWAYS_PER_SPACE: usize = 4;

/// Returns the settings that a throwaway takes over from `r`: the ones in force now, with how it
/// opens as the user chose it. A throwaway has no password of its own, so such a password counts as
/// Touch ID.
fn followed(r: &SpaceRecord) -> Settings {
    let mut s = r.settings();
    if r.own.is_some() || r.opens.is_some_and(|o| o.closes_with_mac()) {
        s.unlock = Unlock::TouchIdEveryOpen;
    }
    s
}

/// Makes throwaway `t`, opened for Space `s`, as strict as both `s` and Incognito, from which it
/// was made, in every setting: what it may do, its websites, and how it reaches the internet.
pub(crate) fn keep_protection(t: &mut SpaceRecord, s: &SpaceRecord) {
    let (own, source) = (t.settings(), followed(s));
    t.allowlist = match (own.network, source.network) {
        (Network::Allowlist, Network::Allowlist) => on_both(&t.allowlist, &s.allowlist),
        (Network::Direct, Network::Allowlist) => s.allowlist.clone(),
        _ => std::mem::take(&mut t.allowlist),
    };
    t.protection = own.stricter(&source);
    // A website that the Space blocks is blocked in its throwaway too.
    for b in &s.blocked {
        if !t.blocked.contains(b) {
            t.blocked.push(b.clone());
        }
    }
    // It goes through the firewalls of both.
    for f in &s.firewalls {
        if !t.firewalls.contains(f) {
            t.firewalls.push(f.clone());
        }
    }
    t.internet = stricter_way(&t.internet, &s.internet);
    // A network broker holds only so many blocked names and would let the rest through, so with
    // more names there is no internet at all. The same holds for its firewalls.
    let too_many = t.blocked.len() > sealedoff_netbroker::MAX_BLOCKED
        || t.firewalls.len() > crate::firewalls::MAX_IN_PATH;
    if too_many && t.internet != Internet::Airgapped {
        t.internet = Internet::Off;
    }
    if !t.internet.appliances().contains(&ApplianceKind::Vpn) {
        t.vpn = None;
    }
    // A Space that hides who the user is may leave its language untold. Then the throwaway does not
    // tell one either.
    if s.hides() && s.language != t.language {
        t.language = None;
    }
}

/// Returns the websites that both lists allow: each name of one list that is on the other, or under
/// a name on it.
pub(crate) fn on_both(a: &[String], b: &[String]) -> Vec<String> {
    let under = |names: &[String], list: &[String]| -> Vec<String> {
        let on = |n: &&String| sealedoff_netbroker::on_list(list, n);
        names.iter().filter(on).cloned().collect()
    };
    let mut both = under(a, b);
    both.extend(under(b, a));
    both.sort();
    both.dedup();
    both.truncate(sealedoff_protocol::MAX_RULE_NAMES);
    both
}

/// Returns a way to the internet as strict as Incognito's (`own`) and the source Space's. A VPN's
/// file belongs to the source alone, so a throwaway for a Space with a VPN gets no internet rather
/// than another way out.
fn stricter_way(own: &Internet, source: &Internet) -> Internet {
    match (own, source) {
        // A link or a file from an airgapped Space opens in a throwaway that is airgapped too, so
        // that nothing from there ever goes online.
        (Internet::Airgapped, _) | (_, Internet::Airgapped) => Internet::Airgapped,
        (Internet::Off, _) | (_, Internet::Off) => Internet::Off,
        (_, Internet::Normal) => own.clone(),
        (_, Internet::Through(chain)) if chain.contains(&ApplianceKind::Vpn) => Internet::Off,
        // The source's appliances come first, so that Incognito's VPN stays last, as a VPN must.
        (_, Internet::Through(chain)) => {
            let mut both = chain.clone();
            both.extend(own.appliances().iter().filter(|k| !chain.contains(k)));
            // A Pi-hole comes before Tor, whichever of the two brought it.
            both.sort_by_key(|k| *k != ApplianceKind::PiHole);
            Internet::Through(both)
        }
    }
}

impl SpaceManager {
    /// Checks whether `id` is a throwaway, by its id or its record.
    pub fn is_throwaway(&self, id: &str) -> bool {
        id.starts_with(PREFIX) || self.spaces.get(id).is_some_and(|r| r.throwaway)
    }

    /// Checks whether one end of a crossing is a throwaway.
    fn endpoint_is_throwaway(&self, e: &Endpoint) -> bool {
        matches!(e, Endpoint::Space(id) if self.is_throwaway(id))
    }

    /// Checks whether a crossing leaves no line anywhere, because a throwaway is at one of its
    /// ends.
    pub(crate) fn unrecorded(&self, from: &Endpoint, to: &Endpoint) -> bool {
        self.endpoint_is_throwaway(from) || self.endpoint_is_throwaway(to)
    }

    /// Returns the Incognito Space from which throwaways are made: the first one, or `None` if
    /// there is none.
    fn incognito(&self) -> Option<&SpaceRecord> {
        self.spaces
            .values()
            .filter(|r| r.kind == Kind::Incognito && !r.throwaway)
            .min_by_key(|r| r.id != "incognito")
    }

    /// Returns the apps that a new throwaway would have now, which are Incognito's.
    pub fn throwaway_apps(&self) -> Vec<String> {
        match self.incognito() {
            Some(r) => r.apps.clone(),
            None => self
                .template_apps(Self::default_template(Kind::Incognito))
                .into_iter()
                .map(|a| a.id)
                .collect(),
        }
    }

    /// Makes a new throwaway from the first Incognito Space, or from Incognito's defaults if there
    /// is none, and returns its record. It gets Incognito's template, apps, settings and network,
    /// and the lowest free number. It is not started here, and never saved.
    pub fn new_throwaway(&mut self) -> Result<SpaceRecord, EngineError> {
        self.new_throwaway_for(None)
    }

    /// Makes a new throwaway for a link or a file from Space `source`, as strict as that Space and
    /// as Incognito in every setting.
    ///
    /// For a Space without internet, or behind a VPN, the throwaway has no internet; for a Space
    /// behind Tor it gets a Tor gateway of its own. Fails if [`MAX_THROWAWAYS_PER_SPACE`] are open
    /// for the Space already, or if the Mac has too little free memory.
    pub fn new_throwaway_for(&mut self, source: Option<&str>) -> Result<SpaceRecord, EngineError> {
        self.require_terms()?;
        let source = match source {
            Some(id) => Some(self.record(id)?.clone()),
            None => None,
        };
        if let Some(s) = &source {
            let open = self
                .spaces
                .values()
                .filter(|r| r.throwaway && r.opened_for.as_deref() == Some(s.id.as_str()))
                .count();
            if open >= MAX_THROWAWAYS_PER_SPACE {
                return Err(EngineError::TooManyThrowaways(s.name.clone(), open));
            }
        }
        // Check that the Mac has memory for the throwaway and its appliances.
        let incognito = self.incognito().cloned();
        let d = Kind::Incognito.defaults();
        let chain = incognito
            .as_ref()
            .map(|r| r.chain().len())
            .unwrap_or(d.internet.appliances().len()) as u64;
        let (_, memory_mb) = crate::size::automatic(crate::size::Need::Small, self.host);
        let need_mb = memory_mb + chain * crate::appliances::APPLIANCE_MEMORY_MB;
        if let Some(free) = (self.free_memory)() {
            if free < need_mb << 20 {
                return Err(EngineError::NoMemory {
                    free_mb: free >> 20,
                    need_mb,
                });
            }
        }
        // Find the lowest number whose id and name are both free, in the user's language.
        let words = sealedoff_words::Words::load();
        let called =
            |n: u64| sealedoff_words::plain(&words.t("name.throwaway", &[("n", &n.to_string())]));
        let n = (1..)
            .find(|n| {
                !self.spaces.contains_key(&format!("{PREFIX}{n}"))
                    && !self
                        .spaces
                        .values()
                        .any(|r| r.name.to_lowercase() == called(*n).to_lowercase())
            })
            .expect("a free number");
        // Make it from Incognito.
        let mut record = self.like_incognito(incognito.as_ref(), format!("{PREFIX}{n}"), called(n));
        record.opened_for = source.as_ref().map(|s| s.id.clone());
        // Opened for another Space, it gets the stricter of both in every setting.
        if let Some(s) = &source {
            keep_protection(&mut record, s);
        }
        // If it goes through Incognito's VPN, it is lent the VPN's file, in memory only and for as
        // long as it lives.
        if record.internet.appliances().contains(&ApplianceKind::Vpn) {
            if let Some(r) = &incognito {
                self.lend_vpn(&r.id, &record.id)?;
            }
        }
        self.spaces.insert(record.id.clone(), record.clone());
        Ok(record)
    }

    /// Returns a throwaway's record, taken from `incognito` or, without one, from a new Incognito's
    /// defaults. Whatever is not named here stays as in a new record: no password, no kits, no
    /// persona, nothing that outlives it.
    fn like_incognito(
        &self,
        incognito: Option<&SpaceRecord>,
        id: String,
        name: String,
    ) -> SpaceRecord {
        let d = Kind::Incognito.defaults();
        let new = SpaceRecord {
            disposable: true,
            throwaway: true,
            apps: self.throwaway_apps(),
            ..SpaceRecord::new(id, name, Kind::Incognito, d.level, d.color, d.symbol)
        };
        let Some(r) = incognito else {
            return SpaceRecord {
                template: Some(Self::default_template(Kind::Incognito).to_string()),
                internet: d.internet,
                ..new
            };
        };
        let template = r.template.clone();
        SpaceRecord {
            protection: followed(r),
            allowlist: r.allowlist.clone(),
            template: template
                .or_else(|| Some(Self::default_template(Kind::Incognito).to_string())),
            // It gets appliances of its own.
            internet: r.internet.clone(),
            vpn: r.vpn.clone(),
            // What Incognito blocks, and what its Pi-hole lets through. What the source Space's
            // Pi-hole lets through is never taken over.
            blocked: r.blocked.clone(),
            firewalls: r.firewalls.clone(),
            pihole_allowed: r.pihole_allowed.clone(),
            // What the user chose for Incognito.
            size: r.size,
            language: r.language.clone(),
            volume: r.volume,
            ..new
        }
    }

    /// Ends a Space that forgets: stops it, deletes both its disk layers, and drops its key and
    /// what was copied in it. A throwaway also leaves the list of Spaces. A Space that keeps its
    /// files is only locked, with a snapshot as at any lock.
    pub fn forget(&mut self, id: &str, how: Ended) -> Result<(), EngineError> {
        let record = self.record(id)?.clone();
        if !record.disposable {
            return self.lock(id);
        }
        self.clipboard.forget(&Endpoint::Space(id.into()));
        // Its lines in the feed are removed too.
        self.forget_feed(id);
        self.listening_ends_for(id);
        // Nothing of what it did on the network is kept either.
        self.clear_capture(id);
        // A device handed to it goes back before the VM stops (DV-7).
        self.device_back(id, crate::devices::Left::SpaceStopped);
        let stopped = match self.running.remove(id) {
            // Nothing is timed here, because what a Space that forgets does goes into no log.
            Some(mut r) => self.end_run(id, &mut r, true, |_| ()),
            None => Ok(()),
        };
        for layer in [self.root_path(id), self.top_path(id)] {
            match fs::remove_file(layer) {
                // Its key is gone, so nobody can read the file, and the next start deletes it.
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    crate::error::say(format_args!(
                        "a file of a Space that forgets is still there: {e}"
                    ));
                }
                _ => {}
            }
        }
        self.remove_appliance_layers(id, true, &[]);
        self.vpn_in_memory.remove(id);
        if record.throwaway {
            // The console log of its VM goes too; the hosts write it to `logs/` in the state
            // folder.
            let _ = fs::remove_file(self.dir.join("logs").join(format!("{id}.console.log")));
            self.spaces.remove(id);
            if self.rules.forget(&Endpoint::Space(id.into())) {
                self.write_back("rules", Self::save_rules);
            }
        }
        self.ended.push(EndedSpace {
            id: id.to_string(),
            name: record.name,
            throwaway: record.throwaway,
            how,
            at: now(),
        });
        stopped
    }

    /// Returns the Spaces that forget and ended since the last call. The app shows a note for each.
    pub fn take_ended(&mut self) -> Vec<EndedSpace> {
        std::mem::take(&mut self.ended)
    }

    /// Checks whether a Space is paused behind a lock.
    pub fn is_paused(&self, id: &str) -> bool {
        self.state(id) == sealedoff_hypervisor::VmState::Paused
    }

    /// Turns on or off that a Space erases its files each time it stops (SP-3).
    ///
    /// On: its snapshots are deleted now, and its files too unless it runs; then they go when it
    /// stops. Off: what it holds from now on is kept. A running Space's key, until now only in
    /// memory, is stored, and a stopped one gets an empty home under a new key. Its VPN file is
    /// kept as well, for which a stopped Space asks for Touch ID.
    pub fn set_forgets(&mut self, id: &str, on: bool) -> Result<SpaceRecord, EngineError> {
        let record = self.record(id)?.clone();
        if record.throwaway {
            return Err(EngineError::Throwaway(record.name));
        }
        if record.disposable == on {
            return Ok(record);
        }
        // The Mac is on its disk, so erasing that would mean installing it again.
        if record.is_mac() {
            return Err(EngineError::MacOnly(record.name));
        }
        // A Space that forgets holds nothing to protect between uses, so its own password has to be
        // removed first, which takes the password.
        if on && record.own.is_some() {
            return Err(EngineError::OwnPasswordFirst(record.name));
        }
        // This has to happen while its stored key is still the one that opens the file.
        let vpn = if on { None } else { self.vpn_to_keep(id)? };
        self.spaces.get_mut(id).expect("checked above").disposable = on;
        if on {
            let keeps_no_more = self.keep_running_off(id);
            self.save_change(id, record)?;
            if keeps_no_more {
                self.kept_no_more(id);
            }
            // The record is saved, so its old files may go now.
            self.delete_snapshots(id);
            if !self.running.contains_key(id) {
                self.wipe_forgotten(id);
            }
        } else {
            self.keep_from_now(id, record, vpn)?;
        }
        Ok(self.spaces[id].clone())
    }

    /// Makes Space `id`, which forgot until now, keep what it holds: its key is stored, its VPN
    /// file `vpn` is sealed under that key, and the record is saved. If any of it fails, the Space
    /// forgets as `before`, and the key of this run is left in no file.
    fn keep_from_now(
        &mut self,
        id: &str,
        before: SpaceRecord,
        vpn: Option<VpnSetup>,
    ) -> Result<(), EngineError> {
        // Remember the old wraps of its key, to put them back on an error.
        let mut new_vpn = None;
        let wraps = [self.key_path(id), self.fallback_path(id)].map(|p| (fs::read(&p).ok(), p));
        let kept = (|| {
            // Use the key it runs with, or make an empty home under a new one.
            let key = match self.running_key(id) {
                Some(key) => key,
                None => {
                    let key = VolumeKey::generate()?;
                    let top = crate::file_rw(&self.top_path(id), true)?;
                    Layered::create(self.private_base()?, top, &key)?;
                    key
                }
            };
            let mark = self.store_key(id, &key)?;
            if let Some(setup) = &vpn {
                new_vpn = Some(self.write_new_vpn(id, &key, setup)?);
            }
            self.spaces.get_mut(id).expect("checked above").key_mark = mark;
            self.save()
        })();
        // Saved: the new VPN file takes the place of the old one.
        if kept.is_ok() {
            if let Some(new) = &new_vpn {
                crate::error::said(
                    format_args!("{id}: its VPN file was not kept"),
                    fs::rename(new, self.vpn_path(id)),
                );
            }
            self.vpn_in_memory.remove(id);
        } else {
            self.spaces.insert(id.into(), before);
            crate::remove_said(&self.vpn_path(id).with_extension("vpn-new"));
            for (old, path) in &wraps {
                // The new wrap is deleted first, because on a full disk writing the old one over it
                // could fail and leave the new one there.
                crate::remove_said(path);
                if let Some(old) = old {
                    crate::error::said(
                        format_args!("{id}: its stored key was not put back"),
                        crate::write_private(path, old),
                    );
                }
            }
        }
        kept
    }

    /// Deletes what a Space that forgets has left on the disk. The Space must not be running.
    fn wipe_forgotten(&self, id: &str) {
        crate::remove_said(&self.top_path(id));
        crate::remove_said(&self.root_path(id));
        self.remove_appliance_layers(id, true, &[]);
    }

    /// Turns "Open links in a new throwaway" on or off for a Space (PO-3). It is off in a new Space
    /// of any kind.
    pub fn set_links_to_throwaway(&mut self, id: &str, on: bool) -> Result<(), EngineError> {
        let r = self
            .spaces
            .get_mut(id)
            .filter(|r| !r.throwaway)
            .ok_or_else(|| EngineError::NoSuchSpace(id.into()))?;
        let before = r.clone();
        r.links_to_throwaway = on;
        self.save_change(id, before)
    }

    /// Deletes at start what a crash, a quit or a power cut left behind: the disk layers of every
    /// Space that forgets, and every throwaway's files.
    pub(crate) fn sweep_forgotten(&self) {
        for r in self.spaces.values() {
            if r.disposable {
                self.wipe_forgotten(&r.id);
            } else {
                // The root disks of appliances are new at every start.
                self.remove_appliance_layers(&r.id, false, &[]);
            }
        }
        for sub in ["volumes", "logs"] {
            if let Ok(dir) = fs::read_dir(self.dir.join(sub)) {
                for e in dir.flatten() {
                    if e.file_name().to_string_lossy().starts_with(PREFIX) {
                        let _ = fs::remove_file(e.path());
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sealedoff_policy::{Level, Verdict};

    const NETWORKS: [Network; 3] = [Network::None, Network::Allowlist, Network::Direct];
    const VERDICTS: [Verdict; 3] = [Verdict::Block, Verdict::Ask, Verdict::Allow];

    fn record(kind: Kind) -> SpaceRecord {
        let d = kind.defaults();
        let id = d.name.to_lowercase();
        SpaceRecord::new(id, d.name.into(), kind, d.level, d.color, d.symbol)
    }

    /// Checks whether a Space with this record may reach `name`.
    fn reaches(r: &SpaceRecord, name: &str) -> bool {
        let on = |l: &[String]| sealedoff_netbroker::on_list(l, name);
        !on(&r.blocked)
            && match r.settings().network {
                Network::None => false,
                Network::Allowlist => on(&r.allowlist),
                Network::Direct => true,
            }
    }

    fn names(n: &[&str]) -> Vec<String> {
        n.iter().map(|s| s.to_string()).collect()
    }

    /// Returns Spaces with every mix of settings that this test tells apart.
    fn mixed(kind: Kind, allowlist: &[&str], blocked: &[&str]) -> Vec<SpaceRecord> {
        use Internet::*;
        let mut out = Vec::new();
        // Every way to the internet, with every kind of access and every answer for text and files.
        let ways = [
            Normal,
            Off,
            Airgapped,
            Through(vec![ApplianceKind::Tor]),
            Through(vec![ApplianceKind::Vpn]),
            Through(vec![ApplianceKind::Tor, ApplianceKind::Vpn]),
        ];
        for (i, internet) in ways.iter().enumerate() {
            for network in NETWORKS {
                for (j, paste_out) in VERDICTS.into_iter().enumerate() {
                    for (k, files) in VERDICTS.into_iter().enumerate() {
                        // The other settings vary along with these, so that the list does not grow
                        // without end.
                        let odd = (i + j + k) % 2 == 1;
                        let mut r = record(kind);
                        r.internet = internet.clone();
                        r.protection = Settings {
                            network,
                            paste_in: VERDICTS[(j + k) % 3],
                            paste_out,
                            files,
                            sound: odd,
                            clipboard_clears_after: [None, Some(20), Some(40)][(i + k) % 3],
                            ..Level::Everyday.settings()
                        };
                        r.opens = odd.then_some(Unlock::TouchIdEveryOpen);
                        r.without_asking = (i + j) % 3 == 0;
                        r.allowlist = names(allowlist);
                        r.blocked = names(blocked);
                        out.push(r);
                    }
                }
            }
        }
        out
    }

    /// Whatever Incognito was changed to and whatever the source is, a throwaway is never looser
    /// than either in any setting.
    #[test]
    fn a_throwaway_is_as_strict_as_its_source_and_as_incognito_in_every_setting() {
        let sites = [
            "bank.example",
            "login.bank.example",
            "news.example",
            "ads.example",
            "mail.example",
            "other.example",
        ];
        // Incognito in every mix, and Spaces and personas in every mix as the source.
        let ours = mixed(
            Kind::Incognito,
            &["bank.example", "news.example"],
            &["ads.example"],
        );
        let mut sources = mixed(
            Kind::Work,
            &["login.bank.example", "news.example", "mail.example"],
            &["news.example"],
        );
        sources.extend(mixed(Kind::Social, &["bank.example"], &[]));
        for incognito in &ours {
            // Make the throwaway as the engine does.
            let mut made = incognito.clone();
            made.throwaway = true;
            made.protection = followed(incognito);
            (made.opens, made.without_asking) = (None, false);
            for source in &sources {
                let mut t = made.clone();
                keep_protection(&mut t, source);
                let now = t.settings();
                // Compare it with both, setting by setting and website by website.
                for r in [incognito, source] {
                    let s = followed(r);
                    let why = || format!("{:?} from {r:?}: {now:?}", t.internet);
                    assert_eq!(now.stricter(&s), now, "{}", why());
                    for site in sites {
                        assert!(!reaches(&t, site) || reaches(r, site), "{site}: {}", why());
                    }
                    // It goes through every appliance that either of the two goes through, or
                    // nowhere.
                    let through = |k| t.internet.appliances().contains(k);
                    let online = now.network != Network::None;
                    assert!(
                        !online || r.internet.appliances().iter().all(through),
                        "{}",
                        why()
                    );
                    assert!(!r.airgapped() || t.airgapped(), "{}", why());
                }
                t.internet.check().unwrap();
            }
        }
    }

    /// Of two lists of websites, only what both allow stays. A name under a listed one counts as
    /// allowed by it.
    #[test]
    fn a_site_must_be_on_both_lists() {
        let a = names(&["bank.example", "a.news.example", "one.example"]);
        let b = names(&["login.bank.example", "news.example", "two.example"]);
        let both = names(&["a.news.example", "login.bank.example"]);
        assert_eq!(on_both(&a, &b), both);
        assert_eq!(on_both(&b, &a), both);
        assert_eq!(on_both(&a, &a), {
            let mut a = a.clone();
            a.sort();
            a
        });
        assert!(on_both(&a, &[]).is_empty(), "an empty list allows nothing");
        // If only one of the two has a list, that list counts.
        let space = |network, list: &[String]| {
            let mut r = record(Kind::Incognito);
            r.protection = Level::Everyday.settings();
            r.protection.network = network;
            r.allowlist = list.to_vec();
            r
        };
        for (ours, source) in [
            (space(Network::Direct, &[]), space(Network::Allowlist, &a)),
            (space(Network::Allowlist, &a), space(Network::Direct, &b)),
        ] {
            let mut t = ours;
            t.throwaway = true;
            keep_protection(&mut t, &source);
            assert_eq!(t.settings().network, Network::Allowlist);
            assert_eq!(t.allowlist, a);
        }
    }

    /// A broker ignores blocked names beyond its limit, which would open them, so the throwaway
    /// gets no internet.
    #[test]
    fn more_blocked_sites_than_fit_means_no_internet() {
        let many = |tag: &str, n: usize| (0..n).map(|i| format!("{tag}{i}.example")).collect();
        let mut t = record(Kind::Incognito);
        t.protection = Level::Everyday.settings();
        t.blocked = many("a", sealedoff_netbroker::MAX_BLOCKED - 1);
        let mut s = t.clone();
        t.throwaway = true;
        s.blocked = many("b", 1);
        keep_protection(&mut t, &s);
        assert_eq!(t.internet, Internet::Normal);
        s.blocked = many("c", 1);
        keep_protection(&mut t, &s);
        assert_eq!(t.internet, Internet::Off);
    }
}
