// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps the user's firewalls, and which Spaces go through which.
//!
//! A firewall is made once and used by any number of Spaces. A Space can go through several, and
//! every one of them has to allow a connection. The rules are enforced by a small VM in front of the
//! Space, the first of its appliances.
//!
//! How it works:
//! - All firewalls are one sealed record, `firewalls.json`. If its seal does not hold, each firewall
//!   keeps what it blocks and loses what it allows, so that a changed file can only close things.
//! - A change replaces a whole firewall at once, so a running Space never has half of it. A caller
//!   can say which version it looked at, and is refused if the firewall has changed since.
//! - A Space's own record holds the ids of its firewalls. If one of them is gone, the Space stays
//!   offline: it was meant to be held back by something that nobody can read any more.
//!
//! The files beside this one: `typed.rs` reads what a person typed, and `view.rs` describes a
//! firewall for the screens and commands.
//!
//! Where it fits:
//! - What a firewall is and decides is in `crates/firewall`. `appliances/chain.rs` starts the VM
//!   with the lists from here, and `appliances/guard.rs` gives it new ones while it runs.
//! - Called by `crates/host/src/engine/firewalls.rs` for the app, by `crates/host/src/control` for
//!   an assistant, and by `crates/cli/src/firewalls.rs`.

pub mod typed;
pub mod view;

use crate::appliances::BadChain;
use crate::{Applied, EngineError, SpaceManager, SpaceRecord};
pub use sealedoff_firewall::{
    loosens, Action, Around, Basic, By, Firewall, Line, List, Place, Ports, Refused, Rule, To,
    Traffic, MAX_IN_PATH,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
pub use typed::Wrong;

/// The sealed record of all firewalls.
const RECORD: &str = "firewalls.json";
/// The most firewalls there can be.
pub const MAX_FIREWALLS: usize = 64;
/// The longest note of a rule, in characters.
pub const MAX_NOTE: usize = 80;
/// The line, in the feed and on the screen, that says that this version can't read the firewalls.
const UNREADABLE: &str = "feed.safety.unreadable.firewalls";

/// A firewall as it is kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    /// Raised by every change.
    pub version: u64,
    /// The lowest id that no rule of this firewall ever had.
    next_rule: u32,
    pub firewall: Firewall,
}

/// What happened when a user tried a connection, without anything being sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tried {
    /// Whether it would go out: the Space's own settings and every firewall allow it.
    pub allowed: bool,
    /// Whether the Space's own settings allow it: its internet access, its list of websites and
    /// the websites it blocks. `None` when a firewall was tried by itself.
    pub own: Option<bool>,
    /// Whether it goes to the local network or this Mac, which no Space ever reaches.
    pub local: bool,
    /// What each firewall says.
    pub firewalls: Vec<Said>,
}

/// What one firewall says about a connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Said {
    pub id: String,
    pub name: String,
    pub allows: bool,
    pub by: By,
    /// What would decide the other way if the name turned out to lead to one of these addresses.
    pub unless: Vec<(By, Place)>,
}

/// Returns the firewall `f` with everything it allows taken out.
fn at_its_safest(f: &mut Firewall) {
    f.start = Action::Block;
    f.on.clear();
    f.allow.clear();
    f.rules.retain(|r| r.action == Action::Block);
}

impl From<Refused> for Wrong {
    fn from(r: Refused) -> Wrong {
        match r {
            Refused::AllowsAll(_) => Wrong::AllowsAll,
            Refused::Rules => Wrong::TooManyRules,
            Refused::Sites => Wrong::TooManySites,
            Refused::SameId(n) => Wrong::SameId(n),
        }
    }
}

/// Returns whether a Space can never reach `to`, whatever its firewalls say.
fn is_local(to: To<'_>) -> bool {
    let name = |n: &str| {
        let parts = ["local", "localhost"];
        !n.contains('.') || parts.iter().any(|p| n.ends_with(&format!(".{p}")))
    };
    to.name.is_some_and(name) || to.ip.is_some_and(sealedoff_netbroker::is_forbidden)
}

impl SpaceManager {
    /// Reads the firewalls at start.
    pub(crate) fn load_firewalls(&mut self) {
        let (kept, again) = match self.root.read(RECORD) {
            crate::sealed::Record::Missing => (BTreeMap::new(), false),
            crate::sealed::Record::Trusted(b) => match serde_json::from_slice(&b) {
                Ok(k) => (k, false),
                Err(e) => {
                    self.keep_aside(RECORD, UNREADABLE, &e);
                    (BTreeMap::new(), true)
                }
            },
            crate::sealed::Record::Untrusted(b) => {
                self.distrusted.push("firewalls");
                let mut kept: BTreeMap<String, Kept> = b
                    .and_then(|b| serde_json::from_slice(&b).ok())
                    .unwrap_or_default();
                for k in kept.values_mut() {
                    at_its_safest(&mut k.firewall);
                    k.version += 1;
                }
                (kept, true)
            }
        };
        self.firewalls = kept;
        // A record from outside could hold what the engine would never have written.
        self.firewalls
            .retain(|id, k| crate::slug(id) == *id && !id.is_empty() && k.firewall.check().is_ok());
        if again {
            self.write_back("firewalls", Self::save_firewalls);
        }
    }

