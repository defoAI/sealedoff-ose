// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! A firewall as the user sets it up, and what follows from it.
//!
//! It has two halves. *Basic* is a starting point, five kinds of traffic that are on or off, and
//! websites that are always allowed or always blocked. *Advanced* is the user's own rules. Both are
//! one list when it is judged: the user's own rules first, then what Basic says.
//!
//! Each starting point has switches of its own for the kinds of traffic. With *allow* every kind is
//! on to begin with; with *block* every kind is off, so that a new firewall that blocks lets
//! nothing out until something is allowed.
//!
//! How it works:
//! - [`Firewall::list`] writes both halves out as one [`List`].
//! - [`Firewall::judge`] says what decides about a connection, in the user's terms ([`By`]).
//! - [`Firewall::arounds`] finds every rule of the user's own that makes something in Basic untrue,
//!   so that Basic never claims what does not hold.
//!
//! Where it fits:
//! - `crates/engine/src/firewalls` keeps these as a sealed record and changes them.
//! - The text form that a person keeps in a file is this type as JSON.

use crate::{Action, Line, List, Place, Ports, To};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// The most rules of the user's own in one firewall.
pub const MAX_RULES: usize = 200;
/// The most websites and addresses that one firewall always allows, and the most it always blocks.
pub const MAX_SITES: usize = 200;

/// A kind of traffic that Basic turns on or off, by the ports it uses.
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

/// A rule of the user's own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    /// What it is called in commands. It stays the same when the rule moves; 0 in a file means that
    /// the rule gets a new one.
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

impl Rule {
    /// Returns the rule as a line of a list.
    pub fn line(&self) -> Line {
        Line {
            action: self.action,
            to: self.to.clone(),
            ports: self.ports.clone(),
        }
    }
}

/// A firewall as it is kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Firewall {
    pub name: String,
    /// What happens to a connection that nothing below fits.
    pub start: Action,
    /// With *allow* as the starting point: the kinds of traffic that are off.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub off: BTreeSet<Traffic>,
    /// With *block* as the starting point: the kinds of traffic that are on.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub on: BTreeSet<Traffic>,
    /// What is always blocked, unless a rule says otherwise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub block: Vec<Place>,
    /// What is always allowed, unless a rule or `block` says otherwise.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<Place>,
    /// The user's own rules, in the order they are judged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rules: Vec<Rule>,
}

/// Something in Basic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Basic {
    /// This is always blocked.
    Blocked(Place),
    /// This is always allowed.
    Allowed(Place),
    /// This kind of traffic is on or off.
    Traffic(Traffic),
    /// The starting point.
    Start,
}

/// What decided about a connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum By {
    /// A rule of the user's own, by its id.
    Rule(u32),
    Basic(Basic),
}

/// A rule of the user's own that goes around something in Basic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Around {
    /// The id of the rule.
    pub rule: u32,
    pub basic: Basic,
}

/// Why a firewall cannot be as it was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// The rule with this id, or one of the websites (0), would allow every connection there is.
    AllowsAll(u32),
    /// There are more rules than [`MAX_RULES`].
    Rules,
    /// There are more websites and addresses than [`MAX_SITES`].
    Sites,
    /// Two rules have this id.
    SameId(u32),
}

impl Firewall {
    /// Returns a new firewall. One that allows has every kind of traffic on, one that blocks has
    /// every kind off.
    pub fn new(name: &str, start: Action) -> Self {
        Firewall {
            name: name.into(),
            start,
            off: BTreeSet::new(),
            on: BTreeSet::new(),
            block: Vec::new(),
            allow: Vec::new(),
            rules: Vec::new(),
        }
    }

    /// Returns whether the kind of traffic `t` is on, under the starting point as it is.
    pub fn traffic(&self, t: Traffic) -> bool {
        match self.start {
            Action::Allow => !self.off.contains(&t),
            Action::Block => self.on.contains(&t),
        }
    }

    /// Turns the kind of traffic `t` on or off, under the starting point as it is.
    pub fn set_traffic(&mut self, t: Traffic, on: bool) {
        let (set, put) = match self.start {
            Action::Allow => (&mut self.off, !on),
            Action::Block => (&mut self.on, on),
        };
        match put {
            true => set.insert(t),
            false => set.remove(&t),
        };
    }

    /// Always allows or always blocks `place`, or neither. It never is on both lists.
    pub fn set_site(&mut self, place: Place, action: Option<Action>) {
        self.allow.retain(|p| *p != place);
        self.block.retain(|p| *p != place);
        match action {
            Some(Action::Allow) => self.allow.push(place),
            Some(Action::Block) => self.block.push(place),
            None => {}
        }
    }

