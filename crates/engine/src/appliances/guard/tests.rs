// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests the guard against scripted agents.
//!
//! The fake gateways and the fake Space answer as the real ones do, or misbehave in one chosen way
//! ([`Faults`]). No VM is involved: the control connections and the network links are socket pairs.
//!
//! Where it fits:
//! - The guard is in `guard.rs`, and the checks it runs are in `guard/checks.rs`.

use super::*;
use crate::{net, now};
use sealedoff_protocol::{encode, Decoder};
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::sync::atomic::AtomicU64;

/// The ways in which the fake appliances and the fake Space can misbehave.
#[derive(Default, Clone, Copy)]
struct Faults {
    /// The check service says that the exit is not Tor's.
    not_tor: bool,
    /// The gateway answers a name with a real address, not a made-up one.
    real_address: bool,
    /// Something answers what the Space sends around the gateway.
    leak_answered: bool,
    /// The engine's filter does not see what the leak probe sent.
    leak_not_seen: bool,
    /// A website answers although the appliance is held still.
    reaches_when_held: bool,
    /// The website answers, but the gateway did not carry it.
    bypasses_gateway: bool,
    /// The website does not answer.
    no_answer: bool,
    /// The gateway hangs up at once, so the chain is never connected.
    hangs_up: bool,
    /// The gateway answers for names that are not on the Space's list of allowed sites.
    ignores_list: bool,
    /// A VPN chain: the website answers without the tunnel carrying it.
    bypasses_tunnel: bool,
    /// A VPN chain: bytes still reach the VPN's server with the tunnel down.
    sends_when_down: bool,
    /// A Pi-hole chain: a name on its list answers.
    lets_ads_through: bool,
    /// A Pi-hole chain: the name does not exist, but Pi-hole never saw the question.
    ads_go_elsewhere: bool,
    /// A VPN chain: the check service does not answer through it.
    no_check_service: bool,
    /// A firewall answers for a name that it should refuse.
    firewall_lets_all: bool,
    /// A firewall does not take the lists it is given.
    firewall_keeps_lists: bool,
}

/// The one firewall of the user's in these tests.
fn the_user_s() -> sealedoff_firewall::List {
    let mut f = sealedoff_firewall::Firewall::new("x", sealedoff_firewall::Action::Block);
    f.set_site(
        "bank.example".parse().unwrap(),
        Some(sealedoff_firewall::Action::Allow),
    );
    f.list()
}

/// What the fake appliances and the fake Space share: their faults, and counts of what they did.
struct World {
    f: Faults,
    /// Whether the chain has a VPN.
    vpn: bool,
    /// Whether the chain has a Pi-hole.
    pihole: bool,
    /// How many names the fake Pi-hole has stopped.
    stopped: AtomicU64,
    /// How often the Space was asked for the website's name: once each time the checks run.
    runs: AtomicU64,
    /// The Space's list of allowed sites, if it has one.
    list: Option<Vec<String>>,
    /// Whether the appliances are held still, and so not ready.
    held: AtomicBool,
    /// The gateways hang up whenever they are asked something, as if their agents had died.
    gone: AtomicBool,
    /// How many names the gateway has answered, and how many a firewall refused.
    lookups: AtomicU64,
    refused: AtomicU64,
    /// The lists that a firewall was given, one after the other.
    lists: Mutex<Vec<Vec<sealedoff_firewall::List>>>,
    /// How many connections the gateway has carried.
    carried: AtomicU64,
    space_net: NetHandle,
    /// What the Mac's broker counts for the last appliance.
    last: Arc<Counters>,
}

impl World {
    /// Returns whether the firewall refuses to look `name` up, by the lists it has now.
    fn refuses(&self, name: &str) -> bool {
        let all = self.lists.lock().unwrap();
        let now = all.last().map(Vec::as_slice).unwrap_or_default();
        !now.iter().all(|l| l.may_look_up(name))
    }
}

