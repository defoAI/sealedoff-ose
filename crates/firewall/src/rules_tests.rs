// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests what the rules decide, and that a change that opens something is always seen.
//!
//! `cases.txt` holds decisions of the interactive design that the owner approved; the rules have to
//! decide each the same.
//!
//! Where it fits: the tests of `rules.rs`, and of `compare.rs` against it.

use super::*;
use crate::opened;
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

fn names(l: &[&str]) -> Vec<String> {
    l.iter().map(|n| n.to_string()).collect()
}

fn at(r: &Rules, name: &str, port: u16) -> (Action, By) {
    r.judge(To {
        name: Some(name),
        ip: Some(Ipv4Addr::new(198, 51, 100, 1)),
        port,
    })
}

#[test]
fn the_ports_of_every_kind_of_traffic_can_be_read() {
    for t in Traffic::ALL {
        assert!(!t.ports().is_any(), "{t:?}");
        assert_eq!(Traffic::parse(t.key()), Some(t));
    }
}

#[test]
fn a_list_reaches_its_websites_and_those_under_them() {
    let mut r = Rules::new(Reach::Listed);
    r.allow = names(&["bank.example"]);
    assert_eq!(
        at(&r, "www.bank.example", 443),
        (Allow, By::Allowed("bank.example".into()))
    );
    assert_eq!(at(&r, "notbank.example", 443), (Block, By::Setting));
    assert!(r.may_look_up("bank.example") && !r.may_look_up("example"));
    let bare = To {
        name: None,
        ip: Some(Ipv4Addr::new(198, 51, 100, 1)),
        port: 443,
    };
    assert_eq!(r.judge(bare).0, Block, "an address nobody looked up");
}

#[test]
fn the_website_named_most_exactly_decides_and_a_block_wins_a_tie() {
    let mut r = Rules::new(Reach::Any);
    r.block = names(&["example.org", "tie.example"]);
    r.allow = names(&["mail.example.org", "tie.example"]);
    assert_eq!(at(&r, "mail.example.org", 443).0, Allow);
    assert_eq!(at(&r, "news.example.org", 443).0, Block);
    assert_eq!(at(&r, "tie.example", 443).0, Block);
}

#[test]
fn only_an_exception_that_names_the_same_thing_lifts_a_block_for_every_space() {
    let mut r = Rules::new(Reach::Any);
    r.every.block = names(&["ads.example.net"]);
    r.every.off = BTreeSet::from([Traffic::Files]);
    let ad = |r: &Rules| at(r, "ads.example.net", 443).0;
    assert_eq!(ad(&r), Block);
    r.allow = names(&["example.net"]);
    assert_eq!(ad(&r), Block, "a wider website is no exception");
    r.allow = names(&["ads.example.net", "files.example.org"]);
    assert_eq!(ad(&r), Allow);
    assert_eq!(
        at(&r, "files.example.org", 21),
        (Block, By::EveryKind(Traffic::Files)),
        "a website says nothing about a kind of traffic"
    );
    r.rules = vec![rule(1, Allow, "any", "21")];
    assert_eq!(
        at(&r, "files.example.org", 21).0,
        Block,
        "nor does a port alone"
    );
    r.rules = vec![rule(1, Allow, "files.example.org", "21")];
    assert_eq!(at(&r, "files.example.org", 21), (Allow, By::Rule(1)));
}

#[test]
fn an_exception_from_a_narrow_block_is_none_from_a_wider_one() {
    let mut r = Rules::new(Reach::Any);
    r.every.block = names(&["example.net", "ads.example.net"]);
    r.allow = names(&["ads.example.net"]);
    assert_eq!(
        at(&r, "x.ads.example.net", 443),
        (Allow, By::Allowed("ads.example.net".into())),
        "it is under both, and named"
    );
    r.allow = names(&["net"]);
    assert_eq!(at(&r, "ads.example.net", 443).0, Block);
}

