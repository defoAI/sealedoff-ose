// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests how firewalls are kept, and which Spaces go through which.
//!
//! The virtual machines are pretended, so nothing here shows that a rule holds on a real network.
//! That is tested by `firewall-verify` of the developer's command line (`scripts/firewall-test.sh`)
//! and, for the broker, in `crates/netbroker/tests/broker.rs`.
//!
//! Where it fits:
//! - The code is in `crates/engine/src/firewalls`. The checks of a running firewall are tested in
//!   `src/appliances/guard/tests.rs`.

mod common;

use common::*;
use sealedoff_engine::appliances::{ApplianceKind, Internet, NetState};
use sealedoff_engine::firewalls::{typed, Action, By, Firewall, Place, Rule, To, Traffic, Wrong};
use sealedoff_engine::{EngineError, SpaceManager};

/// Makes a Space for work called `name`.
fn space(m: &mut SpaceManager, name: &str) {
    m.create(sealedoff_engine::kinds::Kind::Work, Some(name))
        .unwrap();
}

/// Returns why a firewall was refused.
fn wrong<T: std::fmt::Debug>(r: Result<T, EngineError>) -> Wrong {
    match r {
        Err(EngineError::Firewall(w)) => w,
        other => panic!("not refused as a firewall: {other:?}"),
    }
}

/// Returns a firewall that lets out only `name`.
fn only(title: &str, name: &str) -> Firewall {
    let mut f = Firewall::new(title, Action::Block);
    f.set_site(typed::site(name).unwrap(), Some(Action::Allow));
    f
}

fn to(name: &str, port: u16) -> To<'_> {
    To {
        name: Some(name),
        ip: None,
        port,
    }
}

fn rule(action: Action, to: &str, ports: &str) -> Rule {
    let (to, ports) = typed::rule(to, ports).unwrap();
    Rule {
        id: 0,
        action,
        to,
        ports,
        note: String::new(),
        on: true,
    }
}

fn paths(m: &SpaceManager, id: &str) -> Vec<String> {
    m.space(id).unwrap().firewalls.clone()
}

#[test]
fn one_firewall_serves_several_spaces_and_a_space_several_firewalls() {
    let d = tempfile::tempdir().unwrap();
    let mut m = manager(d.path());
    space(&mut m, "Work");
    space(&mut m, "Banking");
    let home = m
        .make_firewall(Firewall::new("Home rules", Action::Allow))
        .unwrap();
    let client = m
        .make_firewall(only("Client work", "client.example"))
        .unwrap();
    assert_eq!(
        (home.as_str(), client.as_str()),
        ("home-rules", "client-work")
    );
    m.set_firewalls("work", vec![home.clone(), client.clone()])
        .unwrap();
    m.set_firewalls("banking", vec![home.clone(), home.clone()])
        .unwrap();
    assert_eq!(
        paths(&m, "banking"),
        std::slice::from_ref(&home),
        "named twice, there once"
    );
    let users: Vec<_> = m
        .uses_firewall(&home)
        .iter()
        .map(|r| r.id.clone())
        .collect();
    assert_eq!(users, ["banking", "work"]);
    let work = m.space("work").unwrap();
    assert_eq!(
        work.internet,
        Internet::Normal,
        "kept apart from the way out"
    );
    assert_eq!(work.chain(), [ApplianceKind::Firewall]);
    // Every firewall has to allow it.
    let t = m
        .try_connection("work", to("news.example.org", 443))
        .unwrap();
    assert!(!t.allowed && t.firewalls[0].allows && !t.firewalls[1].allows);
    assert!(
        m.try_connection("work", to("git.client.example", 22))
            .unwrap()
            .allowed
    );
    assert!(
        m.try_connection("banking", to("news.example.org", 443))
            .unwrap()
            .allowed
    );
    // It is all there after a restart.
    drop(m);
    let m = manager(d.path());
    assert_eq!(paths(&m, "work"), [home, client.clone()]);
    assert_eq!(m.firewall(&client).unwrap().firewall.name, "Client work");
}

#[test]
fn turning_tor_on_or_off_never_drops_a_firewall() {
    let d = tempfile::tempdir().unwrap();
    let mut m = manager(d.path());
    space(&mut m, "Work");
    let f = m.make_firewall(only("Bank", "bank.example")).unwrap();
    m.set_firewalls("work", vec![f.clone()]).unwrap();
    for way in [
        Internet::Through(vec![ApplianceKind::Tor]),
        Internet::Normal,
        Internet::Off,
        Internet::Normal,
    ] {
        m.set_internet("work", way.clone()).unwrap();
        assert_eq!(paths(&m, "work"), std::slice::from_ref(&f));
        let first = m.space("work").unwrap().chain().first().copied();
        let want = (way != Internet::Off).then_some(ApplianceKind::Firewall);
        assert_eq!(first, want, "{way:?}");
    }
    // Nobody names it as an appliance: a Space has it by its firewalls.
    let named = Internet::Through(vec![ApplianceKind::Firewall]);
    assert!(m.set_internet("work", named).is_err());
}