/// Plays an agent on socket `s`: that of a gateway of `kind`, or the Space's own for `None`.
fn agent(mut s: UnixStream, w: Arc<World>, kind: Option<ApplianceKind>) {
    let gateway = kind.is_some();
    let send = |s: &mut UnixStream, m: &GuestMsg| s.write_all(&encode(m).unwrap()).is_ok();
    if !send(
        &mut s,
        &GuestMsg::Hello {
            agent: "fake".into(),
        },
    ) {
        return;
    }
    let mut d = Decoder::<HostMsg>::new();
    let mut buf = [0u8; 4096];
    let state = |w: &World| {
        GuestMsg::ApplianceState(ApplianceState {
            ready: !w.held.load(Ordering::SeqCst),
            progress: 100,
            time: now(),
            lookups: w.lookups.load(Ordering::SeqCst),
            carried: w.carried.load(Ordering::SeqCst),
            refused: w.refused.load(Ordering::SeqCst),
            detail: match w.lists.lock().unwrap().last() {
                Some(l) if kind == Some(ApplianceKind::Firewall) => sealedoff_firewall::print(l),
                _ => String::new(),
            },
        })
    };
    loop {
        let n = match s.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        if gateway && w.gone.load(Ordering::SeqCst) {
            return;
        }
        d.push(&buf[..n]);
        while let Ok(Some(m)) = d.next_msg() {
            // Answer each question as the real agent would, unless a fault says otherwise.
            let reply = match m {
                HostMsg::HelloAck { .. } | HostMsg::ApplianceRules { .. } => None,
                HostMsg::Shutdown => return,
                HostMsg::ApplianceStart { .. } | HostMsg::ApplianceStatus if gateway => {
                    Some(state(&w))
                }
                HostMsg::Hold { hold } if gateway => {
                    w.held.store(hold, Ordering::SeqCst);
                    Some(state(&w))
                }
                HostMsg::ApplianceFirewalls { lists } => {
                    let mut all = w.lists.lock().unwrap();
                    if !(w.f.firewall_keeps_lists && !all.is_empty()) {
                        all.push(lists);
                    }
                    None
                }
                HostMsg::ExitCheck if gateway => Some(GuestMsg::ExitChecked {
                    is_tor: !w.f.not_tor && kind == Some(ApplianceKind::Tor),
                    detail: if w.f.no_check_service {
                        "curl: (28) Operation timed out"
                    } else if w.vpn {
                        "203.0.113.50"
                    } else {
                        "198.51.100.1"
                    }
                    .into(),
                }),
                HostMsg::ApplianceStopped if gateway => Some(GuestMsg::ApplianceStopped {
                    count: w.stopped.load(Ordering::SeqCst),
                    recent: vec![],
                    paused_secs: 0,
                }),
                HostMsg::NetProbe { probe } => Some(match probe {
                    Probe::Resolve { name }
                        if w.pihole && name == STOPPED_HOST && !w.f.lets_ads_through =>
                    {
                        if !w.f.ads_go_elsewhere {
                            w.stopped.fetch_add(1, Ordering::SeqCst);
                        }
                        GuestMsg::Probed {
                            ok: false,
                            detail: "no address for that name".into(),
                        }
                    }
                    Probe::Resolve { name } | Probe::Http { name, .. }
                        if !w.f.ignores_list
                            && w.list.as_ref().is_some_and(|l| !l.contains(&name)) =>
                    {
                        GuestMsg::Probed {
                            ok: false,
                            detail: "no address for that name".into(),
                        }
                    }
                    // The firewall looks up only what a list of its own could allow.
                    Probe::Resolve { name } if !w.f.firewall_lets_all && w.refuses(&name) => {
                        w.refused.fetch_add(1, Ordering::SeqCst);
                        GuestMsg::Probed {
                            ok: false,
                            detail: "no address for that name".into(),
                        }
                    }
                    Probe::Resolve { name } => {
                        if name != STOPPED_HOST {
                            w.runs.fetch_add(1, Ordering::SeqCst);
                        }

                        w.lookups.fetch_add(1, Ordering::SeqCst);
                        GuestMsg::Probed {
                            ok: true,
                            detail: if w.f.real_address {
                                "192.0.2.14"
                            } else {
                                "10.192.0.1"
                            }
                            .into(),
                        }
                    }
                    Probe::Http { .. } => {
                        let held = w.held.load(Ordering::SeqCst);
                        if held && w.f.sends_when_down {
                            w.last.up.fetch_add(80, Ordering::SeqCst);
                        }
                        if w.f.no_answer || held && !w.f.reaches_when_held {
                            GuestMsg::Probed {
                                ok: false,
                                detail: "no answer".into(),
                            }
                        } else {
                            if !w.f.bypasses_gateway {
                                w.carried.fetch_add(1, Ordering::SeqCst);
                            }
                            if w.vpn && !w.f.bypasses_tunnel {
                                w.last.up.fetch_add(120, Ordering::SeqCst);
                            }
                            if held {
                                w.last.opened.fetch_add(1, Ordering::SeqCst);
                            }
                            GuestMsg::Probed {
                                ok: true,
                                detail: "HTTP/1.1 301".into(),
                            }
                        }
                    }
                    Probe::Leaks { .. } => {
                        if !w.f.leak_not_seen {
                            w.space_net.dropped.udp.fetch_add(3, Ordering::SeqCst);
                        }
                        GuestMsg::Probed {
                            ok: !w.f.leak_answered,
                            detail: format!("sent 3 answered {}", w.f.leak_answered as u8),
                        }
                    }
                }),
                _ => None,
            };
            if let Some(r) = reply {
                if !send(&mut s, &r) {
                    return;
                }
            }
        }
    }
}

