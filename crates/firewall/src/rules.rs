// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The rules that hold for one Space, and the decision about a connection.
//!
//! A Space has rules of its own, and there are rules for every Space, which only ever block. The
//! decision about a connection has three steps, and the first that has an answer gives it:
//! 1. The Space's own no: a rule of its own, else the website on its lists that is named most
//!    exactly. On both lists, a block wins.
//! 2. What is blocked for every Space. The Space's own yes is an exception only if it names the same
//!    thing: the blocked website or one under it, or for a blocked kind of traffic a place and a
//!    port. A yes to something wider never lifts a block.
//! 3. The Space's own yes, else its setting: any website, only those it allows, or none.
//!
//! How it works:
//! - [`Rules::judge`] decides and says what decided ([`By`]). Every screen, message and question is
//!   made from that answer.
//! - [`lets_out`] decides about an address that was given for one or more names.
//! - [`Rules::may_look_up`] decides about a name before there is an address.
//!
//! Where it fits:
//! - `crates/netbroker` asks for every connection and lookup. `compare.rs` asks for all that two
//!   sets of rules could differ in.

use crate::{Place, Ports};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::net::Ipv4Addr;

/// The most rules of one Space, and the most for every Space.
pub const MAX_RULES: usize = 200;
/// The most websites on one list.
pub const MAX_SITES: usize = 512;

/// What a rule does with what it is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Allow,
    Block,
}

impl Action {
    /// Returns whether this lets a connection out.
    pub fn allows(self) -> bool {
        self == Action::Allow
    }

    /// Returns the word for it in records, commands and answers.
    pub fn key(self) -> &'static str {
        match self {
            Action::Allow => "allow",
            Action::Block => "block",
        }
    }

    /// Returns the action that [`Self::key`] calls `s`.
    pub fn parse(s: &str) -> Option<Self> {
        [Action::Allow, Action::Block]
            .into_iter()
            .find(|a| a.key() == s)
    }
}

/// A kind of traffic that can be blocked for every Space, by the ports it usually uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Traffic {
    /// Websites, and most apps.
    Web,
    /// Mail programs.
    Mail,
    /// Git and SSH.
    Code,
    /// FTP.
    Files,
    /// Remote desktops: RDP and VNC.
    Desktops,
}

impl Traffic {
    /// Every kind, in the order the screen shows them.
    pub const ALL: [Traffic; 5] = [
        Traffic::Web,
        Traffic::Mail,
        Traffic::Code,
        Traffic::Files,
        Traffic::Desktops,
    ];

    /// Returns the word for it in records, commands and answers.
    pub fn key(self) -> &'static str {
        match self {
            Traffic::Web => "web",
            Traffic::Mail => "mail",
            Traffic::Code => "code",
            Traffic::Files => "files",
            Traffic::Desktops => "desktops",
        }
    }

    /// Returns the kind that [`Self::key`] calls `s`.
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.key() == s)
    }

    /// Returns the ports it uses.
    pub fn ports(self) -> Ports {
        let text = match self {
            Traffic::Web => "80, 443",
            Traffic::Mail => "465, 587, 993, 995",
            Traffic::Code => "22, 9418",
            Traffic::Files => "20-21, 990",
            Traffic::Desktops => "3389, 5900",
        };
        // A test reads each of them.
        text.parse().unwrap_or_default()
    }
}

/// An exact rule: for a place, on some ports or all.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// What it is called in commands. It stays the same when the rule moves; 0 means that the rule
    /// gets a new one.
    #[serde(default)]
    pub id: u32,
    pub action: Action,
    pub to: Place,
    #[serde(default)]
    pub ports: Ports,
    /// Why the rule is there, in the user's words.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// Whether it is judged at all.
    #[serde(default = "yes", skip_serializing_if = "is_yes")]
    pub on: bool,
}

fn yes() -> bool {
    true
}

fn is_yes(b: &bool) -> bool {
    *b
}