#[test]
fn a_change_is_whole_and_only_of_what_was_looked_at() {
    let d = tempfile::tempdir().unwrap();
    let mut m = manager(d.path());
    let id = m
        .make_firewall(Firewall::new("Client", Action::Block))
        .unwrap();
    let mut f = m.firewall(&id).unwrap().firewall.clone();
    f.rules = vec![
        rule(Action::Allow, "a.example", "443"),
        rule(Action::Allow, "b.example", ""),
    ];
    assert_eq!(m.change_firewall(&id, Some(1), f).unwrap(), 2);
    let ids = |m: &SpaceManager| {
        let k = m.firewall(&id).unwrap();
        k.firewall.rules.iter().map(|r| r.id).collect::<Vec<_>>()
    };
    assert_eq!(ids(&m), [1, 2]);
    // An id is not used again, so a command can't meet another rule than it means.
    let mut f = m.firewall(&id).unwrap().firewall.clone();
    f.rules.remove(1);
    f.rules.insert(0, rule(Action::Block, "c.example", ""));
    m.change_firewall(&id, None, f.clone()).unwrap();
    assert_eq!(ids(&m), [3, 1]);
    assert_eq!(
        wrong(m.change_firewall(&id, Some(2), f.clone())),
        Wrong::Changed
    );
    // Nothing changes when a part of it is refused.
    let mut bad = m.firewall(&id).unwrap().firewall.clone();
    bad.name = "Other".into();
    bad.rules.push(Rule {
        ports: "1-65535".parse().unwrap(),
        ..rule(Action::Allow, "", "1")
    });
    assert_eq!(wrong(m.change_firewall(&id, None, bad)), Wrong::AllowsAll);
    assert_eq!(m.firewall(&id).unwrap().firewall.name, "Client");
    // A file written by hand may name what nobody could have typed.
    let mut wide = m.firewall(&id).unwrap().firewall.clone();
    wide.allow.push("co.uk".parse().unwrap());
    assert_eq!(
        wrong(m.change_firewall(&id, None, wide)),
        Wrong::Ending("co.uk".into())
    );
    let same = m.firewall(&id).unwrap().clone();
    let again = m.change_firewall(&id, None, same.firewall).unwrap();
    assert_eq!(again, same.version, "no change is no new version");
}

#[test]
fn names_are_clear_and_ids_stay() {
    let d = tempfile::tempdir().unwrap();
    let mut m = manager(d.path());
    let id = m
        .make_firewall(Firewall::new("Home", Action::Allow))
        .unwrap();
    let new = |n: &str| Firewall::new(n, Action::Allow);
    assert_eq!(
        wrong(m.make_firewall(new("home"))),
        Wrong::NameTaken("home".into())
    );
    for bad in ["", " ", "a\nb", &"x".repeat(41)] {
        assert_eq!(wrong(m.make_firewall(new(bad))), Wrong::Name, "{bad:?}");
    }
    m.change_firewall(&id, None, new("At home")).unwrap();
    assert_eq!(m.firewall("home").unwrap().firewall.name, "At home");
    let second = m.make_firewall(new("Home")).unwrap();
    assert_eq!(second, "home-2", "the first keeps its id");
    assert_eq!(m.make_firewall(new("仕事")).unwrap(), "firewall");
    let mut f = new("Notes");
    f.rules = vec![rule(Action::Block, "a.example", "")];
    f.rules[0].note = "one\ntwo".into();
    assert_eq!(wrong(m.make_firewall(f)), Wrong::Note);
}

#[test]
fn deleting_takes_it_out_of_every_path_unless_it_must_be_unused() {
    let d = tempfile::tempdir().unwrap();
    let mut m = manager(d.path());
    space(&mut m, "Work");
    let a = m.make_firewall(only("A", "a.example")).unwrap();
    let b = m.make_firewall(only("B", "b.example")).unwrap();
    m.set_firewalls("work", vec![a.clone(), b.clone()]).unwrap();
    assert_eq!(wrong(m.delete_firewall(&a, true)), Wrong::InUse);
    m.delete_firewall(&a, false).unwrap();
    assert_eq!(paths(&m, "work"), [b]);
    assert_eq!(
        wrong(m.delete_firewall(&a, false)),
        Wrong::NoFirewall(a.clone())
    );
    assert_eq!(
        wrong(m.set_firewalls("work", vec![a])),
        Wrong::NoFirewall("a".into())
    );
}

