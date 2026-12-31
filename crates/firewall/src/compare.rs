// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tells whether a change of a Space's firewalls lets out something that was stopped before.
//!
//! SealedOff asks the user before anything is let out that was not, whoever asked for the change. So
//! it must know this from the rules themselves and not from the kind of the change: a rule that
//! moves can open something, and a firewall that is taken out may have stopped nothing.
//!
//! How it works: the rules divide all names, addresses and ports into a few groups that every rule
//! treats alike. One of each group is judged before and after the change, in every combination. That
//! answers for all of them. With so many rules that this would take long, the answer is yes, and the
//! user is asked once more than needed.
//!
//! Where it fits:
//! - `crates/host/src/control` asks before a change of the app or an assistant.

use crate::judge::lets_out;
use crate::{List, Place};
use std::collections::BTreeSet;
use std::net::Ipv4Addr;

/// The most work that is done to find out, in comparisons of a connection with a line.
const MOST: usize = 100_000_000;

/// One of each group of names, addresses and ports that the lines of `lists` treat alike.
struct Groups {
    /// `None` is a connection without a name.
    names: Vec<Option<String>>,
    ips: Vec<Ipv4Addr>,
    ports: Vec<u16>,
}

impl Groups {
    fn of<'a>(lists: impl Iterator<Item = &'a List>) -> Groups {
        // No host name holds this character, so a name with it is in no line, or only under one.
        const NEW: &str = "\u{1}";
        let mut names = BTreeSet::from([NEW.to_string()]);
        let (mut ips, mut ports) = (BTreeSet::from([0u32]), BTreeSet::from([1u16]));
        for l in lists.flat_map(|l| &l.lines) {
            match &l.to {
                Place::Any => {}
                Place::Name(n) | Place::Below(n) => {
                    names.insert(n.clone());
                    names.insert(format!("{NEW}.{n}"));
                }
                Place::Net { first, bits } => {
                    // A group of addresses begins where a range begins, or right after one.
                    let first = u32::from(*first);
                    let size = 1u64 << (32 - u32::from((*bits).min(32)));
                    ips.insert(first);
                    ips.extend(u32::try_from(u64::from(first) + size));
                }
            }
            for (a, b) in l.ports.spans() {
                ports.insert((*a).max(1));
                ports.extend(b.checked_add(1));
            }
        }
        Groups {
            names: std::iter::once(None)
                .chain(names.into_iter().map(Some))
                .collect(),
            ips: ips.into_iter().map(Ipv4Addr::from).collect(),
            ports: ports.into_iter().collect(),
        }
    }
}

