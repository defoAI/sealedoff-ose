// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The firewall: which rules hold for which Space.
//!
//! There is one firewall, and nothing else in SealedOff decides what a Space may connect to. Its
//! rules belong to one Space or to every Space. Those for every Space only block, and a Space can
//! leave them out.
//!
//! How it works:
//! - A Space's rules are made from its record: its internet access, the websites it allows and
//!   blocks, its exact rules. What is blocked for every Space is one sealed record of its own.
//! - Every change is a [`Plan`]: what the rules would be. [`SpaceManager::would_open`] compares it with
//!   what holds now and names each Space that could reach more. So nobody has to know which kinds of
//!   change can open something.
//! - [`SpaceManager::rules_stamp`] names a state of the rules. A yes counts only for the state that
//!   the user was shown.
//! - If the record of the rules for every Space can't be read, what it blocked is unknown. Then the
//!   Spaces that follow it are offline until the user has set it again.
//!
//! The files beside this one: `typed.rs` reads what a person typed, and `view.rs` describes the rules
//! for the screens and commands.
//!
//! Where it fits:
//! - What the rules decide is in `crates/firewall`. `net.rs` and `appliances/guard.rs` hand them to
//!   what enforces them, while a Space runs.
//! - Called by `crates/host/src/engine/firewall.rs` for the app, by `crates/host/src/control` for an
//!   assistant, and by `crates/cli/src/firewall.rs`.

pub mod typed;
pub mod view;

use crate::{EngineError, SpaceManager, SpaceRecord};
pub use sealedoff_firewall::{
    is_under, number, opened, Action, By, Every, Opened, Place, Ports, Reach, Refused, Rule, Rules,
    To, Traffic, MAX_RULES, MAX_SITES,
};
use sealedoff_policy::Network;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
pub use typed::Wrong;

/// The sealed record of what is blocked for every Space.
const RECORD: &str = "firewall.json";
/// The most characters in a rule's note.
pub const MAX_NOTE: usize = 80;
/// The line, in the feed and on the screen, that says that this version can't read the rules.
const UNREADABLE: &str = "feed.safety.unreadable.firewall";

/// What is blocked for every Space, as it is kept.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    pub every: Every,
    /// The record could not be read, so what was blocked is not known. The Spaces that follow it are
    /// offline until it is set again.
    #[serde(default)]
    pub lost: bool,
}

/// What a Space's own part of the rules would be.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Own {
    pub allow: Vec<String>,
    pub block: Vec<String>,
    pub rules: Vec<Rule>,
    /// Whether what is blocked for every Space is blocked here too.
    pub follow: bool,
}

/// A change of the rules that nobody has made yet. What is not in it stays.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    #[serde(default)]
    pub every: Option<Every>,
    /// By the Space's id.
    #[serde(default)]
    pub spaces: BTreeMap<String, Own>,
}

/// A Space that could reach more after a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opens {
    pub space: String,
    pub opened: Opened,
}

/// What would become of a connection. Nothing was sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tried {
    pub allowed: bool,
    pub by: By,
    /// Whether it goes to the local network or this Mac, which no Space ever reaches.
    pub local: bool,
    /// The addresses for which a rule would decide the other way, if the name led there.
    pub unless: Vec<(u32, Place)>,
}

/// The rules of a Space as they were when a throwaway was opened from it, or when a change could not
/// be saved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limit {
    pub rules: Rules,
    /// Whether what is blocked for every Space holds in it too.
    pub follow: bool,
}

impl From<Refused> for Wrong {
    fn from(r: Refused) -> Wrong {
        match r {
            Refused::Everything(_) | Refused::AllowsForAll(_) => Wrong::Everything,
            Refused::Rules => Wrong::TooManyRules,
            Refused::Sites => Wrong::TooManySites,
            Refused::SameId(n) => Wrong::SameId(n),
        }
    }
}

/// Returns whether no Space can ever reach `to`, whatever its rules say.
pub fn is_local(to: To<'_>) -> bool {
    to.name.is_some_and(|n| !sealedoff_netbroker::may_ask(n))
        || to.ip.is_some_and(sealedoff_netbroker::is_forbidden)
}

