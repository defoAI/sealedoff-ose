// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Describes the firewall's rules and what they decide, for a screen, a script or an assistant.
//!
//! The app, the command line and an assistant's tool all show these same values, so none of them can
//! say something else than another.
//!
//! Where it fits:
//! - Made by the engine from what `mod.rs` keeps. The names of the fields are part of what a script
//!   relies on.

use super::{is_under, By, Every, Rule, Traffic, Tried};
use crate::{EngineError, SpaceManager, SpaceRecord};
use sealedoff_policy::Network;
use serde::Serialize;

/// An exact rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuleView {
    /// What it is called in commands. It stays the same when the rule moves.
    pub id: u32,
    pub on: bool,
    pub action: &'static str,
    pub to: String,
    pub ports: String,
    pub note: String,
}

/// What is blocked for every Space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EveryView {
    pub block: Vec<String>,
    /// The kinds of traffic that are blocked.
    pub off: Vec<&'static str>,
    pub rules: Vec<RuleView>,
    /// What was blocked could not be read. The Spaces that follow it are offline until it is set
    /// again.
    pub lost: bool,
}

/// The rules of one Space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SpaceRulesView {
    pub id: String,
    pub name: String,
    pub running: bool,
    /// `any`, `listed` or `nothing`: what it reaches when no rule says otherwise.
    pub reach: &'static str,
    /// It never has a network, whatever is chosen.
    pub never: bool,
    pub allow: Vec<String>,
    pub block: Vec<String>,
    pub rules: Vec<RuleView>,
    /// Whether what is blocked for every Space is blocked here too.
    pub follow: bool,
    /// The websites blocked for every Space of which it reaches something all the same.
    pub exceptions: Vec<String>,
    /// Whether the user asked for a virtual machine in front of it.
    pub wall: bool,
    /// `process`, `machine` or `none`: where its rules are enforced.
    pub enforced: &'static str,
    /// Whether what enforces its rules runs: `runs`, `starting` or `failed`; `None` while the Space
    /// is not running.
    pub state: Option<&'static str>,
    /// How many connections and names were stopped since it started.
    pub stopped: u64,
}

/// All rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FirewallView {
    /// Names this state of the rules. A change that sends it back is refused if they have changed.
    pub stamp: String,
    pub every: EveryView,
    pub spaces: Vec<SpaceRulesView>,
}

/// What decided about a connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ByView {
    /// `rule`, `blocked`, `allowed`, `every-site`, `every-kind`, `every-rule` or `setting`.
    pub what: &'static str,
    /// The rule's id.
    pub rule: Option<u32>,
    /// The website as it stands on the list, or the kind of traffic.
    pub name: Option<String>,
}

/// An address for which a rule would decide otherwise.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnlessView {
    pub rule: u32,
    pub to: String,
}

/// What would become of a connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TriedView {
    pub allowed: bool,
    /// Whether it goes to the local network or this Mac, which no Space reaches.
    pub local: bool,
    pub by: ByView,
    pub unless: Vec<UnlessView>,
    /// Whether a Pi-hole comes after the firewall, which may stop it all the same.
    pub pihole: bool,
}

/// Returns `rules` as they are shown.
fn rules(rules: &[Rule]) -> Vec<RuleView> {
    let view = |r: &Rule| RuleView {
        id: r.id,
        on: r.on,
        action: r.action.key(),
        to: r.to.to_string(),
        ports: r.ports.to_string(),
        note: r.note.clone(),
    };
    rules.iter().map(view).collect()
}

impl From<&By> for ByView {
    fn from(by: &By) -> ByView {
        let (what, rule, name) = match by {
            By::Rule(n) => ("rule", Some(*n), None),
            By::Blocked(s) => ("blocked", None, Some(s.clone())),
            By::Allowed(s) => ("allowed", None, Some(s.clone())),
            By::EverySite(s) => ("every-site", None, Some(s.clone())),
            By::EveryKind(k) => ("every-kind", None, Some(k.key().to_string())),
            By::EveryRule(n) => ("every-rule", Some(*n), None),
            By::Setting => ("setting", None, None),
        };
        ByView { what, rule, name }
    }
}

/// Returns the websites blocked in `every` of which `r` names something as an exception.
fn exceptions(r: &SpaceRecord, every: &Every) -> Vec<String> {
    use super::Place;
    let named = |site: &str| {
        let by_rule = |x: &Rule| {
            let name = matches!(&x.to, Place::Name(n) | Place::Below(n) if is_under(site, n));
            x.on && x.action.allows() && name
        };
        r.allowlist.iter().any(|a| is_under(site, a)) || r.rules.iter().any(by_rule)
    };
    let all = every.block.iter().filter(|s| r.follow && named(s));
    all.cloned().collect()
}

impl SpaceManager {
    /// Returns the rules of Space `r` as every screen and command shows them.
    pub fn space_rules_view(&self, r: &SpaceRecord) -> SpaceRulesView {
        let run = self.running.get(&r.id);
        let net = run.and_then(|x| x.net.as_ref());
        let network = r.settings().network;
        SpaceRulesView {
            id: r.id.clone(),
            name: r.name.clone(),
            running: run.is_some(),
            reach: match network {
                Network::Direct => "any",
                Network::Allowlist => "listed",
                Network::None => "nothing",
            },
            never: r.airgapped(),
            allow: r.allowlist.clone(),
            block: r.blocked.clone(),
            rules: rules(&r.rules),
            follow: r.follow,
            exceptions: exceptions(r, &self.every.every),
            wall: r.wall,
            enforced: match (network, r.chain().is_empty()) {
                (Network::None, _) => "none",
                (_, true) => "process",
                _ => "machine",
            },
            state: net.map(|n| n.shut_in().key()),
            stopped: net.map_or(0, |n| {
                n.counters
                    .refused
                    .load(std::sync::atomic::Ordering::Relaxed)
            }),
        }
    }

    /// Returns all rules, the Spaces by their names.
    pub fn firewall_view(&self) -> FirewallView {
        let every = &self.every.every;
        let shown = self.spaces.values().filter(|r| !r.setup);
        let mut spaces: Vec<_> = shown.map(|r| self.space_rules_view(r)).collect();
        spaces.sort_by_key(|s| s.name.to_lowercase());
        let off = Traffic::ALL.into_iter().filter(|t| every.off.contains(t));
        FirewallView {
            stamp: self.rules_stamp(),
            every: EveryView {
                block: every.block.clone(),
                off: off.map(Traffic::key).collect(),
                rules: rules(&every.rules),
                lost: self.every.lost,
            },
            spaces,
        }
    }

    /// Returns the outcome of a try in Space `id` as every screen and command shows it.
    pub fn tried_view(&self, id: &str, t: &Tried) -> Result<TriedView, EngineError> {
        let unless = t.unless.iter().map(|(rule, to)| UnlessView {
            rule: *rule,
            to: to.to_string(),
        });
        Ok(TriedView {
            allowed: t.allowed,
            local: t.local,
            by: (&t.by).into(),
            unless: unless.collect(),
            pihole: self
                .record(id)?
                .chain()
                .contains(&crate::appliances::ApplianceKind::PiHole),
        })
    }
}