/// A fake VM. A connection to its control port is answered by [`agent`].
struct Fake {
    w: Arc<World>,
    /// The appliance it plays, or `None` for the Space.
    kind: Option<ApplianceKind>,
    /// The appliance's ends of the connections for network frames, kept open as a real one does.
    frames: Mutex<Vec<UnixStream>>,
}

impl VsockConnect for Fake {
    fn connect_fd(&self, port: u32) -> Result<OwnedFd, sealedoff_hypervisor::PlatformError> {
        let (a, b) = UnixStream::pair().unwrap();
        if port == APPLIANCE_PORT {
            self.frames.lock().unwrap().push(b);
        } else {
            let (w, kind) = (self.w.clone(), self.kind);
            if kind.is_some() && w.f.hangs_up {
                return Ok(OwnedFd::from(a));
            }
            std::thread::spawn(move || agent(b, w, kind));
        }
        Ok(OwnedFd::from(a))
    }
}

impl Fake {
    /// Breaks the connection that brings this appliance its network frames.
    fn hang_up_frames(&self) {
        self.frames.lock().unwrap().clear();
    }
}

/// A running guard with the fake appliances and links around it.
struct Rig {
    chain: Chain,
    w: Arc<World>,
    /// The fake appliances, nearest the Space first.
    gateways: Vec<Arc<Fake>>,
    status: Arc<Mutex<NetStatus>>,
    space_net: NetHandle,
    /// The VMs' ends of the links, held so that the links stay open.
    _vms: Vec<std::os::unix::net::UnixDatagram>,
}

impl Rig {
    /// Starts a guard for a chain of `kinds`, with the faults `f` and, if given, the Space's list
    /// of allowed sites.
    fn start(f: Faults, list: Option<Vec<String>>, kinds: &[ApplianceKind]) -> Rig {
        let mut vms = Vec::new();
        let mut link = |name: &str, gate| {
            let (vm, engine) = std::os::unix::net::UnixDatagram::pair().unwrap();
            vms.push(vm);
            net::start(name, engine, net::Upstream::Nothing, gate).unwrap()
        };
        // The Space's link and what the fakes share.
        let space_net = link("space", Gate::Probes);
        let last = Arc::new(Counters::default());
        let w = Arc::new(World {
            f,
            vpn: kinds.contains(&ApplianceKind::Vpn),
            pihole: kinds.contains(&ApplianceKind::PiHole),
            stopped: AtomicU64::new(0),
            runs: AtomicU64::new(0),
            list: list.clone(),
            held: AtomicBool::new(false),
            gone: AtomicBool::new(false),
            lookups: AtomicU64::new(0),
            refused: AtomicU64::new(0),
            lists: Mutex::new(Vec::new()),
            carried: AtomicU64::new(0),
            space_net: space_net.clone(),
            last: last.clone(),
        });
        let fake = |kind| {
            Arc::new(Fake {
                w: w.clone(),
                kind,
                frames: Mutex::new(Vec::new()),
            })
        };
        // A fake VM with a link of its own for each appliance.
        let gateways: Vec<Arc<Fake>> = kinds.iter().map(|k| fake(Some(*k))).collect();
        let mut appliances = Vec::new();
        for (kind, gateway) in kinds.iter().zip(&gateways) {
            let agent: Arc<dyn VsockConnect> = gateway.clone();
            appliances.push((*kind, agent, link(kind.key(), Gate::Open)));
        }
        let status = NetStatus::fresh(NetState::Checking, kinds, Vec::new());
        let status = Arc::new(Mutex::new(status));
        // What the guard is given for a real chain, with the fakes in it.
        let wiring = Wiring {
            space_name: "Personal".into(),
            space: Some(fake(None)),
            space_net: space_net.clone(),
            appliances,
            last_counters: last,
            vpn: None,
            blocked: Vec::new(),
            allowed: Vec::new(),
            firewalls: vec![the_user_s()],
            rules: match &list {
                Some(l) => NetRules::Allowlist(l.clone()),
                None => NetRules::Direct,
            },
            keeps: true,
        };
        let chain = guard(wiring, &mut Vec::new(), kinds.to_vec(), status.clone()).unwrap();
        Rig {
            chain,
            w,
            gateways,
            status,
            space_net,
            _vms: vms,
        }
    }

