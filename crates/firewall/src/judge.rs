// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Decides whether a connection may go out, and whether a name may be looked up.
//!
//! How it works:
//! - A connection has a port, usually an address, and the names that the address was looked up for.
//!   The first line of the list that fits decides. A line with a name fits if the connection has
//!   that name; a line with addresses fits if it goes to one of them.
//! - An address can belong to several names. The connection may go out if it may for one of them,
//!   because a program can always ask for that name again.
//! - A name is looked up only if some port could be allowed for it. So a Space that may reach one
//!   website can't look up any other name, and can't carry anything out in the names it asks for.
//!
//! Where it fits:
//! - `crates/netbroker/src/broker` asks before it opens a connection or answers a lookup, and
//!   `crates/engine/src/capture` to say what became of one.
//! - [`crate::Firewall::list`] makes the list from what the user set.

use crate::{Place, Ports};
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

/// What a line does with what fits it, and what a firewall does when no line fits.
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

/// One line of a list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    pub action: Action,
    pub to: Place,
    pub ports: Ports,
}

/// A firewall as it is judged: its lines in order, and the starting point.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct List {
    pub lines: Vec<Line>,
    /// What happens to a connection that fits no line.
    pub start: Action,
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

impl Line {
    /// Returns whether the line is about a connection to `to`.
    pub fn fits(&self, to: To<'_>) -> bool {
        let place = self.to == Place::Any
            || to.name.is_some_and(|n| self.to.has_name(n))
            || to.ip.is_some_and(|ip| self.to.has_address(ip));
        place && self.ports.has(to.port)
    }

    /// Returns whether everything that fits `other` fits this line too.
    pub fn covers(&self, other: &Line) -> bool {
        self.to.covers(&other.to) && self.ports.covers(&other.ports)
    }

    /// Returns whether a connection could fit both.
    pub fn meets(&self, other: &Line) -> bool {
        self.to.meets(&other.to) && self.ports.meets(&other.ports)
    }
}

impl List {
    /// Returns the list that lets nothing out and nothing be looked up. An appliance has it until
    /// the engine has told it the real ones.
    pub fn nothing() -> List {
        List {
            lines: Vec::new(),
            start: Action::Block,
        }
    }

    /// Returns what happens to a connection to `to`, and the place in the list of the line that
    /// decided; `None` if it was the starting point.
    pub fn judge(&self, to: To<'_>) -> (Action, Option<usize>) {
        self.lines
            .iter()
            .position(|l| l.fits(to))
            .and_then(|i| Some((self.lines.get(i)?.action, Some(i))))
            .unwrap_or((self.start, None))
    }

    /// Returns whether the name `name` may be looked up: whether a connection to it could be
    /// allowed on any port. A line for addresses says nothing about a name.
    pub fn may_look_up(&self, name: &str) -> bool {
        for l in &self.lines {
            if !l.to.has_name(name) {
                continue;
            }
            match l.action {
                Action::Allow => return true,
                Action::Block if l.ports.is_any() => return false,
                Action::Block => {}
            }
        }
        self.start.allows()
    }
}