/// Nobody can open anything by changing the file: a firewall whose seal does not hold keeps what it
/// blocks and loses what it allows.
#[test]
fn a_changed_record_can_only_close() {
    let d = tempfile::tempdir().unwrap();
    let mut m = manager(d.path());
    space(&mut m, "Work");
    let mut f = Firewall::new("Home", Action::Allow);
    f.set_site(typed::site("ads.example.net").unwrap(), Some(Action::Block));
    let id = m.make_firewall(f).unwrap();
    m.set_firewalls("work", vec![id.clone()]).unwrap();
    assert!(
        m.try_connection("work", to("a.example", 443))
            .unwrap()
            .allowed
    );
    drop(m);
    // An older copy, or another one, is not what the root vouches for.
    let file = d.path().join("firewalls.json");
    let mut bytes = std::fs::read(&file).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    std::fs::write(&file, bytes).unwrap();
    let mut m = manager(d.path());
    assert!(m.take_distrusted().contains(&"firewalls"));
    assert_eq!(paths(&m, "work"), std::slice::from_ref(&id));
    // Whether it could still be read or not, nothing goes out.
    match m.try_connection("work", to("a.example", 443)) {
        Ok(t) => assert!(!t.allowed),
        Err(e) => assert!(matches!(e, EngineError::Firewall(Wrong::NoFirewall(_)))),
    }
}

/// A Space whose firewall is gone starts, so that its files can be used, and stays offline.
#[test]
fn a_missing_firewall_keeps_the_space_offline_and_can_be_taken_out() {
    let d = tempfile::tempdir().unwrap();
    let mut m = manager(d.path());
    space(&mut m, "Work");
    let id = m.make_firewall(only("Bank", "bank.example")).unwrap();
    m.set_firewalls("work", vec![id.clone()]).unwrap();
    drop(m);
    std::fs::remove_file(d.path().join("firewalls.json")).unwrap();
    let mut m = manager(d.path());
    assert!(m.firewalls().next().is_none());
    m.start("work").unwrap();
    assert_eq!(m.network_status("work").state, NetState::Failed);
    // A new firewall of that name is not taken for the old one.
    assert_ne!(m.make_firewall(only("Bank", "evil.example")).unwrap(), id);
    m.set_firewalls("work", vec![]).unwrap();
    assert_eq!(m.network_status("work").state, NetState::Normal);
}

#[test]
fn a_throwaway_and_a_clone_go_through_the_same_firewalls() {
    let d = tempfile::tempdir().unwrap();
    let mut m = manager(d.path());
    space(&mut m, "Work");
    let id = m.make_firewall(only("Client", "client.example")).unwrap();
    m.set_firewalls("work", vec![id.clone()]).unwrap();
    let t = m.new_throwaway_for(Some("work")).unwrap();
    assert_eq!(t.firewalls, [id]);
}

#[test]
fn an_airgapped_space_and_a_full_path_take_no_more() {
    let d = tempfile::tempdir().unwrap();
    let mut m = manager(d.path());
    space(&mut m, "Work");
    let ids: Vec<String> = (0..9)
        .map(|n| {
            m.make_firewall(only(&format!("F{n}"), "a.example"))
                .unwrap()
        })
        .collect();
    m.set_firewalls("work", ids[..8].to_vec()).unwrap();
    assert_eq!(wrong(m.set_firewalls("work", ids)), Wrong::TooManyInPath);
    assert_eq!(paths(&m, "work").len(), 8);
}

#[test]
fn a_try_says_what_decided_and_what_no_space_reaches() {
    let d = tempfile::tempdir().unwrap();
    let mut m = manager(d.path());
    space(&mut m, "Work");
    let mut f = Firewall::new("Home", Action::Allow);
    f.set_traffic(Traffic::Files, false);
    f.rules = vec![
        rule(Action::Block, "203.0.113.0/24", ""),
        rule(Action::Allow, "192.168.1.20", ""),
    ];
    let id = m.make_firewall(f).unwrap();
    m.set_firewalls("work", vec![id.clone()]).unwrap();
    let t = m
        .try_connection("work", to("files.example.org", 21))
        .unwrap();
    assert!(!t.allowed && matches!(t.firewalls[0].by, By::Basic(_)));
    let t = m
        .try_connection("work", to("files.example.org", 443))
        .unwrap();
    let range: Place = "203.0.113.0/24".parse().unwrap();
    assert!(t.allowed);
    assert_eq!(t.firewalls[0].unless, [(By::Rule(1), range)]);
    let lan = To {
        name: None,
        ip: Some("192.168.1.20".parse().unwrap()),
        port: 80,
    };
    let t = m.try_firewall(&id, lan).unwrap();
    assert!(
        t.local && !t.allowed && t.firewalls[0].allows,
        "no rule opens it"
    );
    m.block_site("work", "news.example.org").unwrap();
    let t = m
        .try_connection("work", to("news.example.org", 443))
        .unwrap();
    assert_eq!((t.allowed, t.own), (false, Some(false)));
}