    /// Returns the state that the status shows now.
    fn state(&self) -> NetState {
        self.status.lock().unwrap().state
    }

    /// Returns whether the status becomes `want` within 20 seconds, with the gate open if that is
    /// `On` and not open otherwise.
    fn comes_to(&self, want: NetState) -> bool {
        let there = (0..1000).any(|_| {
            std::thread::sleep(Duration::from_millis(20));
            self.state() == want
        });
        there && (self.space_net.gate() == Gate::Open) == (want == NetState::On)
    }
}

/// Runs a Tor chain's guard with the faults `f`. Returns its final status and the gate.
fn run(f: Faults) -> (NetStatus, Gate) {
    run_with(f, None)
}

/// Runs the guard as [`run`] does, with the Space's list of allowed sites if one is given.
fn run_with(f: Faults, list: Option<Vec<String>>) -> (NetStatus, Gate) {
    run_chain(f, list, ApplianceKind::Tor)
}

/// Runs the guard as [`run_with`] does, for a chain of one appliance of `kind`.
fn run_chain(f: Faults, list: Option<Vec<String>>, kind: ApplianceKind) -> (NetStatus, Gate) {
    run_then(f, list, kind, |_, _| {})
}

/// Runs the guard as [`run_chain`] does, and calls `then` once the checks are over, with the chain
/// and a function that waits for a status.
fn run_then(
    f: Faults,
    list: Option<Vec<String>>,
    kind: ApplianceKind,
    then: impl FnOnce(&Chain, &dyn Fn(NetState) -> bool),
) -> (NetStatus, Gate) {
    let (st, gate, _) = run_counted(f, list, kind, then);
    (st, gate)
}

/// Runs the guard as [`run_then`] does, and also returns how many times the checks ran.
fn run_counted(
    f: Faults,
    list: Option<Vec<String>>,
    kind: ApplianceKind,
    then: impl FnOnce(&Chain, &dyn Fn(NetState) -> bool),
) -> (NetStatus, Gate, u64) {
    let rig = Rig::start(f, list, &[kind]);
    let until = Instant::now() + Duration::from_secs(20);
    while !matches!(rig.state(), NetState::On | NetState::Failed) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    then(&rig.chain, &|want| rig.comes_to(want));
    let st = rig.status.lock().unwrap().clone();
    let gate = rig.space_net.gate();
    rig.chain.stop();
    (st, gate, rig.w.runs.load(Ordering::SeqCst))
}

/// Returns the key of the check that failed, if one did.
fn failed_at(st: &NetStatus) -> Option<&'static str> {
    st.steps
        .iter()
        .find(|s| s.state == CheckState::Failed)
        .map(|s| s.key)
}

/// A leak or a way around the gateway is a final answer: running the checks again could only hide
/// it.
#[test]
fn only_slowness_is_tried_again_never_a_leak() {
    let fault = |set: fn(&mut Faults)| {
        let mut f = Faults::default();
        set(&mut f);
        f
    };
    use ApplianceKind::{PiHole, Tor, Vpn};
    for (kind, f, step, runs) in [
        (Tor, fault(|f| f.no_answer = true), "path", 2),
        (Tor, fault(|f| f.bypasses_gateway = true), "path", 1),
        (Vpn, fault(|f| f.bypasses_tunnel = true), "path", 1),
        (Tor, fault(|f| f.real_address = true), "names", 1),
        (Tor, fault(|f| f.leak_answered = true), "leaks", 1),
        (Tor, fault(|f| f.reaches_when_held = true), "closed", 1),
        (PiHole, fault(|f| f.lets_ads_through = true), "pihole", 1),
        (PiHole, fault(|f| f.ads_go_elsewhere = true), "pihole", 1),
    ] {
        let (st, gate, ran) = run_counted(f, None, kind, |_, _| {});
        assert_eq!(failed_at(&st), Some(step), "{st:#?}");
        assert_eq!(gate, Gate::Closed);
        assert_eq!(ran, runs, "{kind:?}: {step}");
    }
}