/// Returns a short text that differs for lists that differ. The engine compares it with the
/// appliance's own, to see that the lists it sent are the ones in force. It only has to notice a
/// mistake: an appliance that lies could send any text.
pub fn print(lists: &[List]) -> String {
    // The FNV-1a hash.
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for b in as_text(lists).bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// Writes the lists as one text, each part ended so that no two lists give the same.
fn as_text(lists: &[List]) -> String {
    let mut out = String::new();
    for l in lists {
        for x in &l.lines {
            out += &format!("{} {} {}\n", x.action.key(), x.to, x.ports);
        }
        out += &format!("then {}\n", l.start.key());
    }
    out
}

/// Returns whether a connection to `ip` may go out through all of `lists`, when the address was
/// given for `names`. With several names, all lists have to allow it for the same one.
pub fn lets_out(lists: &[List], names: &[String], ip: Ipv4Addr, port: u16) -> bool {
    let all = |name| {
        let to = To {
            name,
            ip: Some(ip),
            port,
        };
        lists.iter().all(|l| l.judge(to).0.allows())
    };
    match names {
        [] => all(None),
        _ => names.iter().any(|n| all(Some(n.as_str()))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(action: Action, to: &str, ports: &str) -> Line {
        Line {
            action,
            to: to.parse().unwrap(),
            ports: ports.parse().unwrap(),
        }
    }

    fn ip(s: &str) -> Ipv4Addr {
        s.parse().unwrap()
    }

    use Action::{Allow, Block};

    #[test]
    fn the_first_line_that_fits_decides() {
        let l = List {
            lines: vec![
                line(Block, "chat.example.org", "any"),
                line(Allow, "example.org", "443"),
                line(Block, "203.0.113.0/24", "any"),
            ],
            start: Block,
        };
        let at = |name, addr: &str, port| {
            l.judge(To {
                name,
                ip: Some(ip(addr)),
                port,
            })
        };
        let other = "198.51.100.1";
        assert_eq!(at(Some("example.org"), other, 443), (Allow, Some(1)));
        assert_eq!(at(Some("chat.example.org"), other, 443), (Block, Some(0)));
        assert_eq!(at(Some("example.org"), other, 80), (Block, None));
        assert_eq!(at(None, other, 443), (Block, None), "no name, no allow");
        // The order holds for names and addresses alike.
        assert_eq!(
            at(Some("example.org"), "203.0.113.9", 443),
            (Allow, Some(1))
        );
        assert_eq!(at(None, "203.0.113.9", 443), (Block, Some(2)));
    }

    #[test]
    fn a_blocked_range_holds_for_a_name_that_leads_there() {
        let l = List {
            lines: vec![line(Block, "203.0.113.0/24", "any")],
            start: Allow,
        };
        let (l, name) = ([l], ["a.example".to_string()]);
        assert!(!lets_out(&l, &name, ip("203.0.113.9"), 443));
        assert!(lets_out(&l, &name, ip("198.51.100.1"), 443));
    }

    #[test]
    fn an_address_of_two_names_goes_out_if_one_of_them_may() {
        let l = List {
            lines: vec![
                line(Allow, "a.example", "443"),
                line(Allow, "b.example", "22"),
            ],
            start: Block,
        };
        let at = |lists: &[List], names: &[&str]| {
            let names: Vec<String> = names.iter().map(|n| n.to_string()).collect();
            lets_out(lists, &names, ip("198.51.100.1"), 443)
        };
        let l = [l];
        assert!(at(&l, &["b.example", "a.example"]));
        assert!(!at(&l, &["b.example"]) && !at(&l, &[]));
        // Two firewalls that each allow another of the names do not allow the connection.
        let other = List {
            lines: vec![line(Allow, "b.example", "443")],
            start: Block,
        };
        let [first] = l;
        assert!(!at(&[first, other], &["b.example", "a.example"]));
        assert!(at(&[], &[]), "no firewall refuses nothing");
    }

    #[test]
    fn every_change_of_the_lists_changes_the_print() {
        let one = List {
            lines: vec![line(Allow, "a.example", "443")],
            start: Block,
        };
        let mut other = one.clone();
        other.start = Allow;
        let all = [
            vec![],
            vec![List::nothing()],
            vec![one.clone()],
            vec![one.clone(), one.clone()],
            vec![other],
        ];
        for (i, a) in all.iter().enumerate() {
            for (j, b) in all.iter().enumerate() {
                assert_eq!(print(a) == print(b), i == j, "{i} {j}");
            }
        }
        assert!(!List::nothing().may_look_up("a.example"));
    }

    #[test]
    fn a_name_is_looked_up_only_if_a_port_could_be_allowed_for_it() {
        let narrow = List {
            lines: vec![
                line(Block, "x.bank.example", "any"),
                line(Block, "bank.example", "25"),
                line(Allow, "bank.example", "443"),
                line(Allow, "203.0.113.0/24", "any"),
            ],
            start: Block,
        };
        assert!(narrow.may_look_up("bank.example") && narrow.may_look_up("www.bank.example"));
        assert!(!narrow.may_look_up("x.bank.example"));
        assert!(
            !narrow.may_look_up("c2VjcmV0.tunnel.example"),
            "nothing is carried out in names"
        );
        let wide = List {
            lines: vec![
                line(Block, "ads.example.net", "any"),
                line(Block, "any", "21"),
            ],
            start: Allow,
        };
        assert!(wide.may_look_up("example.org") && !wide.may_look_up("ads.example.net"));
        // Every website may be reached, so every name has to be found.
        let websites = List {
            lines: vec![line(Allow, "any", "80, 443")],
            start: Block,
        };
        assert!(websites.may_look_up("anything.example"));
    }
}
