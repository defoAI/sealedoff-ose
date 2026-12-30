// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Changes a Space's own settings, and brings each change to the Space if it is running.
//!
//! A change must never leave a Space more open than its record says. So the record is saved before
//! a looser setting takes effect. If it can't be saved, only what became stricter is applied, and
//! it holds until SealedOff ends.
//!
//! How it works:
//! 1. The new setting is put into the Space's record.
//! 2. "Always allow" rules that the setting ends are removed first, then the record is saved.
//! 3. If the Space runs, its sound, its device and its network follow at once. What is part of the
//!    VM itself waits for the next start, and [`Applied`] says so.
//!
//! Where it fits:
//! - Called by the app when the user changes a setting on a Space's page
//!   (`crates/host/src/engine/protection.rs`, `network.rs`), and by the developer's CLI.
//! - What the settings and the levels are, is in the crate `sealedoff_policy`; how a Space opens is
//!   changed in `opening.rs`; the rules are in `rules.rs`.

use crate::{appliances, EngineError, SpaceManager, SpaceRecord};
use sealedoff_policy::{Level, Network, Verdict};

/// How a change to a Space's settings took effect (SP-4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Applied {
    /// Everything changed at once, or the Space is not running and will start with the new
    /// settings.
    Now,
    /// The network rules and every crossing changed at once; the network device itself appears
    /// or disappears at the next start (a Space that started without internet has none until then).
    NetworkDeviceOnNextStart,
    /// A Mac's sound device comes or goes at the next start; any other Space's
    /// sound changes at once.
    SoundOnNextStart,
    /// The Space can be handed a device from its next start, because the socket for devices is part
    /// of the VM. A device it may no longer have is taken away at once.
    DevicesOnNextStart,
}

/// One change to a Space's own settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protect {
    /// What the Space reaches on the internet: anything, only the names on its list, or nothing.
    Internet(Network),
    /// Whether text may be copied out of the Space.
    CopyOut(Verdict),
    /// Whether files may go into and out of the Space.
    Files(Verdict),
    /// Whether the sound its apps play is heard.
    Sound(bool),
    /// Which kinds of device the user may hand to the Space.
    Devices(sealedoff_policy::Devices),
}

/// Returns those of `names` that are valid host names. A gateway refuses a whole list for one name
/// that is not.
pub(crate) fn reachable_names(names: Vec<String>) -> Vec<String> {
    names
        .into_iter()
        .filter(|n| sealedoff_protocol::host_name_ok(n))
        .collect()
}

/// Returns the network broker's policy for a Space's internet access and website list. A Space
/// without internet has no network device; one whose internet is turned off while it runs keeps its
/// device, with a broker that answers nothing.
pub(crate) fn broker_policy(r: &SpaceRecord) -> sealedoff_netbroker::Policy {
    use sealedoff_netbroker::Policy;
    match r.settings().network {
        sealedoff_policy::Network::Direct => Policy::Direct,
        sealedoff_policy::Network::Allowlist => Policy::Allowlist(r.allowlist.clone()),
        sealedoff_policy::Network::None => Policy::Allowlist(Vec::new()),
    }
}

impl SpaceManager {
    /// Gives a Space all of a level's settings at once, for the developer's CLI. The app changes
    /// one setting at a time ([`Self::set_protection`]). Network rules and crossings follow at
    /// once; only adding or removing the network device waits for the next start.
    pub fn set_level(&mut self, id: &str, level: Level) -> Result<Applied, EngineError> {
        let record = self
            .spaces
            .get_mut(id)
            .ok_or_else(|| EngineError::NoSuchSpace(id.into()))?;
        // An airgapped Space's settings are fixed.
        if record.airgapped() {
            return Err(EngineError::Airgapped(record.name.clone()));
        }
        let before = record.clone();
        record.protection = level.settings();
        // "Keep running" ends when the new settings ask before the Space opens.
        let keeps_no_more = self.keep_running_off(id);
        use sealedoff_policy::Kind as Crossing;
        // Save the record. The rules for pastes and files are looked at again, because the level
        // changes both.
        let was_offline = before.protection.network == Network::None;
        let saved = self.keep_settings(id, before, &[Crossing::Paste, Crossing::File]);
        if keeps_no_more {
            self.kept_no_more(id);
        }
        // Bring to the running Space what the record holds now, whether or not it was saved.
        let record = self.spaces[id].clone();
        let applied = self.apply_network(&record, was_offline != (level == Level::NoInternet));
        saved.map(|()| applied)
    }