#[test]
fn every_check_passes_and_the_gate_opens() {
    let (st, gate) = run(Faults::default());
    assert_eq!(st.state, NetState::On, "{st:#?}");
    assert!(
        st.steps.iter().all(|s| s.state == CheckState::Passed),
        "{st:#?}"
    );
    assert_eq!(gate, Gate::Open);
    assert_eq!(st.exit.as_deref(), Some("198.51.100.1"));
    assert!(st.checked_at.is_some());
}

#[test]
fn each_way_protection_can_break_fails_its_own_check_and_closes_the_gate() {
    let cases: [(Faults, &str); 5] = [
        (
            Faults {
                not_tor: true,
                ..Default::default()
            },
            "exit",
        ),
        (
            Faults {
                real_address: true,
                ..Default::default()
            },
            "names",
        ),
        (
            Faults {
                leak_answered: true,
                ..Default::default()
            },
            "leaks",
        ),
        (
            Faults {
                leak_not_seen: true,
                ..Default::default()
            },
            "leaks",
        ),
        (
            Faults {
                reaches_when_held: true,
                ..Default::default()
            },
            "closed",
        ),
    ];
    for (f, want) in cases {
        let (st, gate) = run(f);
        assert_eq!(st.state, NetState::Failed, "{want}: {st:#?}");
        assert_eq!(failed_at(&st), Some(want), "{st:#?}");
        assert_eq!(
            gate,
            Gate::Closed,
            "{want}: nothing leaves after a failed check"
        );
        // The checks after the failed one must not have run.
        let at = st.steps.iter().position(|s| s.key == want).unwrap();
        assert!(st.steps[at + 1..]
            .iter()
            .all(|s| s.state == CheckState::NotRun));
    }
}

/// A Pi-hole chain opens only after Pi-hole was seen to stop a name on its list.
#[test]
fn a_pihole_is_seen_stopping_a_name_before_the_gate_opens() {
    let run = |f, list| run_chain(f, list, ApplianceKind::PiHole);
    let (st, gate) = run(Faults::default(), None);
    assert_eq!(st.state, NetState::On, "{st:#?}");
    assert_eq!(gate, Gate::Open);
    let keys: Vec<_> = st.steps.iter().map(|s| s.key).collect();
    assert_eq!(
        keys,
        ["start", "pihole", "names", "path", "leaks", "closed"]
    );
    assert!(st.steps.iter().all(|s| s.state == CheckState::Passed));
    assert_eq!(st.stopped.map(|s| s.count), Some(1));
    for f in [
        Faults {
            lets_ads_through: true,
            ..Default::default()
        },
        Faults {
            ads_go_elsewhere: true,
            ..Default::default()
        },
    ] {
        let (st, gate) = run(f, None);
        assert_eq!(failed_at(&st), Some("pihole"), "{st:#?}");
        assert_eq!(gate, Gate::Closed);
    }
    let (st, gate) = run(
        Faults {
            reaches_when_held: true,
            ..Default::default()
        },
        None,
    );
    assert_eq!(failed_at(&st), Some("closed"), "{st:#?}");
    assert_eq!(gate, Gate::Closed);
    // A Space with a list of allowed sites never reaches the ad's name anyway, so the check shows
    // nothing and must not count as passed.
    let (st, _) = run(Faults::default(), Some(vec!["bank.example".into()]));
    assert_eq!(st.state, NetState::On, "{st:#?}");
    assert_eq!(st.steps[1].state, CheckState::NotRun);
}