/// Returns whether a Space whose firewalls were `before` and are now `after` could send something out,
/// or look a name up, that it could not before. Each is the lists of all firewalls in its path.
pub fn loosens(before: &[List], after: &[List]) -> bool {
    let g = Groups::of(before.iter().chain(after));
    let lines: usize = before.iter().chain(after).map(|l| l.lines.len() + 1).sum();
    let work = [g.names.len(), g.ips.len(), g.ports.len(), lines]
        .iter()
        .try_fold(1usize, |a, b| a.checked_mul(*b));
    if work.is_none_or(|w| w > MOST) {
        return before != after;
    }
    let finds = |lists: &[List], n: &str| lists.iter().all(|l| l.may_look_up(n));
    let names = g.names.iter().flatten();
    if names
        .into_iter()
        .any(|n| finds(after, n) && !finds(before, n))
    {
        return true;
    }
    g.names.iter().any(|name| {
        let name: &[String] = name.as_slice();
        g.ips.iter().any(|ip| {
            g.ports
                .iter()
                .any(|p| lets_out(after, name, *ip, *p) && !lets_out(before, name, *ip, *p))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Action, Line};

    fn list(lines: &[&str], start: Action) -> List {
        let line = |l: &&str| {
            let w: Vec<&str> = l.split(' ').collect();
            Line {
                action: Action::parse(w[0]).unwrap(),
                to: w[1].parse().unwrap(),
                ports: w[2].parse().unwrap(),
            }
        };
        List {
            lines: lines.iter().map(line).collect(),
            start,
        }
    }

    use Action::{Allow, Block};

    #[test]
    fn only_what_opens_something_is_looser() {
        let same = |a: &[&str], b: &[&str], start| {
            let (a, b) = ([list(a, start)], [list(b, start)]);
            (loosens(&a, &b), loosens(&b, &a))
        };
        let looser = (true, false);
        let stricter = (false, true);
        assert_eq!(same(&[], &["allow a.example 443"], Block), looser);
        assert_eq!(same(&[], &["block a.example 443"], Allow), stricter);
        assert_eq!(
            same(&["allow a.example any"], &["allow x.a.example 443"], Block),
            stricter
        );
        assert_eq!(
            same(
                &["block 203.0.113.0/24 any"],
                &["block 203.0.113.0/25 any"],
                Allow
            ),
            looser
        );
        assert_eq!(
            same(&["block any 80-90"], &["block any 80-89"], Allow),
            looser
        );
        // A rule that does nothing changes nothing.
        let first = "block a.example any";
        assert_eq!(
            same(&[first], &[first, "allow www.a.example 443"], Block),
            (false, false)
        );
        // The same rules in another order.
        let (x, y) = ("block a.example any", "allow www.a.example 443");
        assert_eq!(same(&[x, y], &[y, x], Block), looser);
        // Two rules for different things may stand in any order.
        let (x, y) = ("allow a.example any", "allow b.example any");
        assert_eq!(same(&[x, y], &[y, x], Block), (false, false));
        assert_eq!(
            same(&["allow a.example any"], &["allow b.example any"], Block),
            (true, true)
        );
    }

    #[test]
    fn a_firewall_taken_out_or_put_in_counts_by_what_the_others_do() {
        let (home, bank) = (list(&[], Allow), list(&["allow bank.example 443"], Block));
        let both = [home.clone(), bank.clone()];
        assert!(
            !loosens(std::slice::from_ref(&bank), &both),
            "one more never opens anything"
        );
        assert!(
            !loosens(&both, std::slice::from_ref(&bank)),
            "this one stopped nothing"
        );
        assert!(loosens(&both, &[home]));
        assert!(loosens(&[bank], &[]));
    }

    /// The groups answer for every connection: whatever is tried at random, nothing gets out that the
    /// comparison did not say.
    #[test]
    fn nothing_opens_that_the_comparison_does_not_see() {
        let mut x = 11u64;
        let mut pick = move |n: usize| {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (x >> 33) as usize % n
        };
        let places = [
            "any",
            "a.example",
            "*.a.example",
            "b.a.example",
            "c.example",
            "203.0.113.0/24",
            "203.0.113.0/30",
            "203.0.113.2",
            "0.0.0.0/1",
            "255.255.255.255",
        ];
        let ports = ["any", "80", "80-90", "85-65535", "1-79", "443,8080"];
        let names = [
            None,
            Some("a.example"),
            Some("b.a.example"),
            Some("x.b.a.example"),
            Some("c.example"),
            Some("z.example"),
        ];
        let ips = [
            "203.0.113.1",
            "203.0.113.2",
            "203.0.113.4",
            "203.0.114.0",
            "9.9.9.9",
            "255.255.255.255",
            "0.0.0.0",
        ];
        let mut seen = [0, 0];
        for _ in 0..400 {
            let mut path = || -> Vec<List> {
                (0..=pick(2))
                    .map(|_| {
                        let lines: Vec<String> = (0..pick(4))
                            .map(|_| {
                                let a = ["allow", "block"][pick(2)];
                                format!(
                                    "{a} {} {}",
                                    places[pick(places.len())],
                                    ports[pick(ports.len())]
                                )
                            })
                            .collect();
                        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
                        list(&lines, [Allow, Block][pick(2)])
                    })
                    .collect()
            };
            let (before, after) = (path(), path());
            let said = loosens(&before, &after);
            let mut opens = false;
            for n in names {
                let name: Vec<String> = n.iter().map(|n| n.to_string()).collect();
                for ip in ips {
                    for p in [1, 79, 80, 84, 85, 90, 91, 443, 8080, 65535] {
                        let ip = ip.parse().unwrap();
                        opens |= lets_out(&after, &name, ip, p) && !lets_out(&before, &name, ip, p);
                    }
                }
            }
            assert!(said || !opens, "{before:?}\n{after:?}");
            seen[usize::from(said)] += 1;
        }
        assert!(seen[0] > 20 && seen[1] > 20, "both answers came: {seen:?}");
    }

    #[test]
    fn the_largest_firewalls_are_compared_in_a_moment_or_asked_about() {
        let lines: Vec<String> = (0..200)
            .map(|n| format!("allow s{n}.example {}", n + 1))
            .chain((0..200).map(|n| format!("block 203.0.{n}.0/24 {}", n + 300)))
            .collect();
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        let big = list(&lines, Block);
        let began = std::time::Instant::now();
        assert!(loosens(
            std::slice::from_ref(&big),
            &[list(&lines[1..], Block)]
        ));
        assert!(!loosens(
            std::slice::from_ref(&big),
            std::slice::from_ref(&big)
        ));
        assert!(began.elapsed().as_secs() < 5);
    }
}