    /// Returns what Basic says, as lines in the order they are judged, each with what it stands
    /// for.
    pub fn basic(&self) -> Vec<(Basic, Line)> {
        let site = |action, p: &Place| Line {
            action,
            to: p.clone(),
            ports: Ports::ANY,
        };
        let blocked = self
            .block
            .iter()
            .map(|p| (Basic::Blocked(p.clone()), site(Action::Block, p)));
        let allowed = self
            .allow
            .iter()
            .map(|p| (Basic::Allowed(p.clone()), site(Action::Allow, p)));
        // Only a kind that differs from the starting point needs a line.
        let action = match self.start {
            Action::Allow => Action::Block,
            Action::Block => Action::Allow,
        };
        let traffic = Traffic::ALL
            .into_iter()
            .filter(|t| self.traffic(*t) == action.allows())
            .map(|t| {
                let line = Line {
                    action,
                    to: Place::Any,
                    ports: t.ports(),
                };
                (Basic::Traffic(t), line)
            });
        blocked.chain(allowed).chain(traffic).collect()
    }

    /// Returns the rules that are judged, each with what it is, in order.
    fn judged(&self) -> Vec<(By, Line)> {
        let own = self
            .rules
            .iter()
            .filter(|r| r.on)
            .map(|r| (By::Rule(r.id), r.line()));
        let basic = self.basic().into_iter().map(|(b, l)| (By::Basic(b), l));
        own.chain(basic).collect()
    }

    /// Returns the firewall as it is judged.
    pub fn list(&self) -> List {
        List {
            lines: self.judged().into_iter().map(|(_, l)| l).collect(),
            start: self.start,
        }
    }

    /// Returns what happens to a connection to `to`, and what decided.
    pub fn judge(&self, to: To<'_>) -> (Action, By) {
        self.judged()
            .into_iter()
            .find(|(_, l)| l.fits(to))
            .map(|(by, l)| (l.action, by))
            .unwrap_or((self.start, By::Basic(Basic::Start)))
    }

    /// Returns what comes before the decision about `to` and could change it, if the name turned
    /// out to lead to an address that a rule is about. Empty for a connection whose address is
    /// known.
    pub fn unless(&self, to: To<'_>) -> Vec<(By, Place)> {
        if to.ip.is_some() {
            return Vec::new();
        }
        let (action, _) = self.judge(to);
        self.judged()
            .into_iter()
            .take_while(|(_, l)| !l.fits(to))
            .filter(|(_, l)| matches!(l.to, Place::Net { .. }))
            .filter(|(_, l)| l.action != action && l.ports.has(to.port))
            .map(|(by, l)| (by, l.to))
            .collect()
    }

    /// Finds the user's own rules that make something in Basic untrue: they decide the other way
    /// about connections that it is about, and come first.
    pub fn arounds(&self) -> Vec<Around> {
        // A kind of traffic that agrees with the starting point has no line, but the screen still
        // shows it as on or off.
        let mut said = self.basic();
        for t in Traffic::ALL {
            if !said.iter().any(|(b, _)| *b == Basic::Traffic(t)) {
                let line = Line {
                    action: self.start,
                    to: Place::Any,
                    ports: t.ports(),
                };
                said.push((Basic::Traffic(t), line));
            }
        }
        let mut out = Vec::new();
        for r in self.rules.iter().filter(|r| r.on) {
            let line = r.line();
            for (basic, l) in &said {
                // A rule for one website is no exception to a kind of traffic: that is what rules
                // are for. One for every website or a range of addresses is.
                let wide = match basic {
                    Basic::Traffic(_) => {
                        matches!(line.to, Place::Any | Place::Net { bits: ..=16, .. })
                    }
                    _ => true,
                };
                if wide && l.action != line.action && l.meets(&line) {
                    out.push(Around {
                        rule: r.id,
                        basic: basic.clone(),
                    });
                }
            }
        }
        out
    }

    /// Returns the rule or the part of Basic that already decides about everything that rule `id`
    /// is for, so that the rule changes nothing. `None` if it does decide about something.
    pub fn hidden_by(&self, id: u32) -> Option<u32> {
        let at = self.rules.iter().position(|r| r.id == id)?;
        let line = self.rules.get(at)?.line();
        self.rules
            .iter()
            .take(at)
            .find(|r| r.on && r.line().covers(&line))
            .map(|r| r.id)
    }

    /// Gives every rule without an id one that no rule here has. `next` is the lowest id that was
    /// never used, and is moved on.
    pub fn number(&mut self, next: &mut u32) {
        let top = self.rules.iter().map(|r| r.id).max().unwrap_or(0);
        *next = (*next).max(top.saturating_add(1)).max(1);
        for r in self.rules.iter_mut().filter(|r| r.id == 0) {
            r.id = *next;
            *next = next.saturating_add(1);
        }
    }