/// Where a connection goes.
#[derive(Debug, Clone, Copy)]
pub struct To<'a> {
    /// The name it is for, in lower case; `None` if the Space used an address of its own.
    pub name: Option<&'a str>,
    /// The address. `None` only when nothing was looked up, as when a user tries a name.
    pub ip: Option<Ipv4Addr>,
    pub port: u16,
}

impl Rule {
    /// Returns whether the rule is about a connection to `to`.
    pub fn fits(&self, to: To<'_>) -> bool {
        let place = self.to == Place::Any
            || to.name.is_some_and(|n| self.to.has_name(n))
            || to.ip.is_some_and(|ip| self.to.has_address(ip));
        self.on && place && self.ports.has(to.port)
    }
}

/// What a Space reaches when no rule says otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reach {
    /// Any website.
    Any,
    /// Only what it allows.
    Listed,
    /// Nothing, whatever a rule says.
    Nothing,
}

/// What is blocked for every Space. Nothing here allows anything.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Every {
    /// The websites, each with those under it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub block: Vec<String>,
    /// The kinds of traffic.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub off: BTreeSet<Traffic>,
    /// Addresses and ports. Each blocks; a rule here that allows is refused by [`Every::check`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<Rule>,
}

/// Everything that holds for one Space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rules {
    pub reach: Reach,
    /// The websites that the Space allows, each with those under it.
    pub allow: Vec<String>,
    /// The websites that the Space blocks, each with those under it.
    pub block: Vec<String>,
    /// The Space's own exact rules, in the order they are judged.
    pub rules: Vec<Rule>,
    /// What is blocked for every Space; empty for one that leaves it out.
    pub every: Every,
    /// Other rules that have to allow a connection too. A throwaway has those of the Spaces it comes
    /// from here, so that it is held back by each exactly as they are.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub limits: Vec<Rules>,
}

/// What decided about a connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum By {
    /// An exact rule of the Space, by its id.
    Rule(u32),
    /// A website that the Space blocks, as it stands on the list.
    Blocked(String),
    /// A website that the Space allows, as it stands on the list.
    Allowed(String),
    /// A website that is blocked for every Space.
    EverySite(String),
    /// A kind of traffic that is blocked for every Space.
    EveryKind(Traffic),
    /// An exact rule for every Space, by its id.
    EveryRule(u32),
    /// The Space's setting: nothing was said about this.
    Setting,
}

/// Why rules cannot be as they were asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// The rule with this id is about everything there is. A setting says that, and says so on
    /// every screen.
    Everything(u32),
    /// A rule for every Space allows something.
    AllowsForAll(u32),
    /// There are more rules than [`MAX_RULES`].
    Rules,
    /// There are more websites than [`MAX_SITES`].
    Sites,
    /// Two rules have this id.
    SameId(u32),
}

/// Returns whether `name` is `top` or under it.
pub fn is_under(top: &str, name: &str) -> bool {
    name.strip_suffix(top)
        .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

/// Returns the website on `list` that names `name` most exactly.
fn nearest<'a>(list: &'a [String], name: Option<&str>) -> Option<&'a str> {
    let name = name?;
    list.iter()
        .map(String::as_str)
        .filter(|top| is_under(top, name))
        .max_by_key(|top| top.len())
}