/// Returns `r`'s own part of the rules, without what is blocked for every Space.
fn own_rules(r: &SpaceRecord) -> Rules {
    let mut rules = Rules::new(match r.settings().network {
        Network::Direct => Reach::Any,
        Network::Allowlist => Reach::Listed,
        Network::None => Reach::Nothing,
    });
    rules.allow = r.allowlist.clone();
    rules.block = r.blocked.clone();
    // Its own names come first: the first rule that fits decides, so nothing after them opens one.
    rules.rules = crate::startup::own_names(r);
    rules.rules.extend(r.rules.iter().cloned());
    rules
}

/// Returns `list` without what no list may hold, in one form and once each. A block for a name in an
/// odd form is never dropped: it is kept as it is, and simply fits nothing.
fn tidy(list: &mut Vec<String>) {
    list.sort();
    list.dedup();
}

impl SpaceRecord {
    /// Returns its rules as a limit for another Space, or for itself after a failed save.
    pub(crate) fn as_limit(&self) -> Limit {
        let mut rules = own_rules(self);
        let more = self.limits.iter().map(|l| l.rules.clone());
        rules.limits.extend(more);
        Limit {
            rules,
            follow: self.follow,
        }
    }

    /// Brings a record from before there was one firewall into its form. Then a block always won.
    /// Now the website that is named most exactly wins, so an allowed one under a blocked one would
    /// open. It did nothing before, and is taken out.
    pub(crate) fn one_firewall(&mut self) {
        if self.exact_wins {
            return;
        }
        let blocked = self.blocked.clone();
        self.allowlist
            .retain(|a| !blocked.iter().any(|b| is_under(b, a)));
        self.exact_wins = true;
    }
}

impl SpaceManager {
    /// Reads what is blocked for every Space, at start.
    pub(crate) fn load_firewall(&mut self) {
        let lost = Kept {
            every: Every::default(),
            lost: true,
        };
        let (kept, again) = match self.root.read(RECORD) {
            crate::sealed::Record::Missing => (Kept::default(), false),
            crate::sealed::Record::Trusted(b) => match serde_json::from_slice(&b) {
                Ok(k) => (k, false),
                Err(e) => {
                    self.keep_aside(RECORD, UNREADABLE, &e);
                    (lost, true)
                }
            },
            // A record that was changed from outside may have lost blocks, and nobody can say which.
            crate::sealed::Record::Untrusted(b) => {
                self.distrusted.push("firewall");
                let read = b.and_then(|b| serde_json::from_slice::<Kept>(&b).ok());
                let every = read.map(|k| k.every).filter(|e| e.check().is_ok());
                let kept = Kept {
                    every: every.unwrap_or_default(),
                    lost: true,
                };
                (kept, true)
            }
        };
        self.every = kept;
        if again {
            self.write_back("firewall", Self::save_every);
        }
    }

    /// Writes what is blocked for every Space to its sealed record.
    fn save_every(&self) -> Result<(), EngineError> {
        self.root
            .write(RECORD, &serde_json::to_vec_pretty(&self.every)?)?;
        Ok(())
    }

    /// Returns what is blocked for every Space.
    pub fn every(&self) -> &Kept {
        &self.every
    }

    /// Returns the rules that hold for Space `r`.
    pub fn rules_of(&self, r: &SpaceRecord) -> Rules {
        self.rules_with(&self.every, r)
    }

    /// Returns the rules that would hold for Space `r` if `kept` were blocked for every Space.
    fn rules_with(&self, kept: &Kept, r: &SpaceRecord) -> Rules {
        let follows = |rules: &mut Rules| {
            rules.every = kept.every.clone();
            if kept.lost {
                rules.reach = Reach::Nothing;
            }
        };
        let mut rules = own_rules(r);
        // A throwaway leaves this to its limits: they have the exceptions that go with it.
        if r.follow && r.limits.is_empty() {
            follows(&mut rules);
        }
        for l in &r.limits {
            let mut limit = l.rules.clone();
            if l.follow {
                follows(&mut limit);
            }
            rules.limits.push(limit);
        }
        rules
    }

    /// Returns the own part of Space `id`'s rules as it is now, for a [`Plan`] to change.
    pub fn own_rules(&self, id: &str) -> Result<Own, EngineError> {
        let r = self.record(id)?;
        Ok(Own {
            allow: r.allowlist.clone(),
            block: r.blocked.clone(),
            rules: r.rules.clone(),
            follow: r.follow,
        })
    }