    /// Checks that the firewall is one that can be kept. A rule that allows everything is refused,
    /// because the starting point is there for that, and says so on every screen.
    pub fn check(&self) -> Result<(), Refused> {
        if self.rules.len() > MAX_RULES {
            return Err(Refused::Rules);
        }
        if self.allow.len() > MAX_SITES || self.block.len() > MAX_SITES {
            return Err(Refused::Sites);
        }
        if self.allow.contains(&Place::Any) || self.block.contains(&Place::Any) {
            return Err(Refused::AllowsAll(0));
        }
        let mut seen = BTreeSet::new();
        for r in &self.rules {
            if r.action.allows() && r.to == Place::Any && r.ports.is_any() {
                return Err(Refused::AllowsAll(r.id));
            }
            if r.id != 0 && !seen.insert(r.id) {
                return Err(Refused::SameId(r.id));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Action::{Allow, Block};

    fn rule(id: u32, action: Action, to: &str, ports: &str) -> Rule {
        Rule {
            id,
            action,
            to: to.parse().unwrap(),
            ports: ports.parse().unwrap(),
            note: String::new(),
            on: true,
        }
    }

    fn at(f: &Firewall, name: &str, port: u16) -> (Action, By) {
        f.judge(To {
            name: Some(name),
            ip: None,
            port,
        })
    }

    #[test]
    fn a_new_firewall_that_blocks_lets_nothing_out() {
        let f = Firewall::new("Bank only", Block);
        for t in Traffic::ALL {
            assert!(!f.traffic(t));
            assert!(!t.ports().is_any(), "{t:?} has its ports");
            assert_eq!(Traffic::parse(t.key()), Some(t));
        }
        for port in [22, 80, 443, 9418] {
            assert_eq!(at(&f, "news.example.org", port).0, Block);
        }
        assert!(!f.list().may_look_up("news.example.org"));
        let f = Firewall::new("Home", Allow);
        assert!(Traffic::ALL.into_iter().all(|t| f.traffic(t)));
        assert!(f.list().lines.is_empty());
    }

    #[test]
    fn only_my_bank() {
        let mut f = Firewall::new("Bank only", Block);
        f.set_site("bank.example".parse().unwrap(), Some(Allow));
        assert_eq!(at(&f, "www.bank.example", 443).0, Allow);
        assert_eq!(at(&f, "news.example.org", 443).0, Block);
        assert!(!f.list().may_look_up("news.example.org"));
        f.set_site("bank.example".parse().unwrap(), Some(Block));
        assert!(f.allow.is_empty(), "never on both lists");
        f.set_site("bank.example".parse().unwrap(), None);
        assert!(f.allow.is_empty() && f.block.is_empty());
    }

    /// Changing the starting point and back brings the switches back as they were.
    #[test]
    fn each_starting_point_has_switches_of_its_own() {
        let mut f = Firewall::new("Home", Allow);
        f.set_traffic(Traffic::Files, false);
        f.start = Block;
        assert!(Traffic::ALL.into_iter().all(|t| !f.traffic(t)));
        f.set_traffic(Traffic::Web, true);
        assert_eq!(
            at(&f, "a.example", 443).1,
            By::Basic(Basic::Traffic(Traffic::Web))
        );
        f.start = Allow;
        assert!(!f.traffic(Traffic::Files) && f.traffic(Traffic::Web));
        assert_eq!(at(&f, "a.example", 21).0, Block);
    }

    #[test]
    fn one_s_own_rules_come_first_and_say_so() {
        let mut f = Firewall::new("Client work", Block);
        f.set_traffic(Traffic::Web, true);
        f.rules = vec![rule(7, Block, "*.social.example", "any")];
        assert_eq!(at(&f, "chat.social.example", 443), (Block, By::Rule(7)));
        f.rules
            .insert(0, rule(8, Allow, "chat.social.example", "443"));
        assert_eq!(at(&f, "chat.social.example", 443), (Allow, By::Rule(8)));
        assert_eq!(at(&f, "chat.social.example", 80), (Block, By::Rule(7)));
        f.rules[0].on = false;
        assert_eq!(at(&f, "chat.social.example", 443), (Block, By::Rule(7)));
    }

    #[test]
    fn basic_never_claims_what_a_rule_goes_around() {
        let mut f = Firewall::new("Home", Allow);
        f.set_site("ads.example.net".parse().unwrap(), Some(Block));
        f.set_site("203.0.113.0/24".parse().unwrap(), Some(Block));
        f.rules = vec![rule(1, Allow, "any", "443")];
        let of = |f: &Firewall| f.arounds().into_iter().map(|a| a.basic).collect::<Vec<_>>();
        assert_eq!(of(&f).len(), 2, "both blocked places");
        f.rules = vec![rule(1, Allow, "203.0.113.0/25", "any")];
        assert_eq!(
            of(&f),
            [Basic::Blocked("203.0.113.0/24".parse().unwrap())],
            "a part of a range counts"
        );
        f.rules = vec![rule(1, Allow, "x.ads.example.net", "443")];
        assert_eq!(of(&f), [Basic::Blocked("ads.example.net".parse().unwrap())]);
        f.rules = vec![rule(1, Block, "any", "443")];
        assert_eq!(of(&f), [Basic::Traffic(Traffic::Web)], "on, but not so");
        f.rules = vec![rule(1, Block, "chat.example.org", "443")];
        assert_eq!(of(&f), [], "one website is no exception to all of them");
        f.start = Block;
        f.rules = vec![rule(1, Allow, "0.0.0.0/1", "any")];
        let traffic = Traffic::ALL.map(Basic::Traffic);
        assert!(traffic.iter().all(|t| of(&f).contains(t)), "{:?}", of(&f));
    }

    #[test]
    fn a_rule_that_allows_everything_is_refused_however_it_is_written() {
        for (to, ports) in [("any", "any"), ("0.0.0.0/0", "any"), ("any", "1-65535")] {
            let mut f = Firewall::new("x", Block);
            f.rules = vec![rule(3, Allow, to, ports)];
            assert_eq!(f.check(), Err(Refused::AllowsAll(3)), "{to} {ports}");
            f.rules = vec![rule(3, Block, to, ports)];
            assert_eq!(f.check(), Ok(()));
        }
        let mut f = Firewall::new("x", Block);
        f.allow.push("0.0.0.0/0".parse().unwrap());
        assert_eq!(f.check(), Err(Refused::AllowsAll(0)));
        let mut f = Firewall::new("x", Block);
        f.rules = vec![rule(3, Block, "any", "1"), rule(3, Block, "any", "2")];
        assert_eq!(f.check(), Err(Refused::SameId(3)));
        f.rules = (1..=MAX_RULES as u32 + 1)
            .map(|n| rule(n, Block, "any", "1"))
            .collect();
        assert_eq!(f.check(), Err(Refused::Rules));
    }

    #[test]
    fn a_rule_that_decides_nothing_is_known() {
        let mut f = Firewall::new("x", Block);
        f.rules = vec![
            rule(1, Block, "example.org", "any"),
            rule(2, Allow, "www.example.org", "443"),
            rule(3, Allow, "example.com", "443"),
        ];
        assert_eq!((f.hidden_by(2), f.hidden_by(3)), (Some(1), None));
        f.rules[0].on = false;
        assert_eq!(f.hidden_by(2), None);
    }

    /// Nothing is looked up for a try, so it names what an address could change.
    #[test]
    fn a_try_says_what_an_address_could_change() {
        let mut f = Firewall::new("x", Allow);
        f.rules = vec![
            rule(1, Block, "203.0.113.0/24", "any"),
            rule(2, Block, "198.51.100.0/24", "25"),
            rule(3, Allow, "example.org", "443"),
            rule(4, Block, "192.0.2.0/24", "any"),
        ];
        let to = |ip| To {
            name: Some("example.org"),
            ip,
            port: 443,
        };
        let by: Vec<By> = f.unless(to(None)).into_iter().map(|x| x.0).collect();
        assert_eq!(by, [By::Rule(1)]);
        assert!(f.unless(to(Some("192.0.2.1".parse().unwrap()))).is_empty());
    }

    #[test]
    fn a_file_reads_back_and_nothing_unknown_is_passed_over() {
        let mut f = Firewall::new("Client work", Block);
        f.set_traffic(Traffic::Code, true);
        f.set_site("*.client.example".parse().unwrap(), Some(Allow));
        f.rules = vec![rule(4, Allow, "203.0.113.40", "8443")];
        f.rules[0].note = "staging".into();
        let text = serde_json::to_string(&f).unwrap();
        assert_eq!(serde_json::from_str::<Firewall>(&text).unwrap(), f);
        let short = r#"{"name":"x","start":"block","rules":[{"action":"allow","to":"a.example"}]}"#;
        let mut read: Firewall = serde_json::from_str(short).unwrap();
        assert!(read.rules[0].on && read.rules[0].ports.is_any());
        let mut next = 5;
        read.number(&mut next);
        assert_eq!((read.rules[0].id, next), (5, 6));
        for bad in [
            r#"{"name":"x","start":"block","rule":[]}"#,
            r#"{"name":"x","start":"maybe"}"#,
            r#"{"name":"x","start":"block","allow":["https://a.example"]}"#,
            r#"{"name":"x","start":"block","rules":[{"action":"allow","to":"a.example","port":"1"}]}"#,
        ] {
            assert!(serde_json::from_str::<Firewall>(bad).is_err(), "{bad}");
        }
    }
}