    /// Saves the changed settings of Space `id`; `before` is its record from before the change. The
    /// "always allow" rules of `kinds` that the new settings end are removed first: if SealedOff is
    /// cut off between the two writes, a rule may be gone, but none outlives its setting. On an
    /// error the Space's record holds the stricter of both ([`SpaceRecord::unless_kept`]), and the
    /// caller applies that to a running Space before it returns the error.
    fn keep_settings(
        &mut self,
        id: &str,
        before: SpaceRecord,
        kinds: &[sealedoff_policy::Kind],
    ) -> Result<(), EngineError> {
        if let Err(e) = self.asks_again(id, kinds) {
            self.not_kept(id, before);
            return Err(e);
        }
        self.save_change(id, before)
    }

    /// Changes one of Space `id`'s own settings. Its internet access, what may leave it and its
    /// sound follow at once; a network device comes at its next start. How the Space opens is
    /// changed by `set_opens`. An airgapped Space's settings never change. On an error, a running
    /// Space still gets whatever the change made stricter, until SealedOff ends, and nothing that
    /// it made looser.
    pub fn set_protection(&mut self, id: &str, change: Protect) -> Result<Applied, EngineError> {
        let record = self
            .spaces
            .get_mut(id)
            .ok_or_else(|| EngineError::NoSuchSpace(id.into()))?;
        if record.airgapped() {
            return Err(EngineError::Airgapped(record.name.clone()));
        }
        // Put the change into the record.
        let old = record.clone();
        let before = record.settings();
        match change {
            Protect::Internet(n) => record.protection.network = n,
            Protect::CopyOut(v) => record.protection.paste_out = v,
            Protect::Files(v) => record.protection.files = v,
            Protect::Sound(on) => record.protection.sound = on,
            Protect::Devices(d) => {
                // A Mac Space has no devices; a Space that forgets may have a drive, never a
                // security key (DV-2).
                if (d.any() && record.is_mac())
                    || (d.keys && (record.disposable || record.throwaway))
                {
                    return Err(EngineError::Device("not for this kind of Space".into()));
                }
                record.protection.devices = d
            }
        }
        // The internet setting alone is to decide the internet access. So if the way to the
        // internet was turned off as well, that goes back to the normal way below.
        let was_off = record.internet == appliances::Internet::Off;
        // Save it, after the rules that this setting may have ended.
        let kinds: &[_] = match change {
            Protect::CopyOut(_) => &[sealedoff_policy::Kind::Paste],
            Protect::Files(_) => &[sealedoff_policy::Kind::File],
            Protect::Internet(_) | Protect::Sound(_) | Protect::Devices(_) => &[],
        };
        let saved = self.keep_settings(id, old, kinds);
        self.sound_follows(id);
        // A device that the Space may no longer have goes back to the Mac at once.
        self.device_follows_settings(id);
        if saved.is_ok() && was_off && matches!(change, Protect::Internet(_)) {
            self.set_internet(id, appliances::Internet::Normal)?;
        }
        let record = self.spaces[id].clone();
        let now = record.settings();
        // Going offline takes effect at once (its link answers nothing); coming online needs a
        // network device, which a Space that started offline gets at its next start.
        let device = before.network == Network::None
            && now.network != Network::None
            && self.running.get(id).is_some_and(|r| r.net.is_none());
        let applied = self.apply_network(&record, device);
        saved?;
        // A running Space without the socket for devices gains it only at its next start.
        let socket = now.devices.any() && self.running.get(id).is_some_and(|r| !r.socket);
        // Say which part of the change, if any, waits for the next start.
        Ok(
            if before.sound != now.sound && self.running.get(id).is_some_and(|r| r.mac) {
                Applied::SoundOnNextStart
            } else if socket && matches!(change, Protect::Devices(_)) {
                Applied::DevicesOnNextStart
            } else {
                applied
            },
        )
    }

    /// Sets the names that a Space with a website list may reach (NW-1, NW-3), at once. Names that
    /// are not host names are left out. On an error the Space reaches only the names on both the
    /// old and the new list, until SealedOff ends.
    pub fn set_allowlist(&mut self, id: &str, names: Vec<String>) -> Result<(), EngineError> {
        let names = reachable_names(names);
        if names.len() > sealedoff_protocol::MAX_RULE_NAMES {
            return Err(EngineError::TooManyWebsites(
                sealedoff_protocol::MAX_RULE_NAMES,
            ));
        }
        let record = self
            .spaces
            .get_mut(id)
            .ok_or_else(|| EngineError::NoSuchSpace(id.into()))?;
        let before = record.clone();
        record.allowlist = names;
        let saved = self.save_change(id, before);
        let record = self.record(id)?.clone();
        self.apply_network(&record, false);
        saved
    }