#[test]
fn no_internet_is_no_internet_whatever_a_rule_says() {
    let mut r = Rules::new(Reach::Nothing);
    r.allow = names(&["bank.example"]);
    r.rules = vec![rule(1, Allow, "any", "443")];
    assert_eq!(at(&r, "bank.example", 443), (Block, By::Setting));
    assert!(!r.may_look_up("bank.example"));
}

#[test]
fn a_rule_that_is_off_or_out_of_reach_does_nothing() {
    let mut r = Rules::new(Reach::Any);
    r.rules = vec![rule(1, Block, "203.0.113.0/24", "any")];
    let to = |last: u8| To {
        name: Some("a.example"),
        ip: Some(Ipv4Addr::new(203, 0, last, 9)),
        port: 443,
    };
    assert_eq!(r.judge(to(113)).0, Block, "whatever name leads there");
    assert_eq!(r.judge(to(114)).0, Allow);
    r.rules[0].on = false;
    assert_eq!(r.judge(to(113)).0, Allow);
}

#[test]
fn an_address_of_two_names_goes_out_if_one_of_them_may() {
    let mut r = Rules::new(Reach::Listed);
    r.allow = names(&["a.example"]);
    let ip = Ipv4Addr::new(198, 51, 100, 1);
    assert!(lets_out(&r, &names(&["b.example", "a.example"]), ip, 443));
    assert!(!lets_out(&r, &names(&["b.example"]), ip, 443));
    assert!(!lets_out(&r, &[], ip, 443));
}

#[test]
fn rules_about_everything_and_yeses_for_every_space_are_refused() {
    let mut r = Rules::new(Reach::Listed);
    r.rules = vec![rule(7, Allow, "any", "1-65535")];
    assert_eq!(r.check(), Err(Refused::Everything(7)));
    r.rules = vec![rule(7, Allow, "any", "443"), rule(7, Block, "any", "22")];
    assert_eq!(r.check(), Err(Refused::SameId(7)));
    let every = Every {
        rules: vec![rule(3, Allow, "a.example", "any")],
        ..Every::default()
    };
    assert_eq!(every.check(), Err(Refused::AllowsForAll(3)));
    let mut new = vec![rule(0, Block, "any", "22"), rule(4, Block, "any", "23")];
    number(&mut new);
    assert_eq!(new[0].id, 5);
}

#[test]
fn a_limit_holds_as_it_is_and_only_takes_away() {
    let mut source = Rules::new(Reach::Listed);
    source.allow = names(&["mail.example.org"]);
    let mut own = Rules::new(Reach::Any);
    own.block = names(&["example.org"]);
    own.limits = vec![source];
    assert_eq!(
        at(&own, "mail.example.org", 443),
        (Block, By::Blocked("example.org".into())),
        "what one allows lifts nothing of the other"
    );
    assert_eq!(at(&own, "bank.example", 443), (Block, By::Setting));
    own.block.clear();
    assert_eq!(at(&own, "mail.example.org", 443).0, Allow);
    let was = own.print();
    own.limits.clear();
    assert_ne!(was, own.print());
}

/// Numbers that look random and are the same in every run.
struct Dice(u64);
impl Dice {
    fn roll(&mut self, n: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) as usize % n
    }
    fn of<'a>(&mut self, l: &[&'a str]) -> &'a str {
        l[self.roll(l.len())]
    }
}

const SITES: [&str; 6] = [
    "example.org",
    "mail.example.org",
    "x.mail.example.org",
    "bank.example",
    "ads.example.net",
    "net",
];
const PLACES: [&str; 9] = [
    "any",
    "example.org",
    "*.example.org",
    "mail.example.org",
    "bank.example",
    "203.0.113.0/24",
    "203.0.113.0/30",
    "203.0.113.2",
    "0.0.0.0/1",
];
const PORTS: [&str; 6] = ["any", "443", "80-90", "21", "1-79", "22, 8000-9000"];

