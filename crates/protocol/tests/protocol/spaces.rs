// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks the limits of the messages about appliances, network probes, a Space's memory and its
//! language.
//!
//! Where it fits:
//! - The limits are in `src/messages/appliance.rs`, `src/messages/validate.rs` and
//!   `src/languages.rs`.

use crate::frames::Rng;
use crate::samples::*;
use sealedoff_protocol::*;

/// The connections and circuits that an appliance reports are checked field by field, and the
/// longest report fits a frame.
#[test]
fn an_appliances_connections_hold_their_limits_and_fit_a_frame() {
    // The largest report: as many connections as allowed, with long names, and as many circuits.
    let long = format!("{}.example", "a".repeat(63));
    let full = GuestMsg::ApplianceFlows {
        flows: vec![flow(&long, Some(1)); MAX_FLOWS_REPORTED],
        circuits: vec![
            Circuit {
                id: 1,
                relays: (1..=MAX_RELAYS as u8).map(relay).collect()
            };
            MAX_CIRCUITS
        ],
    };
    assert!(full.validate().is_ok());
    assert!(encode(&full).is_ok(), "the largest report fits a frame");
    let too_many = GuestMsg::ApplianceFlows {
        flows: vec![flow("a.example", None); MAX_FLOWS_REPORTED + 1],
        circuits: vec![],
    };
    assert!(too_many.validate().is_err());
    let bad_flow = |f: FlowInfo| GuestMsg::ApplianceFlows {
        flows: vec![f],
        circuits: vec![],
    };
    assert!(
        bad_flow(flow("", None)).validate().is_ok(),
        "an address the Space knew"
    );
    for name in ["bad name", "a\nb.example", "-x.example", "evil<script>"] {
        assert!(bad_flow(flow(name, None)).validate().is_err(), "{name:?}");
    }
    assert!(bad_flow(flow("a.example", Some(0))).validate().is_err());
    let bad_circuit = |c: Circuit| GuestMsg::ApplianceFlows {
        flows: vec![],
        circuits: vec![c],
    };
    let mut c = circuit(3);
    c.relays[0].fingerprint = "ZZ".into();
    assert!(bad_circuit(c).validate().is_err());
    let mut c = circuit(3);
    c.relays[1].nickname = "has space".into();
    assert!(bad_circuit(c).validate().is_err());
    let mut c = circuit(3);
    c.relays[2].country = "deu".into();
    assert!(bad_circuit(c).validate().is_err());
    assert!(bad_circuit(Circuit {
        id: 3,
        relays: vec![]
    })
    .validate()
    .is_err());
    assert!(bad_circuit(Circuit {
        id: 0,
        relays: vec![relay(1)]
    })
    .validate()
    .is_err());
    let block = |names: Vec<String>| HostMsg::ApplianceBlock { names };
    assert!(block(vec!["ads.example.net".into()]).validate().is_ok());
    assert!(block(vec!["no spaces".into()]).validate().is_err());
    assert!(block(vec!["a.example".into(); MAX_RULE_NAMES + 1])
        .validate()
        .is_err());
}