    /// Returns the record of a Space as the plan would make it.
    fn planned(r: &SpaceRecord, own: &Own) -> SpaceRecord {
        let mut then = r.clone();
        then.allowlist = own.allow.clone();
        then.blocked = own.block.clone();
        then.rules = own.rules.clone();
        then.follow = own.follow;
        then
    }

    /// Returns the rules that would hold for Space `r` after `plan`.
    pub fn rules_after(&self, plan: &Plan, r: &SpaceRecord) -> Rules {
        let kept = plan.every.clone().map(|every| Kept { every, lost: false });
        let own = plan.spaces.get(&r.id);
        let then = own.map_or_else(|| r.clone(), |o| Self::planned(r, o));
        self.rules_with(kept.as_ref().unwrap_or(&self.every), &then)
    }

    /// Returns every Space that could reach more after `plan`, each with what opens. A Space that is
    /// not running counts too: it reaches more at its next start.
    pub fn would_open(&self, plan: &Plan) -> Vec<Opens> {
        let mut out = Vec::new();
        for r in self.spaces.values().filter(|r| !r.setup) {
            if !plan.spaces.contains_key(&r.id) && plan.every.is_none() {
                continue;
            }
            let opened = opened(&self.rules_of(r), &self.rules_after(plan, r));
            if opened.any {
                out.push(Opens {
                    space: r.id.clone(),
                    opened,
                });
            }
        }
        out
    }

    /// Returns a name for the state of all rules. It changes with every change that matters to them.
    pub fn rules_stamp(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        for r in self.spaces.values().filter(|r| !r.throwaway) {
            h.update(r.id.as_bytes());
            h.update(self.rules_of(r).print().to_be_bytes());
        }
        h.update(format!("{:?}", self.every).as_bytes());
        crate::hex(&h.finalize())[..16].to_string()
    }

    /// Checks a plan: its size, its notes and what its rules are about. Gives new rules their ids.
    pub fn check_plan(&self, plan: &mut Plan) -> Result<(), EngineError> {
        let one_line = |t: &str| t.is_empty() || sealedoff_spacefile::words::name(t, MAX_NOTE);
        let fits = |rules: &[Rule], sites: &[&String]| -> Result<(), EngineError> {
            if !rules.iter().all(|r| one_line(&r.note)) {
                return Err(Wrong::Note.into());
            }
            // A file that somebody wrote by hand comes here without having been typed anywhere.
            if let Some(n) = rules.iter().find_map(|r| typed::ending(&r.to)) {
                return Err(Wrong::Ending(n).into());
            }
            let bad = sites.iter().find(|n| !sealedoff_protocol::host_name_ok(n));
            bad.map_or(Ok(()), |n| Err(Wrong::Place(n.to_string()).into()))
        };
        if let Some(e) = &mut plan.every {
            tidy(&mut e.block);
            number(&mut e.rules);
            let had = &self.every.every.block;
            let new: Vec<&String> = e.block.iter().filter(|n| !had.contains(n)).collect();
            fits(&e.rules, &new)?;
            e.check().map_err(Wrong::from)?;
        }
        for (id, own) in &mut plan.spaces {
            let r = self.record(id)?;
            tidy(&mut own.allow);
            tidy(&mut own.block);
            number(&mut own.rules);
            // What an older version put on a list stays, whatever is said about new names now.
            let had = |n: &&String| !r.allowlist.contains(n) && !r.blocked.contains(n);
            let new: Vec<&String> = own.allow.iter().chain(&own.block).filter(had).collect();
            fits(&own.rules, &new)?;
            let then = Self::planned(r, own);
            own_rules(&then).check().map_err(Wrong::from)?;
        }
        let every = plan.every.as_ref().unwrap_or(&self.every.every);
        let kept = Kept {
            every: every.clone(),
            lost: false,
        };
        for r in self.spaces.values() {
            let own = plan.spaces.get(&r.id);
            if own.is_none() && plan.every.is_none() {
                continue;
            }
            let then = own.map_or_else(|| r.clone(), |o| Self::planned(r, o));
            let behind_a_vm = !then.chain().is_empty();
            let rules = self.rules_with(&kept, &then);
            if behind_a_vm && sealedoff_protocol::rules_for_firewall(&rules).is_none() {
                return Err(Wrong::TooLong(r.name.clone()).into());
            }
        }
        Ok(())
    }

