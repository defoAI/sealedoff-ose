// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Says in words what a change of the firewall's rules does, and for which Spaces it opens something.
//!
//! Whether the user is asked depends only on what could get out afterwards and could not before. So
//! it does not matter who asks, or in which way: a rule that only moves can open something, and one
//! that is taken out may have stopped nothing.
//!
//! Where it fits:
//! - `sure.rs` asks before the app's changes, and `acts/` before an assistant's, with the same lines.
//! - The comparison itself is `would_open` in `crates/engine/src/firewall`.

use super::words::{self, line, Line, Val};
use sealedoff_engine::firewall::{Opens, Own, Place, Plan, Reach, Rule, To};
use sealedoff_engine::{SpaceManager, SpaceRecord};
use std::collections::BTreeMap;

/// How many rules a question names. More are counted.
const NAMED: usize = 12;

/// Returns the plan in which `change` has changed Space `r`'s own rules.
pub(crate) fn own_plan(r: &SpaceRecord, change: impl FnOnce(&mut Own)) -> Plan {
    let mut own = Own {
        allow: r.allowlist.clone(),
        block: r.blocked.clone(),
        rules: r.rules.clone(),
        follow: r.follow,
    };
    change(&mut own);
    Plan {
        every: None,
        spaces: BTreeMap::from([(r.id.clone(), own)]),
    }
}

/// Returns one rule as the user reads it.
fn rule(r: &Rule) -> Line {
    let key = match (r.action.allows(), r.ports.is_any()) {
        (true, true) => "ask.fw.rule.allow",
        (true, false) => "ask.fw.rule.allowOn",
        (false, true) => "ask.fw.rule.block",
        (false, false) => "ask.fw.rule.blockOn",
    };
    let to = match &r.to {
        Place::Any => Val::Word("ask.fw.anywhere".into()),
        // All of it, because nobody reads the size of a range from a number after a stroke.
        Place::Net { first, bits } if *bits < 32 => {
            let last = u32::from(*first) | (u32::MAX >> bits);
            Val::Is(format!("{first} – {}", std::net::Ipv4Addr::from(last)))
        }
        p => Val::Is(p.to_string()),
    };
    line(key).with("to", to).is("ports", r.ports.to_string())
}