/// The Space's own yes or no.
enum Own<'a> {
    Rule(&'a Rule),
    Allowed(&'a str),
    Blocked(&'a str),
}

impl Rules {
    /// Returns rules that let nothing out and nothing be looked up. An appliance has them until the
    /// engine has told it the real ones.
    pub fn nothing() -> Rules {
        Rules::new(Reach::Nothing)
    }

    /// Returns the rules of a Space with this setting and nothing else.
    pub fn new(reach: Reach) -> Rules {
        Rules {
            reach,
            allow: Vec::new(),
            block: Vec::new(),
            rules: Vec::new(),
            every: Every::default(),
            limits: Vec::new(),
        }
    }

    /// Returns what the Space itself says about `to`.
    fn own(&self, to: To<'_>) -> Option<Own<'_>> {
        if let Some(r) = self.rules.iter().find(|r| r.fits(to)) {
            return Some(Own::Rule(r));
        }
        let (a, b) = (nearest(&self.allow, to.name), nearest(&self.block, to.name));
        match (a, b) {
            (Some(a), Some(b)) if a.len() > b.len() => Some(Own::Allowed(a)),
            (_, Some(b)) => Some(Own::Blocked(b)),
            (Some(a), None) => Some(Own::Allowed(a)),
            (None, None) => None,
        }
    }

    /// Returns what is blocked for every Space about `to`, unless `own` is an exception to it.
    fn every(&self, to: To<'_>, own: Option<&Own<'_>>) -> Option<By> {
        // The website or the rule that the Space's own yes names; a rule for everywhere names none.
        let names = |site: &str| match own {
            Some(Own::Allowed(a)) => is_under(site, a),
            Some(Own::Rule(r)) => match &r.to {
                Place::Name(n) | Place::Below(n) => is_under(site, n),
                Place::Any | Place::Net { .. } => false,
            },
            _ => false,
        };
        let exact = matches!(own, Some(Own::Rule(r)) if r.to != Place::Any && !r.ports.is_any());
        // Every blocked website that it is under counts: an exception from the nearest one is none
        // from a wider one.
        let site = to.name.and_then(|n| {
            let mut on = self.every.block.iter().filter(|top| is_under(top, n));
            on.find(|top| !names(top))
        });
        if let Some(site) = site {
            return Some(By::EverySite(site.clone()));
        }
        if exact {
            return None;
        }
        let kind = self.every.off.iter().find(|k| k.ports().has(to.port));
        if let Some(k) = kind {
            return Some(By::EveryKind(*k));
        }
        let rule = self.every.rules.iter().find(|r| r.fits(to));
        rule.map(|r| By::EveryRule(r.id))
    }

    /// Returns whether a connection to `to` may go out, and what decided.
    pub fn judge(&self, to: To<'_>) -> (Action, By) {
        let said = self.judge_alone(to);
        if !said.0.allows() {
            return said;
        }
        let stopped = self.limits.iter().map(|l| l.judge(to));
        stopped.into_iter().find(|s| !s.0.allows()).unwrap_or(said)
    }

    /// Decides as [`Self::judge`] does, without the limits.
    fn judge_alone(&self, to: To<'_>) -> (Action, By) {
        if self.reach == Reach::Nothing {
            return (Action::Block, By::Setting);
        }
        let own = self.own(to);
        match &own {
            Some(Own::Rule(r)) if !r.action.allows() => return (Action::Block, By::Rule(r.id)),
            Some(Own::Blocked(b)) => return (Action::Block, By::Blocked(b.to_string())),
            _ => {}
        }
        if let Some(by) = self.every(to, own.as_ref()) {
            return (Action::Block, by);
        }
        match own {
            Some(Own::Rule(r)) => (Action::Allow, By::Rule(r.id)),
            Some(Own::Allowed(a)) => (Action::Allow, By::Allowed(a.into())),
            _ if self.reach == Reach::Any => (Action::Allow, By::Setting),
            _ => (Action::Block, By::Setting),
        }
    }

    /// Returns whether the name `name` may be looked up: whether a connection to it could be
    /// allowed on some port. What addresses it leads to is not known yet, so a rule about addresses
    /// says nothing here.
    pub fn may_look_up(&self, name: &str) -> bool {
        self.edges().into_iter().any(|port| {
            let to = To {
                name: Some(name),
                ip: None,
                port,
            };
            self.judge(to).0.allows()
        })
    }

    /// Returns one port of each group that the rules treat alike.
    pub(crate) fn edges(&self) -> BTreeSet<u16> {
        let kinds = self.every.off.iter().map(|k| k.ports());
        let rules = self.rules.iter().chain(&self.every.rules);
        let mut out = BTreeSet::from([1]);
        for (from, to) in rules
            .map(|r| r.ports.clone())
            .chain(kinds)
            .flat_map(|p| p.spans().to_vec())
        {
            out.insert(from);
            out.extend(to.checked_add(1));
        }
        out.extend(self.limits.iter().flat_map(Rules::edges));
        out
    }

    /// Checks that the Space's own rules are ones that can be kept.
    pub fn check(&self) -> Result<(), Refused> {
        if self.allow.len() > MAX_SITES || self.block.len() > MAX_SITES {
            return Err(Refused::Sites);
        }
        check_rules(&self.rules)
    }

    /// Returns whether a rule stops something that the setting would let out.
    pub fn stops_some(&self) -> bool {
        let blocks = |r: &Rule| r.on && !r.action.allows();
        !self.block.is_empty()
            || self.rules.iter().any(blocks)
            || !self.every.is_empty()
            || self.limits.iter().any(Rules::stops_some)
    }

    /// Returns these rules and all their limits.
    pub fn all(&self) -> Vec<&Rules> {
        let more = self.limits.iter().flat_map(Rules::all);
        std::iter::once(self).chain(more).collect()
    }

    /// Returns how many characters the names, places and ports in them take. What carries the rules
    /// to an appliance has a limit.
    pub fn text(&self) -> usize {
        let of = |r: &Rules| {
            let names = r.allow.iter().chain(&r.block).chain(&r.every.block);
            let rules = r.rules.iter().chain(&r.every.rules);
            names.map(|n| n.len() + 3).sum::<usize>()
                + rules
                    .map(|r| r.to.to_string().len() + r.ports.to_string().len() + r.note.len() + 64)
                    .sum::<usize>()
        };
        self.all().into_iter().map(of).sum()
    }

    /// Returns a number for these rules. An appliance sends it back, which shows that it has them and
    /// not earlier ones; it is no proof against somebody who wants to deceive.
    pub fn print(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        /// FNV-1a, which gives the same number in every build.
        struct Fnv(u64);
        impl Hasher for Fnv {
            fn finish(&self) -> u64 {
                self.0
            }
            fn write(&mut self, bytes: &[u8]) {
                for b in bytes {
                    self.0 = (self.0 ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3);
                }
            }
        }
        let mut h = Fnv(0xcbf2_9ce4_8422_2325);
        format!("{self:?}").hash(&mut h);
        h.finish()
    }
}

impl Every {
    /// Checks that these are rules that can be kept.
    pub fn check(&self) -> Result<(), Refused> {
        if self.block.len() > MAX_SITES {
            return Err(Refused::Sites);
        }
        if let Some(r) = self.rules.iter().find(|r| r.action.allows()) {
            return Err(Refused::AllowsForAll(r.id));
        }
        check_rules(&self.rules)
    }

    /// Returns whether nothing is blocked.
    pub fn is_empty(&self) -> bool {
        self.block.is_empty() && self.off.is_empty() && self.rules.iter().all(|r| !r.on)
    }
}

/// Checks a list of exact rules.
fn check_rules(rules: &[Rule]) -> Result<(), Refused> {
    if rules.len() > MAX_RULES {
        return Err(Refused::Rules);
    }
    let mut seen = BTreeSet::new();
    for r in rules {
        if r.to == Place::Any && r.ports.is_any() {
            return Err(Refused::Everything(r.id));
        }
        if r.id != 0 && !seen.insert(r.id) {
            return Err(Refused::SameId(r.id));
        }
    }
    Ok(())
}

/// Gives every rule without an id one that no rule here has.
pub fn number(rules: &mut [Rule]) {
    let mut next = rules.iter().map(|r| r.id).max().unwrap_or(0);
    for r in rules.iter_mut().filter(|r| r.id == 0) {
        next = next.saturating_add(1);
        r.id = next;
    }
}

/// Returns whether a connection to `ip` may go out, when the address was given for `names`. If
/// several names lead there, one that may is enough: nobody can tell which one an app means.
pub fn lets_out(rules: &Rules, names: &[String], ip: Ipv4Addr, port: u16) -> bool {
    let may = |name| {
        let to = To {
            name,
            ip: Some(ip),
            port,
        };
        rules.judge(to).0.allows()
    };
    match names {
        [] => may(None),
        _ => names.iter().any(|n| may(Some(n.as_str()))),
    }
}

#[cfg(test)]
#[path = "rules_tests.rs"]
mod tests;