#[test]
fn a_space_with_a_list_is_checked_against_its_own_sites() {
    let (st, gate) = run_with(Faults::default(), Some(vec!["bank.example".into()]));
    assert_eq!(st.state, NetState::On, "{st:#?}");
    assert_eq!(gate, Gate::Open);
    let names = &st.steps.iter().find(|s| s.key == "names").unwrap().detail;
    assert!(
        names.contains("check.torproject.org: not on its list"),
        "{names}"
    );
    assert!(names.contains("bank.example → 10.192.0.1"), "{names}");

    // With an empty list no site may answer, and that passes.
    let (st, _) = run_with(Faults::default(), Some(vec![]));
    assert_eq!(st.state, NetState::On, "{st:#?}");

    // A gateway that answers names off the list fails it.
    let (st, gate) = run_with(
        Faults {
            ignores_list: true,
            ..Default::default()
        },
        Some(vec!["bank.example".into()]),
    );
    assert_eq!(failed_at(&st), Some("names"), "{st:#?}");
    assert_eq!(gate, Gate::Closed);
}

/// If the gateway cannot be given new rules, the Space goes offline instead of keeping the older
/// ones. *Test again* then starts it with the new rules.
#[test]
fn rules_that_do_not_arrive_close_the_gate() {
    let bad = || NetRules::Allowlist(vec![".example.com".into()]);
    let (st, gate) = run_then(Faults::default(), None, ApplianceKind::Tor, |c, is| {
        c.rules(bad());
        assert!(is(NetState::Failed));
    });
    assert_eq!(failed_at(&st), Some("start"), "{st:#?}");
    assert_eq!(gate, Gate::Closed);

    let (_, gate) = run_then(Faults::default(), None, ApplianceKind::Tor, |c, is| {
        c.rules(NetRules::Direct);
        c.rules(bad());
        assert!(is(NetState::Failed));
        c.rules(NetRules::Direct);
        c.recheck();
        assert!(is(NetState::On), "wired again with rules it takes");
    });
    assert_eq!(gate, Gate::Open);
}

/// A Space that forgets is paused by a lock and goes on at the unlock. If its gateway never
/// answered, there is no session to ask at the unlock, and the guard must start the chain again
/// instead of ending with a panic.
#[test]
fn going_on_after_a_lock_without_a_gateway_starts_it_again() {
    for kind in [
        ApplianceKind::Tor,
        ApplianceKind::Vpn,
        ApplianceKind::PiHole,
    ] {
        let f = Faults {
            hangs_up: true,
            ..Default::default()
        };
        let (st, gate) = run_then(f, None, kind, |c, is| {
            let _ = c.guard.send(GuardCmd::Pause);
            let _ = c.guard.send(GuardCmd::Resume);
            std::thread::sleep(Duration::from_millis(500));
            assert!(is(NetState::Failed), "{kind:?}");
            let there = c.guard.send(GuardCmd::Pause).is_ok();
            assert!(there, "{kind:?}: its guard is gone");
        });
        assert_eq!(failed_at(&st), Some("start"), "{st:#?}");
        assert_eq!(gate, Gate::Closed);
    }

    // The chain lost its connection when it was given rules it could not take. Going on after a
    // pause must connect it again.
    let bad = NetRules::Allowlist(vec![".example.com".into()]);
    let (_, gate) = run_then(Faults::default(), None, ApplianceKind::Tor, |c, is| {
        c.rules(bad);
        assert!(is(NetState::Failed));
        c.rules(NetRules::Direct);
        let _ = c.guard.send(GuardCmd::Pause);
        let _ = c.guard.send(GuardCmd::Resume);
        assert!(is(NetState::On));
    });
    assert_eq!(gate, Gate::Open);
}

#[test]
fn a_vpn_chain_is_checked_through_its_tunnel_and_offline_when_it_is_down() {
    let (st, gate) = run_chain(Faults::default(), None, ApplianceKind::Vpn);
    assert_eq!(st.state, NetState::On, "{st:#?}");
    assert_eq!(
        st.steps.iter().map(|s| s.key).collect::<Vec<_>>(),
        ["start", "vpn", "names", "path", "exit", "leaks", "closed"]
    );
    assert_eq!(gate, Gate::Open);
    assert_eq!(
        st.exit.as_deref(),
        Some("203.0.113.50"),
        "the VPN's address"
    );
    let exit = |st: &NetStatus| st.steps.iter().find(|s| s.key == "exit").unwrap().state;
    assert_eq!(exit(&st), CheckState::Passed);
    // If the check service does not answer, the Space still goes online because the path is proven,
    // but the exit is not shown as checked.
    let silent = Faults {
        no_check_service: true,
        ..Default::default()
    };
    let (st, gate) = run_chain(silent, None, ApplianceKind::Vpn);
    assert_eq!((st.state, gate), (NetState::On, Gate::Open), "{st:#?}");
    assert_eq!((exit(&st), st.exit), (CheckState::NotRun, None));
    for (f, want) in [
        (
            Faults {
                bypasses_tunnel: true,
                ..Default::default()
            },
            "path",
        ),
        (
            Faults {
                sends_when_down: true,
                ..Default::default()
            },
            "closed",
        ),
        (
            Faults {
                reaches_when_held: true,
                ..Default::default()
            },
            "closed",
        ),
        (
            Faults {
                leak_not_seen: true,
                ..Default::default()
            },
            "leaks",
        ),
    ] {
        let (st, gate) = run_chain(f, None, ApplianceKind::Vpn);
        assert_eq!(failed_at(&st), Some(want), "{st:#?}");
        assert_eq!(gate, Gate::Closed);
    }
}