    /// Writes the firewalls to their sealed record.
    fn save_firewalls(&self) -> Result<(), EngineError> {
        self.root
            .write(RECORD, &serde_json::to_vec_pretty(&self.firewalls)?)?;
        Ok(())
    }

    /// Returns every firewall with its id.
    pub fn firewalls(&self) -> impl Iterator<Item = (&str, &Kept)> {
        self.firewalls.iter().map(|(id, k)| (id.as_str(), k))
    }

    /// Returns firewall `id`.
    pub fn firewall(&self, id: &str) -> Result<&Kept, EngineError> {
        self.firewalls
            .get(id)
            .ok_or_else(|| Wrong::NoFirewall(id.into()).into())
    }

    /// Returns the Spaces that go through firewall `id`.
    pub fn uses_firewall(&self, id: &str) -> Vec<&SpaceRecord> {
        let uses = |r: &&SpaceRecord| !r.setup && r.firewalls.iter().any(|f| f == id);
        self.spaces.values().filter(uses).collect()
    }

    /// Returns the lists that Space `r`'s connections are judged by. Fails if one of its firewalls
    /// is gone.
    pub(crate) fn lists_of(&self, r: &SpaceRecord) -> Result<Vec<List>, EngineError> {
        r.firewalls
            .iter()
            .map(|id| Ok(self.firewall(id)?.firewall.list()))
            .collect()
    }

    /// Checks that `f` can be kept as firewall `id`, or as a new one: its name, its size and what
    /// its rules are about.
    pub fn may_be_firewall(&self, id: Option<&str>, f: &Firewall) -> Result<(), EngineError> {
        let one_line = |t: &str, most| sealedoff_spacefile::words::name(t, most);
        if !one_line(&f.name, crate::look::MAX_NAME) {
            return Err(Wrong::Name.into());
        }
        let same = |k: &Kept| k.firewall.name.to_lowercase() == f.name.to_lowercase();
        if self
            .firewalls
            .iter()
            .any(|(other, k)| Some(other.as_str()) != id && same(k))
        {
            return Err(Wrong::NameTaken(f.name.clone()).into());
        }
        if !f
            .rules
            .iter()
            .all(|r| r.note.is_empty() || one_line(&r.note, MAX_NOTE))
        {
            return Err(Wrong::Note.into());
        }
        f.check().map_err(Wrong::from)?;
        // A file that somebody wrote by hand comes here without having been typed anywhere.
        let places = f.allow.iter().chain(&f.block);
        match places
            .chain(f.rules.iter().map(|r| &r.to))
            .find_map(typed::ending)
        {
            Some(n) => Err(Wrong::Ending(n).into()),
            None => Ok(()),
        }
    }

    /// Checks that the lists of Space `r` can be sent to its appliance, if firewall `id` were `f`.
    fn lists_fit(&self, r: &SpaceRecord, id: &str, f: &Firewall) -> Result<(), EngineError> {
        let mut lists = Vec::new();
        for x in &r.firewalls {
            match x == id {
                true => lists.push(f.list()),
                false => lists.extend(self.firewalls.get(x).map(|k| k.firewall.list())),
            }
        }
        match sealedoff_protocol::firewalls_ok(&lists) {
            true => Ok(()),
            false => Err(Wrong::TooLong(r.name.clone()).into()),
        }
    }

    /// Makes a firewall, and returns its id. No Space uses it yet. The id is made from the name,
    /// and stays when the name changes.
    pub fn make_firewall(&mut self, mut f: Firewall) -> Result<String, EngineError> {
        self.require_terms()?;
        self.may_be_firewall(None, &f)?;
        if self.firewalls.len() >= MAX_FIREWALLS {
            return Err(Wrong::TooManyFirewalls.into());
        }
        let slug = match crate::slug(&f.name) {
            s if s.is_empty() => "firewall".to_string(),
            s => s,
        };
        // An id that a Space still names is not used again, or the Space would go through this one.
        let taken = |id: &String| {
            self.firewalls.contains_key(id)
                || self.spaces.values().any(|r| r.firewalls.contains(id))
        };
        let id = std::iter::once(slug.clone())
            .chain((2..).map(|n| format!("{slug}-{n}")))
            .find(|id| !taken(id))
            .expect("the numbers do not end");
        let mut next_rule = 1;
        f.number(&mut next_rule);
        let kept = Kept {
            version: 1,
            next_rule,
            firewall: f,
        };
        self.firewalls.insert(id.clone(), kept);
        if let Err(e) = self.save_firewalls() {
            self.firewalls.remove(&id);
            return Err(e);
        }
        self.note_of_mac("feed.firewall.made");
        Ok(id)
    }