fn random(d: &mut Dice) -> Rules {
    let sites = |d: &mut Dice| (0..d.roll(3)).map(|_| d.of(&SITES).to_string()).collect();
    let rules = |d: &mut Dice, all: bool| {
        let mut l = Vec::new();
        for id in 1..=d.roll(4) as u32 {
            let action = match all || d.roll(2) == 0 {
                true => Block,
                false => Allow,
            };
            let mut r = rule(id, action, d.of(&PLACES), d.of(&PORTS));
            r.on = d.roll(5) != 0;
            l.push(r);
        }
        l
    };
    Rules {
        reach: [Reach::Any, Reach::Listed, Reach::Nothing][d.roll(7) % 3],
        allow: sites(d),
        block: sites(d),
        rules: rules(d, false),
        every: Every {
            block: sites(d),
            off: Traffic::ALL
                .into_iter()
                .filter(|_| d.roll(4) == 0)
                .collect(),
            rules: rules(d, true),
        },
        limits: Vec::new(),
    }
}

fn anywhere(d: &mut Dice) -> (Option<&'static str>, Ipv4Addr, u16) {
    let name = d.of(&[
        "",
        "example.org",
        "mail.example.org",
        "a.x.mail.example.org",
        "bank.example",
        "ads.example.net",
        "other.net",
        "z.example",
    ]);
    let ip = d.of(&[
        "203.0.113.1",
        "203.0.113.2",
        "203.0.113.9",
        "8.8.8.8",
        "200.1.1.1",
    ]);
    let port = [21, 22, 80, 85, 443, 993, 3389, 8500, 65535][d.roll(9)];
    (
        (!name.is_empty()).then_some(name),
        ip.parse().unwrap(),
        port,
    )
}

/// Whatever is tried at random, nothing gets out that the comparison did not see.
#[test]
fn nothing_opens_that_the_comparison_does_not_see() {
    let mut d = Dice(11);
    let mut seen = 0;
    for _ in 0..4000 {
        let mut before = random(&mut d);
        if d.roll(3) == 0 {
            before.limits.push(random(&mut d));
        }
        // Mostly a small change, as a person makes one.
        let mut after = before.clone();
        let other = random(&mut d);
        match d.roll(8) {
            7 => after.limits = vec![other],
            0 => after.reach = other.reach,
            1 => after.allow = other.allow,
            2 => after.block = other.block,
            3 => after.rules = other.rules,
            4 => after.rules.reverse(),
            5 => after.every = other.every,
            _ => after = other,
        }
        let says = opened(&before, &after);
        for _ in 0..60 {
            let (name, ip, port) = anywhere(&mut d);
            let to = To {
                name,
                ip: Some(ip),
                port,
            };
            let opens = after.judge(to).0.allows() && !before.judge(to).0.allows();
            let looks = name.is_some_and(|n| after.may_look_up(n) && !before.may_look_up(n));
            assert!(
                says.any || !(opens || looks),
                "{to:?}\n{before:?}\n{after:?}"
            );
            seen += usize::from(opens);
        }
    }
    assert!(seen > 2000, "{seen} connections opened");
}

/// What a connection may do on some port, its name may be looked up for.
#[test]
fn a_name_that_may_be_connected_to_may_be_looked_up() {
    let mut d = Dice(5);
    for _ in 0..4000 {
        let r = random(&mut d);
        let (name, _, port) = anywhere(&mut d);
        let Some(name) = name else { continue };
        let to = To {
            name: Some(name),
            ip: None,
            port,
        };
        assert!(
            !r.judge(to).0.allows() || r.may_look_up(name),
            "{name} {r:?}"
        );
    }
}

/// The decisions of the approved design, one in each line: the rules as JSON, a name, a port, and
/// whether it goes out.
#[test]
fn the_rules_decide_as_the_approved_design_does() {
    let mut n = 0;
    for line in include_str!("cases.txt")
        .lines()
        .filter(|l| !l.starts_with('#'))
    {
        let w: Vec<&str> = line.split('\t').collect();
        let r: Rules = serde_json::from_str(w[0]).unwrap();
        let to = To {
            name: Some(w[1]),
            ip: None,
            port: w[2].parse().unwrap(),
        };
        assert_eq!(r.judge(to).0.allows(), w[3] == "out", "{line}");
        n += 1;
    }
    assert!(n >= 400, "{n} cases");
}
