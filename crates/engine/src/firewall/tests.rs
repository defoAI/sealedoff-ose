// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests the one firewall: whose rules hold, that nothing opens unasked, and that older records mean
//! what they meant.
//!
//! Where it fits: the tests of `mod.rs`. What the rules themselves decide is tested in
//! `crates/firewall`.

use super::*;
use crate::appliances::Internet;
use crate::kinds::Kind;
use crate::testkit::{can_write, manager};

fn names(l: &[&str]) -> Vec<String> {
    l.iter().map(|n| n.to_string()).collect()
}

fn goes(m: &SpaceManager, id: &str, name: &str) -> bool {
    let to = To {
        name: Some(name),
        ip: None,
        port: 443,
    };
    m.try_connection(id, to).unwrap().allowed
}

/// An engine with the Spaces Work, which reaches any website, and Money, which has a list.
fn two() -> (tempfile::TempDir, SpaceManager) {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    for kind in [Kind::Work, Kind::Money] {
        m.create(kind, None).unwrap();
    }
    let work = m.spaces.get_mut("work").unwrap();
    work.protection.network = Network::Direct;
    let money = m.spaces.get_mut("money").unwrap();
    money.protection.network = Network::Allowlist;
    money.allowlist = names(&["bank.example"]);
    (dir, m)
}

fn block_for_all(sites: &[&str]) -> Plan {
    Plan {
        every: Some(Every {
            block: names(sites),
            ..Every::default()
        }),
        ..Plan::default()
    }
}

/// Returns the plan in which `f` has changed Space `id`'s own rules.
fn own(m: &SpaceManager, id: &str, f: impl FnOnce(&mut Own)) -> Plan {
    let mut o = m.own_rules(id).unwrap();
    f(&mut o);
    Plan {
        every: None,
        spaces: BTreeMap::from([(id.to_string(), o)]),
    }
}

fn who(o: Vec<Opens>) -> Vec<String> {
    o.into_iter().map(|o| o.space).collect()
}

#[test]
fn a_block_for_every_space_holds_in_all_that_follow_it() {
    let (_dir, mut m) = two();
    m.change_rules(None, block_for_all(&["ads.example.net"]))
        .unwrap();
    assert!(!goes(&m, "work", "x.ads.example.net") && goes(&m, "work", "example.net"));
    assert!(goes(&m, "money", "bank.example"), "nothing else changes");
    let leaves = own(&m, "work", |o| o.follow = false);
    assert_eq!(who(m.would_open(&leaves)), ["work"], "it is asked about");
    m.change_rules(None, leaves).unwrap();
    assert!(goes(&m, "work", "ads.example.net"));
    let undone = block_for_all(&[]);
    assert_eq!(who(m.would_open(&undone)), Vec::<String>::new());
    let back = own(&m, "work", |o| o.follow = true);
    assert!(m.would_open(&back).is_empty(), "closing asks nothing");
    m.change_rules(None, back).unwrap();
    assert_eq!(who(m.would_open(&undone)), ["work"], "not Money: its list");
}

#[test]
fn a_yes_counts_only_for_the_rules_it_was_given_for() {
    let (_dir, mut m) = two();
    let seen = m.rules_stamp();
    let plan = own(&m, "work", |o| o.allow = names(&["a.example"]));
    m.change_rules(None, block_for_all(&["b.example"])).unwrap();
    let e = m.change_rules(Some(&seen), plan.clone()).unwrap_err();
    assert!(matches!(e, EngineError::Firewall(Wrong::Changed)), "{e}");
    let now = m.rules_stamp();
    m.change_rules(Some(&now), plan).unwrap();
    assert_ne!(m.rules_stamp(), now);
}