    /// Replaces firewall `id` with `f` for every Space that goes through it, at once. Open
    /// connections that it no longer allows are cut. With `seen`, this is refused if the firewall is
    /// not at that version any more. Returns the version it has now.
    pub fn change_firewall(
        &mut self,
        id: &str,
        seen: Option<u64>,
        mut f: Firewall,
    ) -> Result<u64, EngineError> {
        self.require_terms()?;
        let before = self.firewall(id)?.clone();
        if seen.is_some_and(|v| v != before.version) {
            return Err(Wrong::Changed.into());
        }
        self.may_be_firewall(Some(id), &f)?;
        for r in self
            .spaces
            .values()
            .filter(|r| r.firewalls.iter().any(|x| x == id))
        {
            self.lists_fit(r, id, &f)?;
        }
        let mut next_rule = before.next_rule;
        f.number(&mut next_rule);
        if f == before.firewall {
            return Ok(before.version);
        }
        let version = before.version + 1;
        let now = Kept {
            version,
            next_rule,
            firewall: f,
        };
        self.firewalls.insert(id.into(), now);
        if let Err(e) = self.save_firewalls() {
            self.firewalls.insert(id.into(), before);
            return Err(e);
        }
        self.judge_running(id);
        self.note_of_mac("feed.firewall.changed");
        Ok(version)
    }

    /// Tells the watch on Space `id`'s link which firewalls it goes through, so that it can say
    /// which of them stopped something.
    pub(crate) fn watch_path(&self, id: &str) {
        let net = self.running.get(id).and_then(|x| x.net.as_ref());
        if let (Some(net), Some(r)) = (net, self.spaces.get(id)) {
            let path = r
                .firewalls
                .iter()
                .filter_map(|f| Some((f.clone(), self.firewalls.get(f)?.firewall.clone())))
                .collect();
            let mut watch = net.watch.lock().unwrap_or_else(|e| e.into_inner());
            watch.set_path(path);
        }
    }

    /// Gives every running Space that goes through firewall `id` its lists as they are now.
    fn judge_running(&self, id: &str) {
        for r in self.uses_firewall(id) {
            self.watch_path(&r.id);
            let chain = self.running.get(&r.id).and_then(|x| x.chain.as_ref());
            if let (Some(c), Ok(lists)) = (chain, self.lists_of(r)) {
                c.firewalls(lists);
            }
        }
    }

    /// Deletes firewall `id`, and takes it out of the path of every Space. Those Spaces can then
    /// reach what only this firewall stopped. With `only_if_unused`, a firewall that a Space goes
    /// through is not deleted.
    pub fn delete_firewall(&mut self, id: &str, only_if_unused: bool) -> Result<(), EngineError> {
        self.firewall(id)?;
        let users: Vec<String> = self
            .spaces
            .values()
            .filter(|r| r.firewalls.iter().any(|f| f == id))
            .map(|r| r.id.clone())
            .collect();
        if only_if_unused && !users.is_empty() {
            return Err(Wrong::InUse.into());
        }
        for space in users {
            let left = self.record(&space)?.firewalls.clone();
            let left = left.into_iter().filter(|f| f != id).collect();
            self.set_firewalls(&space, left)?;
        }
        let kept = self.firewalls.remove(id);
        if let (Err(e), Some(k)) = (self.save_firewalls(), kept) {
            self.firewalls.insert(id.into(), k);
            return Err(e);
        }
        self.note_of_mac("feed.firewall.deleted");
        Ok(())
    }

