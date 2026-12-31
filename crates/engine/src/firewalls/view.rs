// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Describes firewalls and what they decide, for a screen, a script or an assistant.
//!
//! The app, both command lines and an assistant's tool all show these same values, so none of them
//! can say something else about a firewall than another.
//!
//! Where it fits:
//! - Made by the engine from what `mod.rs` keeps. The names of the fields are part of what a script
//!   relies on.

use super::{Around, Basic, By, Firewall, Place, Said, Traffic, Tried};
use crate::{EngineError, SpaceManager};
use serde::Serialize;
use std::collections::BTreeMap;

/// Something in Basic, in the words of a command: `block:ads.example.net`, `allow:bank.example`,
/// `traffic:web` or `start`.
fn basic_word(b: &Basic) -> String {
    match b {
        Basic::Blocked(p) => format!("block:{p}"),
        Basic::Allowed(p) => format!("allow:{p}"),
        Basic::Traffic(t) => format!("traffic:{}", t.key()),
        Basic::Start => "start".into(),
    }
}

/// A Space that goes through a firewall.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UserView {
    pub id: String,
    pub name: String,
    pub running: bool,
}

/// One line of a firewall, in the order they are judged.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RuleView {
    /// Its place in the list, from 1. It changes when rules move.
    pub number: usize,
    /// What it is called in commands; `None` for what comes from Basic.
    pub id: Option<u32>,
    /// What in Basic it comes from; `None` for a rule of the user's own.
    pub basic: Option<String>,
    pub on: bool,
    pub action: &'static str,
    pub to: String,
    pub ports: String,
    pub note: String,
    /// The rule before it that already decides about everything it is for, so that it does nothing.
    pub hidden_by: Option<u32>,
}

/// A rule of the user's own that makes something in Basic untrue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AroundView {
    pub rule: u32,
    pub basic: String,
}

/// A firewall with everything that follows from it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FirewallView {
    pub id: String,
    pub name: String,
    pub version: u64,
    /// `allow` or `block`: what happens to a connection that no rule fits.
    pub start: &'static str,
    /// Each kind of traffic, and whether it is on.
    pub traffic: BTreeMap<&'static str, bool>,
    pub allow: Vec<String>,
    pub block: Vec<String>,
    pub rules: Vec<RuleView>,
    pub arounds: Vec<AroundView>,
    pub used_by: Vec<UserView>,
}

/// What decided about a connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ByView {
    /// The rule of the user's own, by its id, and its place now.
    pub rule: Option<u32>,
    pub number: Option<usize>,
    /// What in Basic decided.
    pub basic: Option<String>,
}

/// What would change the answer if the name led to an address in `to`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnlessView {
    pub to: String,
    pub by: ByView,
}

/// What one firewall says about a connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SaidView {
    pub id: String,
    pub name: String,
    pub allows: bool,
    pub by: ByView,
    pub unless: Vec<UnlessView>,
}

/// What would become of a connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TriedView {
    pub allowed: bool,
    /// Whether the Space's own settings allow it; `None` when a firewall was tried by itself.
    pub own: Option<bool>,
    /// Whether it goes to the local network or this Mac, which no Space reaches.
    pub local: bool,
    pub firewalls: Vec<SaidView>,
}

impl ByView {
    fn of(f: &Firewall, by: &By) -> ByView {
        match by {
            By::Rule(id) => ByView {
                rule: Some(*id),
                number: f.rules.iter().position(|r| r.id == *id).map(|i| i + 1),
                basic: None,
            },
            By::Basic(b) => ByView {
                rule: None,
                number: None,
                basic: Some(basic_word(b)),
            },
        }
    }
}

impl SpaceManager {
    /// Returns firewall `id` as every screen and command shows it.
    pub fn firewall_view(&self, id: &str) -> Result<FirewallView, EngineError> {
        let k = self.firewall(id)?;
        let f = &k.firewall;
        let own = f.rules.iter().map(|r| RuleView {
            number: 0,
            id: Some(r.id),
            basic: None,
            on: r.on,
            action: r.action.key(),
            to: r.to.to_string(),
            ports: r.ports.to_string(),
            note: r.note.clone(),
            hidden_by: f.hidden_by(r.id),
        });
        let basic = f.basic().into_iter().map(|(b, l)| RuleView {
            number: 0,
            id: None,
            basic: Some(basic_word(&b)),
            on: true,
            action: l.action.key(),
            to: l.to.to_string(),
            ports: l.ports.to_string(),
            note: String::new(),
            hidden_by: None,
        });
        let mut rules: Vec<RuleView> = own.chain(basic).collect();
        for (i, r) in rules.iter_mut().enumerate() {
            r.number = i + 1;
        }
        let words = |l: &[Place]| l.iter().map(Place::to_string).collect();
        let around = |a: Around| AroundView {
            rule: a.rule,
            basic: basic_word(&a.basic),
        };
        Ok(FirewallView {
            id: id.into(),
            name: f.name.clone(),
            version: k.version,
            start: f.start.key(),
            traffic: Traffic::ALL.map(|t| (t.key(), f.traffic(t))).into(),
            allow: words(&f.allow),
            block: words(&f.block),
            rules,
            arounds: f.arounds().into_iter().map(around).collect(),
            used_by: self
                .uses_firewall(id)
                .into_iter()
                .map(|r| UserView {
                    id: r.id.clone(),
                    name: r.name.clone(),
                    running: self.is_running(&r.id),
                })
                .collect(),
        })
    }

    /// Returns every firewall, by its name.
    pub fn firewall_views(&self) -> Vec<FirewallView> {
        let mut v: Vec<FirewallView> = self
            .firewalls()
            .filter_map(|(id, _)| self.firewall_view(id).ok())
            .collect();
        v.sort_by_key(|f| f.name.to_lowercase());
        v
    }

    /// Returns the outcome of a try as every screen and command shows it.
    pub fn tried_view(&self, t: Tried) -> TriedView {
        let said = |s: Said| {
            let f = self.firewall(&s.id).map(|k| k.firewall.clone());
            let f = f.unwrap_or_else(|_| Firewall::new("", super::Action::Block));
            SaidView {
                by: ByView::of(&f, &s.by),
                unless: s
                    .unless
                    .iter()
                    .map(|(by, to)| UnlessView {
                        to: to.to_string(),
                        by: ByView::of(&f, by),
                    })
                    .collect(),
                id: s.id,
                name: s.name,
                allows: s.allows,
            }
        };
        TriedView {
            allowed: t.allowed,
            own: t.own,
            local: t.local,
            firewalls: t.firewalls.into_iter().map(said).collect(),
        }
    }
}