#[test]
fn rules_that_can_t_be_kept_are_refused_and_change_nothing() {
    let (_dir, mut m) = two();
    let rule = |to: &str, ports: &str, action| Rule {
        id: 0,
        action,
        to: to.parse().unwrap(),
        ports: ports.parse().unwrap(),
        note: String::new(),
        on: true,
    };
    let stamp = m.rules_stamp();
    for bad in [
        rule("any", "any", Action::Allow),
        rule("*.co.uk", "443", Action::Allow),
    ] {
        let plan = own(&m, "work", |o| o.rules = vec![bad]);
        assert!(m.change_rules(None, plan).is_err());
    }
    let mut all = block_for_all(&[]);
    all.every.as_mut().unwrap().rules = vec![rule("a.example", "443", Action::Allow)];
    assert!(m.change_rules(None, all).is_err(), "it would allow for all");
    assert_eq!(m.rules_stamp(), stamp);
    let good = own(&m, "work", |o| {
        o.rules = vec![rule("any", "22", Action::Block); 2];
    });
    m.change_rules(None, good).unwrap();
    let ids: Vec<u32> = m
        .record("work")
        .unwrap()
        .rules
        .iter()
        .map(|r| r.id)
        .collect();
    assert_eq!(ids, [1, 2]);
}

/// In a record from before, a block always won, however exactly the other list named a website.
#[test]
fn a_record_from_before_means_what_it_meant() {
    let sites = [
        "example.org",
        "mail.example.org",
        "x.mail.example.org",
        "bank.example",
    ];
    let on = |l: &[String], n: &str| l.iter().any(|t| is_under(t, n));
    let (_dir, mut m) = two();
    for case in 0..(1 << 9) {
        let some = |shift: usize| -> Vec<String> {
            let of = sites.iter().enumerate();
            of.filter(|(i, _)| case >> (shift + i) & 1 == 1)
                .map(|(_, s)| s.to_string())
                .collect()
        };
        let mut r = m.record("work").unwrap().clone();
        let (allow, block, any) = (some(0), some(4), case >> 8 & 1 == 1);
        r.protection.network = match any {
            true => Network::Direct,
            false => Network::Allowlist,
        };
        (r.allowlist, r.blocked, r.exact_wins) = (allow.clone(), block.clone(), false);
        r.one_firewall();
        assert_eq!(r.blocked, block, "no block is lost");
        m.spaces.insert("work".into(), r);
        for name in sites.iter().chain(&["news.example.org", "z.example"]) {
            let before = !on(&block, name) && (any || on(&allow, name));
            assert_eq!(goes(&m, "work", name), before, "{name} {allow:?} {block:?}");
        }
    }
}

#[test]
fn a_changed_or_unreadable_record_leaves_no_space_open_that_followed_it() {
    let (dir, mut m) = two();
    m.change_rules(None, block_for_all(&["ads.example.net"]))
        .unwrap();
    let leaves = own(&m, "money", |o| o.follow = false);
    m.change_rules(None, leaves).unwrap();
    let file = dir.path().join(RECORD);
    let mut bytes = std::fs::read(&file).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    std::fs::write(&file, bytes).unwrap();
    m.load_firewall();
    assert!(m.every().lost);
    assert!(
        !goes(&m, "work", "example.com"),
        "offline until it is set again"
    );
    assert!(goes(&m, "money", "bank.example"), "it doesn't follow");
    let again = block_for_all(&["ads.example.net"]);
    assert_eq!(
        who(m.would_open(&again)),
        ["work"],
        "and that is asked about"
    );
    m.change_rules(None, again).unwrap();
    assert!(goes(&m, "work", "example.com") && !goes(&m, "work", "ads.example.net"));
}