/// Messages to and from appliances and probes arrive as they were sent, and refuse a bad name, time
/// or text.
#[test]
fn appliance_and_probe_messages_are_checked() {
    let good = [
        HostMsg::ApplianceStart {
            role: ApplianceRole::Tor,
            rules: NetRules::Allowlist(vec!["bank.example".into(), "www.bank.example".into()]),
            keeps: true,
            last: true,
            vpn: None,
        },
        HostMsg::ApplianceRules {
            rules: NetRules::Direct,
        },
        HostMsg::ApplianceStatus,
        HostMsg::ExitCheck,
        HostMsg::Hold { hold: true },
        HostMsg::NetProbe {
            probe: Probe::Resolve {
                name: "check.torproject.org".into(),
            },
        },
        HostMsg::NetProbe {
            probe: Probe::Http {
                name: "check.torproject.org".into(),
                secs: 20,
            },
        },
        HostMsg::NetProbe {
            probe: Probe::Leaks { secs: 2 },
        },
        HostMsg::ApplianceFlows,
        HostMsg::ApplianceClose { id: 12 },
        HostMsg::ApplianceBlock {
            names: vec!["ads.example.net".into()],
        },
        HostMsg::ApplianceNewPath,
        HostMsg::ApplianceStart {
            role: ApplianceRole::PiHole,
            rules: NetRules::Direct,
            keeps: false,
            last: true,
            vpn: None,
        },
        HostMsg::ApplianceAllow {
            names: vec!["shop.example.net".into()],
        },
        HostMsg::AppliancePause { secs: 300 },
        HostMsg::ApplianceStopped,
    ];
    let mut stream = Vec::new();
    for m in &good {
        assert_eq!(m.validate(), Ok(()), "{m:?}");
        stream.extend(encode(m).unwrap());
    }
    let mut d = Decoder::<HostMsg>::new();
    d.push(&stream);
    let mut got = Vec::new();
    while let Some(m) = d.next_msg().unwrap() {
        got.push(m);
    }
    assert_eq!(got, good);

    // What a Pi-hole reports is a few names of hosts, a count and a time.
    let stopped = |recent: Vec<String>, paused_secs| GuestMsg::ApplianceStopped {
        count: 7,
        recent,
        paused_secs,
    };
    let ad = || "ads.example.net".to_string();
    assert_eq!(stopped(vec![ad()], 300).validate(), Ok(()));
    assert!(stopped(vec!["<b>".into()], 0).validate().is_err());
    assert!(stopped(vec![ad(); MAX_STOPPED_REPORTED + 1], 0)
        .validate()
        .is_err());
    assert!(stopped(vec![], MAX_FILTER_PAUSE + 1).validate().is_err());

    let bad = [
        HostMsg::ApplianceAllow {
            names: vec!["a b".into()],
        },
        HostMsg::AppliancePause {
            secs: MAX_FILTER_PAUSE + 1,
        },
        HostMsg::ApplianceRules {
            rules: NetRules::Allowlist(vec!["bank.example; rm -rf /".into()]),
        },
        HostMsg::ApplianceRules {
            rules: NetRules::Allowlist(vec!["a.example".into(); MAX_RULE_NAMES + 1]),
        },
        HostMsg::NetProbe {
            probe: Probe::Resolve {
                name: "-oProxy=evil".into(),
            },
        },
        HostMsg::NetProbe {
            probe: Probe::Http {
                name: "x".repeat(64),
                secs: 5,
            },
        },
        HostMsg::NetProbe {
            probe: Probe::Http {
                name: "check.torproject.org".into(),
                secs: 0,
            },
        },
        HostMsg::NetProbe {
            probe: Probe::Leaks { secs: 61 },
        },
    ];
    for m in &bad {
        assert!(m.validate().is_err(), "{m:?} must be refused");
    }
    let state = |progress, detail: &str| {
        GuestMsg::ApplianceState(ApplianceState {
            ready: false,
            progress,
            time: 0,
            lookups: 0,
            carried: 0,
            refused: 0,
            detail: detail.into(),
        })
    };
    assert!(state(101, "").validate().is_err());
    assert!(state(50, "two\nlines").validate().is_err());
    assert!(state(50, &"x".repeat(MAX_DETAIL + 1)).validate().is_err());
    assert!(GuestMsg::Probed {
        ok: true,
        detail: "\u{7}".into()
    }
    .validate()
    .is_err());
    assert!(PROBE_PORTS.contains(&61900) && !PROBE_PORTS.contains(&443));
}

/// The language of a Space is one of the list, and its locale and time zone are plain names. They
/// become a variable of every app, the name of a file and a path.
#[test]
fn a_spaces_language_is_one_of_the_list() {
    assert!(encode(&language("de", "de_AT", "Europe/Vienna")).is_ok());
    assert!(encode(&language("en-US", "en_US", "UTC")).is_ok());
    for (tag, locale, zone) in [
        ("", "de", "UTC"),
        ("qps", "de", "UTC"),
        ("../de", "de", "UTC"),
        ("de", "de_AT.UTF-8", "UTC"),
        ("de", "../de", "UTC"),
        ("de", "de", ""),
        ("de", "de", "../../etc/passwd"),
        ("de", "de", "/etc/passwd"),
        ("de", "de", "UTC\nX=1"),
    ] {
        assert!(
            encode(&language(tag, locale, zone)).is_err(),
            "{tag:?} {locale:?} {zone:?}"
        );
    }
    let list = |l: &[&str]| {
        encode(&HostMsg::Translations {
            languages: l.iter().map(|s| s.to_string()).collect(),
        })
    };
    assert!(list(&[]).is_ok() && list(&["de", "zh-Hans"]).is_ok());
    assert!(list(&["de", "tlh"]).is_err());
    let every: Vec<&str> = languages::LANGUAGES.iter().map(|l| l.tag).collect();
    assert!(list(&every).is_ok());
    assert!(list(&[every.as_slice(), &["de"]].concat()).is_err());
}