    /// Makes a change, at once for every Space that runs: connections that are not allowed any more
    /// are cut. With `seen`, it is refused if the rules are not at that stamp any more. If the change
    /// can't be saved, each Space keeps the stricter of both until SealedOff ends.
    pub fn change_rules(&mut self, seen: Option<&str>, mut plan: Plan) -> Result<(), EngineError> {
        if seen.is_some_and(|s| s != self.rules_stamp()) {
            return Err(Wrong::Changed.into());
        }
        self.check_plan(&mut plan)?;
        let mut saved = Ok(());
        if let Some(every) = plan.every.take() {
            let now = Kept { every, lost: false };
            if now != self.every {
                let before = std::mem::replace(&mut self.every, now);
                if let Err(e) = self.save_every() {
                    // What was blocked stays blocked. What the change would have blocked is not, and the
                    // caller says so.
                    self.every = before;
                    return Err(e);
                }
                self.note_of_mac("feed.firewall.every");
            }
        }
        for (id, own) in plan.spaces {
            let before = self.record(&id)?.clone();
            let then = Self::planned(&before, &own);
            let same = own_rules(&then) == own_rules(&before) && then.follow == before.follow;
            if same {
                continue;
            }
            let throwaway = then.throwaway;
            self.spaces.insert(id.clone(), then);
            let kept = self.save_change(&id, before);
            if kept.is_ok() && !throwaway {
                self.note_of_space("feed.firewall.space", &id);
            }
            saved = saved.and(kept);
        }
        self.judge_running();
        saved
    }

    /// Hands every running Space the rules that hold for it now.
    pub(crate) fn judge_running(&self) {
        for id in self.running.keys() {
            self.judge_space(id);
        }
    }

    /// Hands Space `id` the rules that hold for it now, if it runs.
    pub(crate) fn judge_space(&self, id: &str) {
        let (Some(run), Some(r)) = (self.running.get(id), self.spaces.get(id)) else {
            return;
        };
        let rules = self.rules_of(r);
        if let Some(n) = &run.net {
            // The watch says what stopped something, so it has the same rules.
            let mut watch = n.watch.lock().unwrap_or_else(|e| e.into_inner());
            watch.set_rules(rules.clone());
            drop(watch);
            n.set_rules(rules.clone());
        }
        if let Some(c) = &run.chain {
            c.rules(rules);
        }
    }

    /// Puts a small virtual machine in front of Space `id` to enforce its rules, or takes it away. A
    /// Space that runs is offline until the change is done and checked.
    pub fn set_wall(&mut self, id: &str, on: bool) -> Result<crate::Applied, EngineError> {
        let before = self.record(id)?.clone();
        // The checks of the machine run in the Space's agent, which a Mac Space does not have.
        if on && before.is_mac() {
            return Err(EngineError::MacNoAppliances(before.name));
        }
        if before.wall == on {
            return Ok(crate::Applied::Now);
        }
        let chain = before.chain();
        self.spaces.get_mut(id).expect("found above").wall = on;
        self.save_change(id, before)?;
        let now = self.record(id)?;
        let applied = match now.chain() == chain {
            true => crate::Applied::Now,
            false => self.internet_follows(id),
        };
        self.note_of_space("feed.firewall.wall", id);
        Ok(applied)
    }

    /// Says what would become of a connection of Space `id` to `to`. Nothing is sent or looked up.
    pub fn try_connection(&self, id: &str, to: To<'_>) -> Result<Tried, EngineError> {
        let rules = self.rules_of(self.record(id)?);
        let (action, by) = rules.judge(to);
        let local = is_local(to);
        // A name that may not be looked up leads nowhere, whatever a rule for addresses says.
        let found = to.name.is_none_or(|n| rules.may_look_up(n));
        let allowed = action.allows() && found && !local;
        // A name can lead to any address, so say which ones a rule would decide otherwise for.
        let mut unless = Vec::new();
        if to.name.is_some() && to.ip.is_none() && !local {
            for r in rules.rules.iter().chain(&rules.every.rules) {
                if let Place::Net { first, .. } = &r.to {
                    let there = To {
                        ip: Some(*first),
                        ..to
                    };
                    if r.fits(there) && rules.judge(there).0.allows() != allowed {
                        unless.push((r.id, r.to.clone()));
                    }
                }
            }
        }
        Ok(Tried {
            allowed,
            by,
            local,
            unless,
        })
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