#[test]
fn a_throwaway_is_held_back_by_both_exactly_as_they_are() {
    let (_dir, mut m) = two();
    m.change_rules(None, block_for_all(&["ads.example.net", "tracker.example"]))
        .unwrap();
    let mut source = m.record("money").unwrap().clone();
    source.allowlist = names(&["mail.example.org", "ads.example.net"]);
    let mut incognito = m.record("work").unwrap().clone();
    incognito.blocked = names(&["example.org"]);
    incognito.allowlist = names(&["tracker.example"]);
    let mut t = incognito.clone();
    (t.id, t.throwaway, t.limits) = ("t".into(), true, vec![incognito.as_limit()]);
    crate::throwaways::keep_protection(&mut t, &source);
    m.spaces.insert("t".into(), t);
    for (name, why) in [
        ("mail.example.org", "blocked by one, allowed by the other"),
        ("ads.example.net", "an exception of one only"),
        (
            "tracker.example",
            "an exception of one, not on the other's list",
        ),
        ("bank.example", "on no list"),
    ] {
        assert!(!goes(&m, "t", name), "{name}: {why}");
    }
}

#[test]
fn a_change_that_can_t_be_saved_closes_and_opens_nothing() {
    let (dir, mut m) = two();
    can_write(dir.path(), "spaces.json", false);
    let plan = own(&m, "work", |o| {
        o.block = names(&["a.example"]);
        o.follow = false;
    });
    let saved = m.change_rules(None, plan);
    can_write(dir.path(), "spaces.json", true);
    assert!(saved.is_err());
    assert!(!goes(&m, "work", "a.example"), "what was closed is closed");
    assert!(m.record("work").unwrap().follow);
}

#[test]
fn only_a_space_with_appliances_or_a_wall_has_a_machine_in_front() {
    use crate::appliances::ApplianceKind::{Firewall, Tor};
    let (_dir, mut m) = two();
    assert!(m.record("work").unwrap().chain().is_empty());
    m.set_wall("work", true).unwrap();
    assert_eq!(m.record("work").unwrap().chain(), [Firewall]);
    let r = m.spaces.get_mut("money").unwrap();
    r.internet = Internet::Through(vec![Tor]);
    assert_eq!(r.chain(), [Firewall, Tor]);
    r.internet = Internet::Off;
    r.wall = true;
    assert!(r.chain().is_empty());
}

#[test]
fn a_try_says_what_decides_and_what_an_address_would_change() {
    let (_dir, mut m) = two();
    let r = m.spaces.get_mut("work").unwrap();
    r.rules = vec![Rule {
        id: 4,
        action: Action::Block,
        to: "203.0.113.0/24".parse().unwrap(),
        ports: Ports::ANY,
        note: String::new(),
        on: true,
    }];
    let to = |name, ip: Option<&str>| To {
        name,
        ip: ip.map(|i| i.parse().unwrap()),
        port: 443,
    };
    let t = m
        .try_connection("work", to(Some("a.example"), None))
        .unwrap();
    assert!(t.allowed && t.by == By::Setting);
    assert_eq!(t.unless.len(), 1, "the range it could lead to");
    let t = m
        .try_connection("work", to(None, Some("203.0.113.9")))
        .unwrap();
    assert_eq!((t.allowed, t.by), (false, By::Rule(4)));
    for local in ["192.168.1.20", "127.0.0.1", "169.254.169.254", "0.0.0.0"] {
        let t = m.try_connection("work", to(None, Some(local))).unwrap();
        assert!(t.local && !t.allowed, "{local}");
    }
    for local in ["printer.local", "router", "localhost"] {
        assert!(
            m.try_connection("work", to(Some(local), None))
                .unwrap()
                .local
        );
    }
}

/// Going from any website to a list is stricter, but not if the list names what is blocked for every
/// Space: that would be an exception nobody was asked about.
#[test]
fn an_assistant_s_list_opens_nothing_that_is_blocked_for_every_space_unasked() {
    let (_dir, mut m) = two();
    m.change_rules(None, block_for_all(&["ads.example.net"]))
        .unwrap();
    let asks = |sites: &[&str]| {
        let r = m.record("work").unwrap();
        let mut n = r.clone();
        n.allowlist = names(sites);
        n.protection.network = Network::Allowlist;
        m.looser_than(r, &n).iter().any(|d| d.needs_yes)
    };
    assert!(!asks(&["bank.example"]), "stricter, and nothing opens");
    assert!(asks(&["bank.example", "ads.example.net"]));
}