    /// Checks whether Space `id` is running without a network device; it can get one only at its
    /// next start.
    pub(crate) fn waits_for_network(&self, id: &str) -> bool {
        self.running.get(id).is_some_and(|r| r.net.is_none())
    }

    /// Brings a changed internet setting to a Space that runs, and returns whether the change waits
    /// for the next start. `device_changes` says that the Space's network device would have to be
    /// added or removed.
    pub(crate) fn apply_network(&mut self, record: &SpaceRecord, device_changes: bool) -> Applied {
        let Some(running) = self.running.get(&record.id) else {
            return Applied::Now;
        };
        // "No internet" is cut on the Mac, whatever appliances stand behind the link.
        if let Some(n) = &running.net {
            n.set_offline(record.settings().network == Network::None);
        }
        // With appliances, the one nearest the Space enforces the Space's rules.
        if let Some(chain) = &running.chain {
            chain.rules(appliances::rules_of(&broker_policy(record)));
        } else if let Some(n) = &running.net {
            n.set_policy(broker_policy(record));
        }
        if device_changes {
            Applied::NetworkDeviceOnNextStart
        } else {
            Applied::Now
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::appliances::Internet;
    use crate::kinds::Kind;
    use crate::microphone::Microphone;
    use crate::testkit::{can_write, manager};
    use crate::{net, Endpoint};
    use sealedoff_policy::{Kind as Crossing, Unlock};
    use std::os::unix::net::UnixDatagram;

    /// Starts the Space Work with a network link, and returns the VM's end of that link.
    fn work(m: &mut SpaceManager) -> UnixDatagram {
        m.create(Kind::Work, None).unwrap();
        m.start("work").unwrap();
        let (ours, theirs) = UnixDatagram::pair().unwrap();
        let link = net::start("t", ours, net::Upstream::Nothing, net::Gate::Open).unwrap();
        m.running.get_mut("work").unwrap().net = Some(link);
        theirs
    }

    fn offline(m: &SpaceManager) -> bool {
        m.running["work"].net.as_ref().unwrap().offline()
    }

    /// On a disk with no room for the record, what was to be closed is closed, both in the record
    /// and in the running Space, and what was to be opened stays closed.
    #[test]
    fn a_setting_that_cannot_be_written_is_the_stricter_one() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let _vm = work(&mut m);
        let set = |m: &mut SpaceManager, c| m.set_protection("work", c);
        set(&mut m, Protect::Internet(Network::Direct)).unwrap();
        set(&mut m, Protect::CopyOut(Verdict::Allow)).unwrap();
        assert!(!offline(&m));
        can_write(dir.path(), "spaces.json", false);
        assert!(set(&mut m, Protect::Internet(Network::None)).is_err());
        assert!(offline(&m), "turned off on a full disk, it is off");
        assert_eq!(m.space("work").unwrap().settings().network, Network::None);
        assert!(set(&mut m, Protect::Internet(Network::Direct)).is_err());
        assert!(offline(&m), "nothing opens that is not kept");
        assert!(set(&mut m, Protect::CopyOut(Verdict::Block)).is_err());
        assert!(set(&mut m, Protect::CopyOut(Verdict::Ask)).is_err());
        let s = m.space("work").unwrap().settings();
        assert_eq!((s.network, s.paste_out), (Network::None, Verdict::Block));
        can_write(dir.path(), "spaces.json", true);
        set(&mut m, Protect::Internet(Network::Direct)).unwrap();
        assert!(!offline(&m));

        // The same for a change of the way to the internet, and for a whole level.
        can_write(dir.path(), "spaces.json", false);
        assert!(m.set_internet("work", Internet::Off).is_err());
        assert_eq!(m.space("work").unwrap().internet, Internet::Off);
        assert!(m.set_internet("work", Internet::Normal).is_err());
        assert_eq!(m.space("work").unwrap().internet, Internet::Off);
        can_write(dir.path(), "spaces.json", true);
        m.set_internet("work", Internet::Normal).unwrap();
        can_write(dir.path(), "spaces.json", false);
        assert!(m.set_level("work", Level::NoInternet).is_err());
        assert!(offline(&m));
        can_write(dir.path(), "spaces.json", true);
    }

    /// While the record can't be written, every change is refused. Of those that protect the Space
    /// the stricter value holds, and everything else is as it was.
    #[test]
    fn what_else_protects_a_space_is_the_stricter_one_too_and_the_rest_is_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        m.create(Kind::Work, None).unwrap();
        let list = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        m.set_allowlist("work", list(&["a.example", "b.example"]))
            .unwrap();
        m.block_site("work", "c.example").unwrap();
        m.set_microphone("work", Microphone::Ask).unwrap();
        m.set_opens("work", Unlock::WithSealedOff).unwrap();
        let before = m.space("work").unwrap().clone();
        can_write(dir.path(), "spaces.json", false);
        assert!(m
            .set_allowlist("work", list(&["b.example", "d.example"]))
            .is_err());
        assert!(m.unblock_site("work", "c.example").is_err());
        assert!(m.block_site("work", "e.example").is_err());
        assert!(m.set_microphone("work", Microphone::Block).is_err());
        assert!(m.set_microphone("work", Microphone::Ask).is_err());
        assert!(m.set_opens("work", Unlock::TouchIdEveryOpen).is_err());
        assert!(m.set_look("work", Some("Office"), None, None).is_err());
        assert!(m.set_cpus("work", Some(1)).is_err());
        assert!(m.set_links_to_throwaway("work", true).is_err());
        // The stricter of each pair holds.
        let mut now = m.space("work").unwrap().clone();
        assert_eq!(now.allowlist, ["b.example"]);
        assert_eq!(now.blocked, ["c.example", "e.example"]);
        assert_eq!(now.microphone, Some(Microphone::Block));
        assert_eq!(now.opens, Some(Unlock::TouchIdEveryOpen));
        now.allowlist = before.allowlist.clone();
        now.blocked = before.blocked.clone();
        (now.microphone, now.opens) = (before.microphone, before.opens);
        assert_eq!(now, before, "and nothing else changed");
        // A Space that could not be written to the record is not made either, nor its disk or key.
        assert!(m.create(Kind::Money, None).is_err());
        assert!(m.space("money").is_none());
        assert!(!m.top_path("money").exists() && !m.key_path("money").exists());
        // A Space that was to start keeping its files goes on forgetting, and opens as before.
        can_write(dir.path(), "spaces.json", true);
        let id = m.create(Kind::Incognito, None).unwrap().id;
        m.start(&id).unwrap();
        let wrap = std::fs::read(m.key_path(&id)).unwrap();
        can_write(dir.path(), "spaces.json", false);
        assert!(m.set_forgets(&id, false).is_err());
        assert!(m.space(&id).unwrap().disposable);
        assert_eq!(std::fs::read(m.key_path(&id)).unwrap(), wrap);
        can_write(dir.path(), "spaces.json", true);
    }