/// A gate that opened must close again whatever stops working, and open only after the checks have
/// run again. The whole protection of a chain rests on this.
#[test]
fn an_open_gate_closes_when_an_appliance_or_a_link_fails() {
    use ApplianceKind::{PiHole, Tor, Vpn};
    for kinds in [&[Tor][..], &[Tor, Vpn], &[PiHole, Tor]] {
        let rig = Rig::start(Faults::default(), None, kinds);
        assert!(rig.comes_to(NetState::On), "{kinds:?}: {:#?}", rig.status);
        let runs = || rig.w.runs.load(Ordering::SeqCst);

        // An appliance that is not ready: the gate stays closed until it is ready and the checks
        // have run.
        let before = runs();
        rig.w.held.store(true, Ordering::SeqCst);
        assert!(rig.comes_to(NetState::Waiting), "{kinds:?}: not ready");
        rig.w.held.store(false, Ordering::SeqCst);
        assert!(rig.comes_to(NetState::On), "{kinds:?}: ready again");
        assert!(runs() > before, "{kinds:?}: checked again");

        // The agents are gone. *Test again* fails while nobody answers, and connects the chain once
        // agents answer again.
        rig.w.gone.store(true, Ordering::SeqCst);
        assert!(rig.comes_to(NetState::Failed), "{kinds:?}: silent");
        rig.w.gone.store(false, Ordering::SeqCst);
        rig.chain.recheck();
        assert!(rig.comes_to(NetState::On), "{kinds:?}: tested again");

        // Break each link of the chain in turn: the Space's own, and those between two appliances.
        for (i, gateway) in rig.gateways.iter().enumerate() {
            gateway.hang_up_frames();
            assert!(rig.comes_to(NetState::Failed), "{kinds:?}: link {i}");
            let before = runs();
            rig.chain.recheck();
            assert!(rig.comes_to(NetState::On), "{kinds:?}: link {i} again");
            assert!(runs() > before);
        }
        rig.chain.stop();
    }
}

/// The gateway must take the names the Space blocks, or nothing goes out.
#[test]
fn a_block_that_does_not_arrive_closes_the_gate() {
    let rig = Rig::start(Faults::default(), None, &[ApplianceKind::Tor]);
    assert!(rig.comes_to(NetState::On));
    // The protocol refuses to carry this name, so it cannot be sent.
    rig.chain.block(vec!["not a name".into()]);
    assert!(rig.comes_to(NetState::Failed));
    rig.chain.block(vec!["ads.example".into()]);
    rig.chain.recheck();
    assert!(rig.comes_to(NetState::On));
    rig.chain.stop();
}

/// A guard that is still busy when its chain is stopped must no longer change the Space's link,
/// which belongs to the next chain by then.
#[test]
fn a_guard_that_outlives_its_chain_leaves_the_link_alone() {
    let rig = Rig::start(Faults::default(), None, &[ApplianceKind::Tor]);
    assert!(rig.comes_to(NetState::On));
    let g = Guard {
        w: Wiring {
            space_name: "Personal".into(),
            space: None,
            space_net: rig.space_net.clone(),
            appliances: Vec::new(),
            last_counters: Arc::default(),
            rules: NetRules::Direct,
            keeps: true,
            vpn: None,
            blocked: Vec::new(),
            allowed: Vec::new(),
            firewalls: vec![the_user_s()],
        },
        kinds: vec![ApplianceKind::Tor],
        status: rig.status.clone(),
        stop: rig.chain.stop.clone(),
        sessions: Vec::new(),
        wired: false,
        space: None,
        view: Arc::default(),
        checking: std::cell::Cell::new(Instant::now()),
    };
    rig.chain.stop();
    // As the next chain would do, open the gate.
    rig.space_net.set_gate(Gate::Open);
    g.fail(Fail::slow("path", "no answer"));
    assert_eq!(rig.space_net.gate(), Gate::Open);
    assert_eq!(rig.status.lock().unwrap().state, NetState::On);
}