/// Returns the lines that say how exact rules differ. `keys` are the headings for added rules, for
/// rules that go, and for another order; `name` is the Space's, if it is about one.
fn rules_differ(keys: [&'static str; 3], name: &str, was: &[Rule], new: &[Rule]) -> Vec<Line> {
    let said = |r: &Rule| (r.action, r.to.clone(), r.ports.clone());
    let on = |l: &[Rule]| -> Vec<Rule> { l.iter().filter(|r| r.on).cloned().collect() };
    let (was, new) = (on(was), on(new));
    let only = |a: &[Rule], b: &[Rule]| -> Vec<Rule> {
        let there = |r: &&Rule| !b.iter().any(|o| said(o) == said(r));
        a.iter().filter(there).cloned().collect()
    };
    let (added, gone) = (only(&new, &was), only(&was, &new));
    let mut out = Vec::new();
    let [adds, drops, order] = keys;
    for (key, rules) in [(adds, &added), (drops, &gone)] {
        if rules.is_empty() {
            continue;
        }
        out.push(line(key).is("name", name));
        out.extend(rules.iter().take(NAMED).map(rule));
        let more = rules.len().saturating_sub(NAMED);
        if more > 0 {
            out.push(line("ask.fw.more").with("n", Val::Count(more as u64)));
        }
    }
    let moved = || was.iter().map(said).ne(new.iter().map(said));
    if added.is_empty() && gone.is_empty() && moved() {
        out.push(line(order).is("name", name));
    }
    out
}

/// Returns the names of `a` that are not in `b`.
fn only(a: &[String], b: &[String]) -> Vec<String> {
    a.iter().filter(|n| !b.contains(n)).cloned().collect()
}

/// Returns the lines that say what `plan` changes.
pub(super) fn differs(m: &SpaceManager, plan: &Plan) -> Vec<Line> {
    let mut out = Vec::new();
    let mut sites = |key, name: &str, sites: Vec<String>| {
        if !sites.is_empty() {
            out.push(words::sites(key, name, &sites));
        }
    };
    if let Some(e) = &plan.every {
        let was = &m.every().every;
        sites("ask.fw.every.block", "", only(&e.block, &was.block));
        sites("ask.fw.every.unblock", "", only(&was.block, &e.block));
    }
    for (id, own) in &plan.spaces {
        let Some(r) = m.space(id) else { continue };
        let listed = r.settings().network == sealedoff_policy::Network::Allowlist;
        let allows = match listed {
            true => "ask.sites.add",
            false => "ask.fw.allow",
        };
        sites(allows, &r.name, only(&own.allow, &r.allowlist));
        sites("ask.sites.remove", &r.name, only(&r.allowlist, &own.allow));
        sites("ask.sites.block", &r.name, only(&own.block, &r.blocked));
        sites("ask.sites.unblock", &r.name, only(&r.blocked, &own.block));
    }
    if let Some(e) = &plan.every {
        let was = m.every();
        for (key, a, b) in [
            ("ask.fw.every.off", &e.off, &was.every.off),
            ("ask.fw.every.on", &was.every.off, &e.off),
        ] {
            for k in a.difference(b) {
                let kind = Val::Word(format!("fw.kind.{}", k.key()));
                out.push(line(key).with("kind", kind));
            }
        }
        let keys = [
            "ask.fw.every.adds",
            "ask.fw.every.drops",
            "ask.fw.every.order",
        ];
        out.extend(rules_differ(keys, "", &was.every.rules, &e.rules));
        if was.lost {
            out.push(line("ask.fw.every.again"));
        }
    }
    for (id, own) in &plan.spaces {
        let Some(r) = m.space(id) else { continue };
        let keys = ["ask.fw.adds", "ask.fw.drops", "ask.fw.order"];
        out.extend(rules_differ(keys, &r.name, &r.rules, &own.rules));
        if own.follow != r.follow {
            let key = match own.follow {
                true => "ask.fw.follows",
                false => "ask.fw.leaves",
            };
            out.push(line(key).is("name", &r.name));
        }
    }
    out
}

/// Returns the lines that say for whom `plan` opens something, and what stays stopped although the
/// change names it.
pub(super) fn effect(m: &SpaceManager, plan: &Plan, opens: &[Opens]) -> Vec<Line> {
    let mut out = Vec::new();
    if plan.every.is_some() {
        let name = |o: &Opens| m.space(&o.space).map(|r| r.name.clone());
        let names: Vec<String> = opens.iter().filter_map(name).collect();
        if !names.is_empty() {
            out.push(line("ask.fw.opens").with("spaces", Val::List(names)));
        }
    }
    for (id, own) in &plan.spaces {
        let Some(r) = m.space(id) else { continue };
        let then = m.rules_after(plan, r);
        // Without internet nothing is reached, and the Space's page says so.
        if then.reach == Reach::Nothing {
            continue;
        }
        let mut named = only(&own.allow, &r.allowlist);
        named.extend(only(&r.blocked, &own.block));
        named.retain(|n| {
            let to = To {
                name: Some(n),
                ip: None,
                port: 443,
            };
            !then.judge(to).0.allows()
        });
        if !named.is_empty() {
            out.push(words::sites("ask.fw.still", &r.name, &named));
        }
    }
    out
}

// Tests may panic: that is how a test fails.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
#[cfg(test)]
mod tests {
    use super::*;
    use sealedoff_engine::firewall::{Action, Every, Traffic};
    use sealedoff_engine::kinds::Kind;

    fn engine() -> (tempfile::TempDir, SpaceManager) {
        let dir = tempfile::tempdir().unwrap();
        let mut m = sealedoff_engine::testkit::manager(dir.path());
        m.create(Kind::Work, None).unwrap();
        (dir, m)
    }

    fn said(m: &SpaceManager, plan: &Plan) -> Vec<String> {
        let t = sealedoff_desktop_macos::Strings::load();
        let all = differs(m, plan).into_iter();
        let all = all.chain(effect(m, plan, &m.would_open(plan)));
        all.map(|l| l.say(&t)).collect()
    }

    fn rule_to(to: &str, ports: &str) -> Rule {
        Rule {
            id: 0,
            action: Action::Allow,
            to: to.parse().unwrap(),
            ports: ports.parse().unwrap(),
            note: String::new(),
            on: true,
        }
    }

    #[test]
    fn a_question_names_the_whole_of_what_changes() {
        let (_dir, m) = engine();
        let r = m.space("work").unwrap().clone();
        let plan = own_plan(&r, |o| {
            o.rules = vec![rule_to("198.51.100.0/24", "8000-8100")];
        });
        let all = said(&m, &plan).join("\n");
        assert!(all.contains("198.51.100.0 – 198.51.100.255"), "{all}");
        assert!(all.contains("8000-8100"), "{all}");
        let many = own_plan(&r, |o| {
            o.rules = (1..=15)
                .map(|n| rule_to(&format!("203.0.113.{n}"), "22"))
                .collect();
        });
        assert!(
            said(&m, &many).last().unwrap().contains('3'),
            "the rest is counted"
        );
    }

    #[test]
    fn what_stays_stopped_is_said() {
        let (_dir, mut m) = engine();
        let every = Every {
            block: vec!["example.org".into()],
            off: [Traffic::Mail].into(),
            rules: Vec::new(),
        };
        let all = Plan {
            every: Some(every),
            ..Plan::default()
        };
        m.change_rules(None, all).unwrap();
        let mut r = m.space("work").unwrap().clone();
        r.blocked = vec!["mail.example.org".into()];
        let plan = own_plan(&r, |_| {});
        m.change_rules(None, plan).unwrap();
        let r = m.space("work").unwrap().clone();
        let unblocks = own_plan(&r, |o| o.block.clear());
        let all = said(&m, &unblocks).join("\n");
        assert!(all.contains("mail.example.org"), "{all}");
        assert_eq!(effect(&m, &unblocks, &[]).len(), 1, "{all}");
        let undone = Plan {
            every: Some(Every::default()),
            ..Plan::default()
        };
        let all = said(&m, &undone).join("\n");
        assert!(all.contains("example.org") && all.contains("Work"), "{all}");
    }
}