/// The agent reads what the engine sends with the same care: a frame that was changed on the way
/// ends in a message within its limits or in an error.
#[test]
fn a_changed_language_never_gets_past_its_limits() {
    let valid = [
        encode(&language("zh-Hant", "zh_TW", "Asia/Taipei")).unwrap(),
        encode(&HostMsg::Translations {
            languages: vec!["de".into(), "ja".into()],
        })
        .unwrap(),
    ];
    let mut rng = Rng(0x0062_0062);
    for i in 0..20_000 {
        let mut b = valid[i % 2].clone();
        for _ in 0..(1 + rng.next() % 4) {
            let at = (rng.next() % b.len() as u64) as usize;
            b[at] ^= rng.next() as u8;
        }
        let mut d = Decoder::<HostMsg>::new();
        d.push(&b);
        if let Ok(Some(m)) = d.next_msg() {
            assert!(m.validate().is_ok());
        }
    }
}

/// The memory that a Space reports is within limits, and the name of a closed program is plain.
#[test]
fn a_spaces_word_on_its_memory_is_bounded() {
    use sealedoff_protocol::{encode, GuestMsg, MAX_MEMORY_MB};
    let memory = |total_mb, available_mb| {
        encode(&GuestMsg::Memory {
            total_mb,
            available_mb,
        })
        .is_ok()
    };
    assert!(memory(4096, 0) && memory(4096, 4096));
    assert!(!memory(4096, 4097));
    assert!(!memory(MAX_MEMORY_MB + 1, 0));
    let closed = |n: &str| encode(&GuestMsg::MemoryClosed { name: n.into() }).is_ok();
    assert!(closed("") && closed("rustc") && closed("Web Content"));
    assert!(!closed("<b>") && !closed("a\nb") && !closed(&"a".repeat(33)));
}

/// The lists of a Space's firewalls fit a frame when they are as large as they may be, and are
/// refused beyond that. A line that says something else than a rule can is not read at all.
#[test]
fn a_space_s_firewalls_hold_their_limits_and_fit_a_frame() {
    use sealedoff_firewall::{Action, Line, List};
    let list = |n: usize, to: &str| List {
        lines: vec![
            Line {
                action: Action::Block,
                to: to.parse().unwrap(),
                ports: "443".parse().unwrap(),
            };
            n
        ],
        start: Action::Allow,
    };
    let send = |lists: Vec<List>| HostMsg::ApplianceFirewalls { lists };
    let full = send(vec![list(MAX_FIREWALL_LINES / 8, "tracker.example.net"); 8]);
    assert_eq!(full.validate(), Ok(()));
    let bytes = encode(&full).unwrap();
    let mut d = Decoder::<HostMsg>::new();
    d.push(&bytes);
    assert_eq!(d.next_msg().unwrap(), Some(full));
    assert!(send(vec![list(1, "a.example"); 9]).validate().is_err());
    assert!(send(vec![list(MAX_FIREWALL_LINES + 1, "a.example")])
        .validate()
        .is_err());
    let long = format!("{}.example", vec!["a".repeat(60); 4].join("."));
    assert!(
        send(vec![list(400, &long)]).validate().is_err(),
        "too much text"
    );
    // The same bytes with a space in the name.
    let at = bytes.windows(7).position(|w| w == b"tracker").unwrap();
    let mut bad = bytes;
    bad[at + 2] = b' ';
    let mut d = Decoder::<HostMsg>::new();
    d.push(&bad);
    assert!(d.next_msg().is_err());
}