/// Returns a rig whose checks are over.
fn checked(f: Faults, kinds: &[ApplianceKind]) -> Rig {
    let rig = Rig::start(f, None, kinds);
    let until = Instant::now() + Duration::from_secs(20);
    while !matches!(rig.state(), NetState::On | NetState::Failed) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    rig
}

/// The user's firewall allows only their bank. The checks still pass, no website is asked, and the
/// user's lists are in force before the gate opens.
#[test]
fn a_firewall_alone_is_checked_without_asking_a_website() {
    let rig = checked(Faults::default(), &[ApplianceKind::Firewall]);
    let st = rig.status.lock().unwrap().clone();
    assert_eq!(st.state, NetState::On, "{st:#?}");
    assert!(st.steps.iter().all(|s| s.state == CheckState::Passed));
    let keys: Vec<_> = st.steps.iter().map(|s| s.key).collect();
    assert_eq!(keys, ["start", "firewall", "leaks", "closed"]);
    assert_eq!(
        rig.w.runs.load(Ordering::SeqCst),
        0,
        "no name was looked up"
    );
    let given = rig.w.lists.lock().unwrap().clone();
    assert_eq!(given.last(), Some(&vec![the_user_s()]));
    assert!(
        !given[0].iter().all(|l| l.may_look_up("bank.example")),
        "during the checks the Space's apps reach nothing of the user's"
    );
    rig.chain.stop();
}

#[test]
fn a_firewall_in_front_of_tor_lets_the_checks_through_and_then_only_the_user_s() {
    let rig = checked(
        Faults::default(),
        &[ApplianceKind::Firewall, ApplianceKind::Tor],
    );
    let st = rig.status.lock().unwrap().clone();
    assert_eq!(st.state, NetState::On, "{st:#?}");
    assert_eq!(rig.space_net.gate(), Gate::Open);
    let last = rig.w.lists.lock().unwrap().last().cloned();
    assert_eq!(last, Some(vec![the_user_s()]));
    rig.chain.stop();
}

#[test]
fn a_firewall_that_does_not_decide_keeps_the_space_offline() {
    for set in [
        (|f: &mut Faults| f.firewall_lets_all = true) as fn(&mut Faults),
        |f| f.firewall_keeps_lists = true,
    ] {
        let mut f = Faults::default();
        set(&mut f);
        let rig = checked(f, &[ApplianceKind::Firewall]);
        let st = rig.status.lock().unwrap().clone();
        assert_eq!(failed_at(&st), Some("firewall"), "{st:#?}");
        assert_eq!(rig.space_net.gate(), Gate::Closed);
        rig.chain.stop();
    }
    let f = Faults {
        reaches_when_held: true,
        ..Faults::default()
    };
    let rig = checked(f, &[ApplianceKind::Firewall]);
    assert_eq!(failed_at(&rig.status.lock().unwrap()), Some("closed"));
    rig.chain.stop();
}

/// A change reaches a running firewall at once, and *Test again* ends with the lists as they are
/// then.
#[test]
fn a_changed_firewall_is_given_to_the_running_one() {
    let rig = checked(Faults::default(), &[ApplianceKind::Firewall]);
    let new = vec![sealedoff_firewall::List::nothing()];
    rig.chain.firewalls(new.clone());
    let has = |want: &Vec<sealedoff_firewall::List>| {
        let until = Instant::now() + Duration::from_secs(10);
        while Instant::now() < until {
            if rig.w.lists.lock().unwrap().last() == Some(want) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    };
    assert!(has(&new));
    let before = rig.w.lists.lock().unwrap().len();
    rig.chain.recheck();
    let until = Instant::now() + Duration::from_secs(10);
    while rig.w.lists.lock().unwrap().len() < before + 2 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(has(&new) && rig.comes_to(NetState::On));
    rig.chain.stop();
}