    /// Sets which firewalls Space `id` goes through. A running Space changes at once: with its first
    /// firewall it is offline until the appliance is ready and checked.
    pub fn set_firewalls(
        &mut self,
        id: &str,
        firewalls: Vec<String>,
    ) -> Result<Applied, EngineError> {
        let record = self.record(id)?.clone();
        let mut new: Vec<String> = Vec::new();
        for f in firewalls {
            // One that is gone may stay named, so that taking out another does not open the Space.
            if !record.firewalls.contains(&f) {
                self.firewall(&f)?;
            }
            if !new.contains(&f) {
                new.push(f);
            }
        }
        if new.len() > MAX_IN_PATH {
            return Err(Wrong::TooManyInPath.into());
        }
        if record.airgapped() && !new.is_empty() {
            return Err(EngineError::Airgapped(record.name));
        }
        // The checks of a chain run in the Space's agent, which a Mac Space does not have.
        if record.is_mac() && !new.is_empty() {
            return Err(EngineError::MacNoAppliances(record.name));
        }
        if new == record.firewalls {
            return Ok(Applied::Now);
        }
        let mut then = record.clone();
        then.firewalls = new.clone();
        if then.chain().len() > crate::appliances::MAX_CHAIN {
            return Err(BadChain::Length.into());
        }
        self.lists_fit(&then, "", &Firewall::new("", Action::Block))?;
        self.spaces.get_mut(id).expect("found above").firewalls = new;
        let saved = self.save_change(id, record.clone());
        // When saving failed, the Space keeps the firewalls of both, and those must take effect.
        let now = self.record(id)?.clone();
        let applied = match now.chain() == record.chain() {
            // The same appliances stay, with other lists.
            true => {
                let chain = self.running.get(id).and_then(|x| x.chain.as_ref());
                match (chain, self.lists_of(&now)) {
                    (Some(c), Ok(lists)) => c.firewalls(lists),
                    // One is missing, or the chain did not start: begin again, which says so.
                    _ if self.running.contains_key(id) && !now.firewalls.is_empty() => {
                        self.restart_chain(id)
                    }
                    _ => {}
                }
                Applied::Now
            }
            false => self.internet_follows(id),
        };
        self.watch_path(id);
        saved?;
        if !now.throwaway {
            self.note_of_space("feed.firewall.path", id);
        }
        Ok(applied)
    }

    /// Says what firewall `id` would do with a connection to `to`. Nothing is sent or looked up.
    pub fn try_firewall(&self, id: &str, to: To<'_>) -> Result<Tried, EngineError> {
        let said = self.says(id, to)?;
        let local = is_local(to);
        Ok(Tried {
            allowed: said.allows && !local,
            own: None,
            local,
            firewalls: vec![said],
        })
    }

    /// Says what would become of a connection of Space `id` to `to`. Nothing is sent or looked up.
    pub fn try_connection(&self, id: &str, to: To<'_>) -> Result<Tried, EngineError> {
        let r = self.record(id)?;
        let own = self.own_settings_allow(r, to);
        let local = is_local(to);
        let firewalls: Vec<Said> = r
            .firewalls
            .iter()
            .map(|f| self.says(f, to))
            .collect::<Result<_, _>>()?;
        Ok(Tried {
            allowed: own && !local && firewalls.iter().all(|f| f.allows),
            own: Some(own),
            local,
            firewalls,
        })
    }

    /// Returns what firewall `id` says about a connection to `to`.
    fn says(&self, id: &str, to: To<'_>) -> Result<Said, EngineError> {
        let f = &self.firewall(id)?.firewall;
        let (action, by) = f.judge(to);
        // A name that may not be looked up leads nowhere, whatever a later rule for addresses says.
        let found = to.name.is_none_or(|n| f.list().may_look_up(n));
        Ok(Said {
            id: id.into(),
            name: f.name.clone(),
            allows: action.allows() && found,
            by,
            unless: f.unless(to),
        })
    }

    /// Returns whether Space `r`'s own settings allow a connection to `to`: its internet access, its
    /// list, and what it blocks.
    fn own_settings_allow(&self, r: &SpaceRecord, to: To<'_>) -> bool {
        use sealedoff_policy::Network;
        let on = |list: &[String]| {
            to.name
                .is_some_and(|n| sealedoff_netbroker::on_list(list, n))
        };
        !on(&r.blocked)
            && match r.settings().network {
                Network::None => false,
                Network::Allowlist => on(&r.allowlist),
                Network::Direct => true,
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_firewall_at_its_safest_only_blocks() {
        let mut f = Firewall::new("x", Action::Allow);
        f.set_site("a.example".parse().unwrap(), Some(Action::Allow));
        f.set_site("b.example".parse().unwrap(), Some(Action::Block));
        f.start = Action::Block;
        f.set_traffic(Traffic::Web, true);
        at_its_safest(&mut f);
        for name in ["a.example", "b.example", "c.example"] {
            assert!(!f.list().may_look_up(name), "{name}");
        }
        assert_eq!(f.block.len(), 1);
    }

    #[test]
    fn what_no_space_reaches_is_known() {
        let to = |name, ip: Option<&str>| To {
            name,
            ip: ip.map(|i| i.parse().unwrap()),
            port: 80,
        };
        for local in [
            "192.168.1.20",
            "10.0.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
        ] {
            assert!(is_local(to(None, Some(local))), "{local}");
        }
        for name in ["printer.local", "router", "localhost"] {
            assert!(is_local(to(Some(name), None)), "{name}");
        }
        assert!(!is_local(to(Some("example.org"), None)));
        assert!(!is_local(to(None, Some("203.0.113.9"))));
    }
}
