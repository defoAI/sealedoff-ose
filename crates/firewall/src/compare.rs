// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Finds out whether a change lets out what was stopped before.
//!
//! The user is asked before anything opens, so a change is compared and not guessed at from what kind
//! of change it is: taking out a block can open nothing, and moving a rule can open a lot.
//!
//! How it works: rules treat whole groups of names, addresses and ports alike. One of each group is
//! tried under the rules before and after ([`opened`]). That answers for every connection there is.
//!
//! Where it fits: `crates/engine/src/firewall` calls it for every change before it is made.

use crate::{Place, Rules, To};
use std::collections::BTreeSet;
use std::net::Ipv4Addr;

/// No host name holds this character, so a name with it is on no list, or only under one that is.
const NEW: &str = "\u{1}";

/// The most connections that are tried to find out.
const MOST: usize = 4_000_000;

/// What a change lets out.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Opened {
    /// Whether anything at all is let out, or can be looked up, that was not before.
    pub any: bool,
    /// Whether that holds for a website that no rule names.
    pub everywhere: bool,
}

/// One of each group of names, addresses and ports that the rules treat alike.
struct Groups {
    /// `None` is a connection without a name.
    names: Vec<Option<String>>,
    ips: Vec<Ipv4Addr>,
    ports: Vec<u16>,
}

impl Groups {
    fn of(all: [&Rules; 2]) -> Groups {
        let mut names = BTreeSet::from([NEW.to_string()]);
        let mut ips = BTreeSet::from([0u32]);
        let mut ports = BTreeSet::new();
        let mut name = |n: &str| {
            names.insert(n.to_string());
            names.insert(format!("{NEW}.{n}"));
        };
        for r in all.into_iter().flat_map(Rules::all) {
            for site in r.allow.iter().chain(&r.block).chain(&r.every.block) {
                name(site);
            }
            for rule in r.rules.iter().chain(&r.every.rules) {
                match &rule.to {
                    Place::Any => {}
                    Place::Name(n) | Place::Below(n) => name(n),
                    Place::Net { first, bits } => {
                        let first = u32::from(*first);
                        ips.insert(first);
                        let size = 1u64 << (32 - u32::from(*bits));
                        ips.extend(u32::try_from(u64::from(first) + size));
                    }
                }
            }
        }
        for r in all {
            ports.extend(r.edges());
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

/// Returns what a Space could send out or look up under `after` that it could not under `before`.
pub fn opened(before: &Rules, after: &Rules) -> Opened {
    let mut out = Opened::default();
    if before == after {
        return out;
    }
    let g = Groups::of([before, after]);
    let tries = g.names.len() * g.ips.len() * g.ports.len();
    if tries > MOST {
        // Too much to try. It is asked about, as something that may open anything.
        return Opened {
            any: true,
            everywhere: true,
        };
    }
    for name in &g.names {
        let new = name.as_deref() == Some(NEW);
        let looks = name
            .as_deref()
            .is_some_and(|n| after.may_look_up(n) && !before.may_look_up(n));
        let connects = || {
            g.ips.iter().any(|ip| {
                g.ports.iter().any(|port| {
                    let to = To {
                        name: name.as_deref(),
                        ip: Some(*ip),
                        port: *port,
                    };
                    after.judge(to).0.allows() && !before.judge(to).0.allows()
                })
            })
        };
        if looks || connects() {
            out.any = true;
            out.everywhere |= new;
        }
        if out.everywhere {
            break;
        }
    }
    out
}