    /// An "always allow" is removed before the setting that ends it is written, and none is given
    /// when it can't be saved.
    #[test]
    fn a_rule_that_cannot_be_written_allows_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        m.create(Kind::Work, None).unwrap();
        m.create(Kind::Money, None).unwrap();
        let (from, to) = (
            Endpoint::Space("work".into()),
            Endpoint::Space("money".into()),
        );
        let always =
            |m: &mut SpaceManager| m.always_allow(Crossing::Paste, from.clone(), to.clone());
        m.set_protection("work", Protect::CopyOut(Verdict::Allow))
            .unwrap();
        can_write(dir.path(), "rules.json", false);
        assert!(always(&mut m).is_err());
        assert!(!m.always_allowed(Crossing::Paste, &from, &to));
        can_write(dir.path(), "rules.json", true);
        always(&mut m).unwrap();
        can_write(dir.path(), "rules.json", false);
        assert!(m
            .set_protection("work", Protect::CopyOut(Verdict::Ask))
            .is_err());
        assert!(!m.always_allowed(Crossing::Paste, &from, &to));
        assert_eq!(m.space("work").unwrap().settings().paste_out, Verdict::Ask);
        drop(m);
        // Neither was written, so after a restart both are as they were.
        can_write(dir.path(), "rules.json", true);
        let m = manager(dir.path());
        assert!(m.always_allowed(Crossing::Paste, &from, &to));
        assert_eq!(
            m.space("work").unwrap().settings().paste_out,
            Verdict::Allow
        );
    }
}
