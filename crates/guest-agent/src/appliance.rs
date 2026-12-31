// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs an appliance: a small VM with no windows that stands between a Space and the internet, as
//! a firewall, Pi-hole, Tor or a VPN.
//!
//! The engine says which one this VM is with `ApplianceStart`. From then on the network frames of
//! the Space, or of the appliance before this one, arrive on the vsock port `APPLIANCE_PORT`.
//! SealedOff's network broker runs here on those frames: it ends the Space's connections and makes
//! them again. How it makes them depends on the role:
//!
//! - **Tor**: every connection goes to Tor's SOCKS port. The broker's DNS answers each name with a
//!   made-up address, and a connection to that address is passed to Tor by the name, so the Tor
//!   exit resolves it and nothing here or on the Mac looks it up. There is no other connector: if
//!   Tor stops, nothing leaves.
//! - **Pi-hole**: connections are made directly from this VM. Names are answered by Pi-hole's own
//!   resolver, which says that the name of an ad or a tracker does not exist.
//! - **VPN**: connections are made directly from this VM, whose only way out is the VPN's tunnel.
//! - **Firewall**: connections are made directly from this VM, but only those that every firewall of
//!   the Space allows. Until the engine has sent their lists, nothing is let out.
//! - **Relay**: connections are made directly from this VM. It is used to test chains of
//!   appliances.
//! - **TestVpnServer**: the VPN server that the self-tests connect to, only in an image with the
//!   feature `checks`.
//!
//! Tor's data lives on the root disk, which is thrown away at every start. Only its `state` file,
//! which holds the entry guards, is kept on the appliance's own disk, and only when the engine asks
//! for it with `keeps`.
//!
//! How it works:
//! 1. [`start`] starts the role's service and the thread that accepts the frames
//!    ([`serve_frames`]).
//! 2. [`state`] tells the engine whether the service is ready; [`exit_check`] and [`hold`] let it
//!    test that traffic leaves through the service and no other way.
//! 3. [`set_rules`], [`firewalls`], [`block`], [`allow`], [`pause`], [`close`] and [`new_path`] change what a
//!    running appliance does.
//! 4. [`stop`] ends the service before the VM powers off, and keeps Tor's entry guards.
//!
//! Where it fits:
//! - Called by `agent.rs` for the `Appliance…`, `Hold` and `ExitCheck` messages, which
//!   `crates/engine/src/appliances` sends.
//! - The services are started in `vpn.rs`, `vpn_server.rs` and `pihole.rs`, and Tor here.
//!   `torctl.rs` reads Tor's answers, `exit.rs` asks the check service, and `crates/netbroker` is
//!   the broker.

use crate::children::{Held, Start};
use crate::exit::{self, clean};
use crate::sys::{locked, signal, unix_now, VsockListener};
use sealedoff_firewall::List;
use sealedoff_netbroker::dns::Filter;
use sealedoff_netbroker::names::{SocksConnector, VirtualNames, VirtualResolver};
use sealedoff_netbroker::{Broker, Counters, DirectConnector, Policy, PolicySwitch};
use sealedoff_protocol::{
    ApplianceRole, ApplianceState, NetRules, APPLIANCE_PORT, TOR_NOT_STARTED,
};
use std::fs;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Tor's data folder, on the root disk.
const DATA: &str = "/var/lib/tor";
/// Where Tor's configuration, its log and its control cookie are, in memory.
const RUN: &str = "/run/tor";
/// Where Tor's entry guards are kept between starts, on the appliance's own disk.
const KEPT: &str = "/root/tor";
/// Tor's SOCKS port, which this VM alone can reach.
const SOCKS: &str = "127.0.0.1:9050";
/// Tor's control port, which this VM alone can reach.
const CONTROL: &str = "127.0.0.1:9051";

/// The appliance this VM is: its role, its rules, and the service it runs.
struct Appliance {
    role: ApplianceRole,
    /// Whether Tor's entry guards are kept for the next start.
    keeps: bool,
    /// True when this appliance reaches the internet through another appliance, not through the
    /// Mac.
    behind: bool,
    rules: NetRules,
    /// Tor only: the made-up addresses that were handed out, and the names they stand for.
    names: Arc<VirtualNames>,
    /// Tor only: makes the Space's connections through Tor's SOCKS port.
    socks: Option<Arc<SocksConnector>>,
    /// Tor's process.
    tor: Option<Held>,
    /// Changes the rules of the broker that serves the engine's current connection.
    switch: Option<PolicySwitch>,
    /// What all the brokers together carried, refused and looked up.
    counters: Arc<Counters>,
    /// Whether Tor or the firewall is suspended for a check. The other services note that
    /// themselves.
    held: bool,
    /// Why the service did not start. Empty when it did.
    detail: String,
    /// A VPN appliance's tunnel.
    vpn: Option<crate::vpn::Vpn>,
    /// A Pi-hole's resolver, once its database is ready.
    pihole: Option<crate::pihole::PiHole>,
    /// Pi-hole only: the names the engine told it to allow, a pause, and what was stopped.
    filter: Arc<Filter>,
    /// The addresses of the VPN's own servers, which the Space may never connect to.
    servers: Vec<std::net::Ipv4Addr>,
    /// The names the user blocked for the Space. Every broker this appliance starts is given them.
    blocked: Vec<String>,
    /// Firewall only: the lists of the Space's firewalls. `None` until the engine has sent them.
    firewalls: Option<Vec<List>>,
    /// The processes of the local VPN test server.
    children: Vec<Held>,
}

impl Appliance {
    /// Returns the lists that every connection is judged by now. A firewall that has none yet, or
    /// is held for a check, lets nothing out.
    fn lists(&self) -> Vec<List> {
        match (self.role, &self.firewalls) {
            (ApplianceRole::Firewall, Some(lists)) if !self.held => lists.clone(),
            (ApplianceRole::Firewall, _) => vec![List::nothing()],
            _ => Vec::new(),
        }
    }

    /// Gives the running broker the lists that hold now.
    fn judge_again(&self) {
        if let Some(s) = &self.switch {
            s.firewalls(self.lists());
        }
    }
}

/// This VM's appliance. `None` until [`start`] was called, and always in an ordinary Space.
static APPLIANCE: Mutex<Option<Appliance>> = Mutex::new(None);

/// Returns the broker's policy for the rules the engine sent.
fn policy(rules: &NetRules) -> Policy {
    match rules {
        NetRules::Direct => Policy::Direct,
        NetRules::Allowlist(n) => Policy::Allowlist(n.clone()),
    }
}

/// Turns this VM into an appliance. The first call does so; a later one only changes the rules.
pub fn start(
    role: ApplianceRole,
    rules: NetRules,
    keeps: bool,
    last: bool,
    vpn: Option<sealedoff_protocol::VpnSetup>,
) -> ApplianceState {
    {
        let mut a = locked(&APPLIANCE);
        if let Some(me) = a.as_mut() {
            me.rules = rules.clone();
            if let Some(s) = &me.switch {
                s.set(policy(&rules));
            }
            // `state()` takes the lock itself, so it is released here.
            drop(a);
            return state();
        }
        let names = Arc::new(VirtualNames::new());
        // The first call: note what this appliance is, and start its service.
        let mut me = Appliance {
            role,
            keeps,
            behind: !last,
            rules,
            names: names.clone(),
            socks: None,
            tor: None,
            switch: None,
            counters: Arc::new(Counters::default()),
            held: false,
            detail: String::new(),
            vpn: None,
            pihole: None,
            filter: Arc::new(Filter::default()),
            servers: Vec::new(),
            blocked: Vec::new(),
            firewalls: None,
            children: Vec::new(),
        };
        match (role, &vpn) {
            (ApplianceRole::Vpn, Some(setup)) => {
                let started = crate::vpn::servers(setup).and_then(|s| {
                    me.servers = s;
                    crate::vpn::start(setup)
                });
                match started {
                    Ok(v) => me.vpn = Some(v),
                    Err(e) => me.detail = format!("the VPN did not start: {e}"),
                }
            }
            (ApplianceRole::Vpn, None) => me.detail = "no VPN file".into(),
            (ApplianceRole::TestVpnServer, Some(setup)) => match test_server(&setup.config) {
                Ok(c) => me.children = c,
                Err(e) => me.detail = format!("the test server did not start: {e}"),
            },
            _ => {}
        }
        // Tor's connector is made even if Tor does not start, so that nothing can leave another
        // way.
        if role == ApplianceRole::Tor {
            let proxy: SocketAddr = SOCKS.parse().expect("address");
            me.socks = Some(Arc::new(SocksConnector::new(proxy, names)));
            match start_tor(keeps) {
                Ok(child) => {
                    me.tor = Some(child);
                    std::thread::spawn(watch_streams);
                }
                Err(e) => me.detail = format!("{TOR_NOT_STARTED}: {e}"),
            }
        }
        *a = Some(me);
    }
    std::thread::spawn(serve_frames);
    if role == ApplianceRole::PiHole {
        // Pi-hole's database takes a moment to load. Until it answers, no name is resolved.
        std::thread::spawn(|| {
            let started = crate::pihole::start();
            if let Some(a) = locked(&APPLIANCE).as_mut() {
                match started {
                    Ok(p) => a.pihole = Some(p),
                    Err(e) => a.detail = format!("Pi-hole did not start: {e}"),
                }
            }
        });
    }
    // Keep the entry guards every minute too, in case the VM ends without being asked to.
    if keeps && role == ApplianceRole::Tor {
        std::thread::spawn(|| loop {
            std::thread::sleep(Duration::from_secs(60));
            keep_state();
        });
    }
    state()
}

#[cfg(feature = "checks")]
use crate::vpn_server::start as test_server;
/// Refuses to start the test server, because this image is built without the feature `checks`.
#[cfg(not(feature = "checks"))]
fn test_server(_bundle: &str) -> Result<Vec<Held>, String> {
    Err("this image is built without the checks".into())
}

/// Gives the Space new rules, which hold at once.
pub fn set_rules(rules: NetRules) {
    if let Some(a) = locked(&APPLIANCE).as_mut() {
        a.rules = rules.clone();
        if let Some(s) = &a.switch {
            s.set(policy(&rules));
        }
    }
}

/// Blocks these names for the Space, at once and for every later connection.
pub fn block(names: Vec<String>) {
    if let Some(a) = locked(&APPLIANCE).as_mut() {
        a.blocked = names.clone();
        if let Some(s) = &a.switch {
            s.block(names);
        }
    }
}

/// Gives a firewall the lists of the Space's firewalls. They hold at once, and connections that they
/// no longer allow are reset.
pub fn firewalls(lists: Vec<List>) {
    if let Some(a) = locked(&APPLIANCE).as_mut() {
        a.firewalls = Some(lists);
        a.judge_again();
    }
}

/// Returns the Pi-hole's filter. `None` when this appliance is not a Pi-hole.
fn filter() -> Option<Arc<Filter>> {
    let a = locked(&APPLIANCE);
    a.as_ref()
        .filter(|a| a.role == ApplianceRole::PiHole)
        .map(|a| a.filter.clone())
}

/// Lets these names through a Pi-hole although they are on its list.
pub fn allow(names: Vec<String>) {
    if let Some(f) = filter() {
        f.allow(names);
    }
}

/// Lets every name through a Pi-hole for `secs` seconds. 0 ends the pause.
pub fn pause(secs: u32) {
    if let Some(f) = filter() {
        f.pause(Duration::from_secs(secs.into()));
    }
}

/// Returns what a Pi-hole has stopped since it started. This is kept in memory only.
pub fn stopped() -> sealedoff_protocol::GuestMsg {
    let (count, recent, paused) = filter()
        .map(|f| {
            let (n, r) = f.stopped();
            (n, r, f.paused())
        })
        .unwrap_or_default();
    sealedoff_protocol::GuestMsg::ApplianceStopped {
        count,
        recent: recent
            .into_iter()
            .filter(|n| sealedoff_protocol::host_name_ok(n))
            .collect(),
        // Rounded up, so that 0 means the pause is over.
        paused_secs: paused.as_millis().div_ceil(1000) as u32,
    }
}

/// Resets the connection `id`.
pub fn close(id: u64) {
    if let Some(s) = locked(&APPLIANCE).as_ref().and_then(|a| a.switch.clone()) {
        s.close(id);
    }
}

/// Makes Tor use new circuits for new connections (`NEWNYM`). Open connections keep theirs.
pub fn new_path() {
    let tor = locked(&APPLIANCE)
        .as_ref()
        .is_some_and(|a| a.role == ApplianceRole::Tor && !a.held);
    if tor {
        if let Err(e) = tor_control(&["SIGNAL NEWNYM".to_string()], &[]) {
            eprintln!("sealedoff-agent: new path: {e}");
        }
    }
}

/// A relay's address and country, as a Tor gateway learned them. They are kept so that Tor is asked
/// only once.
type RelayInfo = (Option<std::net::Ipv4Addr>, String);

/// Tor's streams, each found by the local port of its SOCKS connection. Kept up to date from Tor's
/// events.
static STREAMS: Mutex<Option<crate::torctl::Streams>> = Mutex::new(None);

/// What is known of each relay, by its fingerprint. Cleared when it grows past 1,024 relays.
static RELAYS: Mutex<Option<std::collections::HashMap<String, RelayInfo>>> = Mutex::new(None);

/// Returns the connections this appliance carries now, newest last; for a Tor gateway also the
/// circuits that carry them, entry relay first. This is text to display, and the Mac checks it.
pub fn flows() -> (
    Vec<sealedoff_protocol::FlowInfo>,
    Vec<sealedoff_protocol::Circuit>,
) {
    use sealedoff_protocol::{Circuit, FlowInfo, Relay, MAX_FLOWS_REPORTED};
    let Some((counters, tor)) = locked(&APPLIANCE)
        .as_ref()
        .map(|a| (a.counters.clone(), a.role == ApplianceRole::Tor && !a.held))
    else {
        return (Vec::new(), Vec::new());
    };
    let list = locked(&counters.flows).clone();
    let built = if tor {
        tor_control(&[], &["circuit-status"])
            .map(|v| crate::torctl::circuits(&v[0]))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let streams = locked(&STREAMS);
    let t = unix_now();
    let skip = list.len().saturating_sub(MAX_FLOWS_REPORTED);
    let flows: Vec<FlowInfo> = list[skip..]
        .iter()
        .map(|f| {
            let name = f.name.clone().unwrap_or_default();
            // A connection is matched to its circuit by address: the local port of our socket to
            // Tor is the SOCKS client that Tor's stream events name. No name is matched or looked
            // up.
            let (circuit, remote) = f
                .local_port
                .filter(|_| tor)
                .and_then(|p| streams.as_ref().and_then(|s| s.of_port(p)))
                .unwrap_or((None, None));
            let circuit = circuit.filter(|c| built.iter().any(|b| b.id == *c));
            FlowInfo {
                id: f.id,
                name,
                addr: f.dst,
                udp: false,
                up: f.up,
                down: f.down,
                secs: t.saturating_sub(f.opened),
                circuit,
                remote,
                closed: f.closed,
            }
        })
        .collect();
    drop(streams);
    let circuits = built
        .into_iter()
        .map(|b| Circuit {
            id: b.id,
            relays: b
                .path
                .iter()
                .map(|(fp, nick)| {
                    let (ip, cc) = relay_info(fp);
                    Relay {
                        fingerprint: fp.clone(),
                        nickname: nick.clone(),
                        ip,
                        country: cc,
                    }
                })
                .collect(),
        })
        .collect();
    (flows, circuits)
}

/// Follows Tor's stream events for as long as the gateway runs. They say which circuit carries each
/// SOCKS connection, and which address the exit reached. This connects again when the control port
/// goes away, as it does when Tor restarts.
fn watch_streams() {
    loop {
        if let Err(e) = follow_streams() {
            eprintln!("sealedoff-agent: Tor's stream events: {e}");
        }
        if let Some(s) = locked(&STREAMS).as_mut() {
            s.clear();
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// Connects to Tor's control port and authenticates with Tor's cookie. Tor's answer to that is not
/// read here: it is the first line the caller reads.
fn tor_login() -> Result<TcpStream, String> {
    let cookie = fs::read(format!("{RUN}/control.authcookie")).map_err(|e| e.to_string())?;
    let hex: String = cookie.iter().map(|b| format!("{b:02x}")).collect();
    let mut s =
        TcpStream::connect_timeout(&CONTROL.parse().expect("address"), Duration::from_secs(2))
            .map_err(|e| e.to_string())?;
    s.write_all(format!("AUTHENTICATE {hex}\r\n").as_bytes())
        .map_err(|e| e.to_string())?;
    Ok(s)
}

/// Reads Tor's stream events into [`STREAMS`] until the control connection ends. Always returns an
/// error, which says why it ended.
fn follow_streams() -> Result<(), String> {
    let mut s = tor_login()?;
    s.write_all(b"SETEVENTS STREAM\r\n")
        .map_err(|e| e.to_string())?;
    let mut r = std::io::BufReader::new(s);
    let mut line = String::new();
    loop {
        crate::torctl::next_line(&mut r, &mut line)?;
        if line.starts_with('5') {
            return Err(line.trim().chars().take(200).collect());
        }
        if let Some(e) = crate::torctl::stream_event(&line) {
            locked(&STREAMS)
                .get_or_insert_with(Default::default)
                .apply(&e);
        }
    }
}

/// Returns a relay's address and country, from Tor's consensus and GeoIP database. The answer is
/// cached, because relays rarely move.
fn relay_info(fp: &str) -> RelayInfo {
    if let Some(r) = locked(&RELAYS).as_ref().and_then(|m| m.get(fp)) {
        return r.clone();
    }
    let key = format!("ns/id/{fp}");
    let ip = tor_control(&[], &[&key])
        .ok()
        .and_then(|v| crate::torctl::relay_ip(&v[0]));
    let cc = ip
        .and_then(|ip| {
            let k = format!("ip-to-country/{ip}");
            tor_control(&[], &[&k])
                .ok()
                .map(|v| crate::torctl::country(&v[0]))
        })
        .unwrap_or_default();
    let mut m = locked(&RELAYS);
    let m = m.get_or_insert_with(Default::default);
    if m.len() > 1024 {
        m.clear();
    }
    m.insert(fp.to_string(), (ip, cc.clone()));
    (ip, cc)
}

/// Stops the services before the VM powers off. Tor writes its state when it exits on SIGTERM;
/// after that its entry guards are kept, if the engine asked for it.
pub fn stop() {
    if let Some(a) = locked(&APPLIANCE).as_mut() {
        if let Some(v) = a.vpn.as_mut() {
            v.stop();
        }
        if let Some(p) = a.pihole.as_mut() {
            p.stop();
        }
        for c in &mut a.children {
            let _ = c.kill();
        }
        if let Some(t) = a.tor.as_mut() {
            signal(t.id() as i32, libc::SIGCONT);
            signal(t.id() as i32, libc::SIGTERM);
            for _ in 0..30 {
                if t.try_wait().ok().flatten().is_some() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let _ = t.kill();
        }
    }
    keep_state();
}

/// Serves the Space's frames. The engine opens one connection at a time, and a new one replaces the
/// last.
fn serve_frames() {
    let listener = match VsockListener::bind(APPLIANCE_PORT) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("sealedoff-agent: appliance port: {e}");
            return;
        }
    };
    loop {
        let conn = listener.accept();
        let broker = {
            let mut guard = locked(&APPLIANCE);
            let Some(a) = guard.as_mut() else {
                continue;
            };
            // Choose how this role looks names up and makes connections.
            let mut broker = match (&a.socks, a.role) {
                (Some(socks), ApplianceRole::Tor) => Broker::new(
                    policy(&a.rules),
                    Box::new(VirtualResolver(a.names.clone())),
                    socks.clone(),
                ),
                (_, ApplianceRole::PiHole) => Broker::new(
                    policy(&a.rules),
                    Box::new(crate::pihole::resolver(a.filter.clone())),
                    Arc::new(DirectConnector),
                ),
                _ => Broker::new(
                    policy(&a.rules),
                    Box::new(sealedoff_netbroker::ResolvConfResolver::default()),
                    Arc::new(DirectConnector),
                ),
            };
            broker.set_counters(a.counters.clone());
            broker.set_blocked(a.blocked.clone());
            broker.set_firewalls(a.lists());
            broker.close_addresses(a.servers.clone());
            // When another appliance comes after this one, it may be a Tor gateway. Connections to
            // the made-up addresses that gateway handed out are then passed on, because only the
            // gateway knows their names.
            broker.pass_made_up(a.behind);
            a.switch = Some(broker.switch());
            broker
        };
        std::thread::spawn(move || {
            if let Err(e) = broker.run_framed(conn) {
                eprintln!("sealedoff-agent: appliance frames: {e}");
            }
        });
    }
}

/// Returns the user and group id of the `tor` account in this image. `None` when Tor is not
/// installed.
fn tor_ids() -> Option<(u32, u32)> {
    let passwd = fs::read_to_string("/etc/passwd").ok()?;
    passwd.lines().find_map(|l| {
        let f: Vec<&str> = l.split(':').collect();
        (f.first() == Some(&"tor") && f.len() > 3)
            .then(|| Some((f[2].parse().ok()?, f[3].parse().ok()?)))
            .flatten()
    })
}

/// Gives `path` to the account `ids`, with the permissions `mode`.
fn own(path: &str, ids: (u32, u32), mode: u32) -> std::io::Result<()> {
    std::os::unix::fs::chown(path, Some(ids.0), Some(ids.1))?;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

/// Writes Tor's configuration and starts Tor.
///
/// With `keeps`, the entry guards of the last run are put back first. The data folder is made new
/// each time.
fn start_tor(keeps: bool) -> Result<Held, String> {
    let ids = tor_ids().ok_or("this image has no tor user: is Tor installed?")?;
    for d in [DATA, RUN] {
        let _ = fs::remove_dir_all(d);
        fs::create_dir_all(d).map_err(|e| format!("{d}: {e}"))?;
        own(d, ids, 0o700).map_err(|e| format!("{d}: {e}"))?;
    }
    // Only the entry guards are taken from the last run; everything else starts fresh.
    let kept = format!("{KEPT}/state");
    if keeps && fs::metadata(&kept).is_ok() {
        let to = format!("{DATA}/state");
        if fs::copy(&kept, &to).is_ok() {
            // If this fails, Tor cannot read the file. It reports that itself and starts with
            // nothing kept.
            let _ = own(&to, ids, 0o600);
            eprintln!("sealedoff-agent: Tor starts with the entry guards it kept");
        }
    } else {
        eprintln!("sealedoff-agent: Tor starts with nothing kept");
    }
    let torrc = format!(
        "# Written by SealedOff at every start.\n\
         SocksPort {SOCKS}\n\
         ControlPort {CONTROL}\n\
         CookieAuthentication 1\n\
         CookieAuthFile {RUN}/control.authcookie\n\
         DataDirectory {DATA}\n\
         User tor\n\
         ClientOnly 1\n\
         ClientUseIPv6 0\n\
         Log notice file {RUN}/notices.log\n"
    );
    fs::write(format!("{RUN}/torrc"), torrc).map_err(|e| e.to_string())?;
    Command::new("/usr/bin/tor")
        .args(["-f", &format!("{RUN}/torrc")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .start()
        .map_err(|e| format!("tor: {e}"))
}

/// Copies Tor's `state` (its entry guards) to the appliance's own disk.
fn keep_state() {
    let keeps = locked(&APPLIANCE)
        .as_ref()
        .is_some_and(|a| a.keeps && a.role == ApplianceRole::Tor);
    if !keeps {
        return;
    }
    let from = format!("{DATA}/state");
    if fs::metadata(&from).is_err() {
        return;
    }
    let _ = fs::create_dir_all(KEPT);
    let tmp = format!("{KEPT}/state.new");
    if fs::copy(&from, &tmp).is_ok() && fs::rename(&tmp, format!("{KEPT}/state")).is_ok() {
        crate::sys::sync();
        let guards = fs::read_to_string(&from)
            .map(|t| t.lines().filter(|l| l.starts_with("Guard ")).count())
            .unwrap_or(0);
        eprintln!("sealedoff-agent: kept Tor's entry guards ({guards} in its state)");
    }
}

/// Sends `commands` to Tor's control port as they are, then `GETINFO` for each of `keys`. Returns
/// the values of `keys`, including those that Tor sends as data blocks.
fn tor_control(commands: &[String], keys: &[&str]) -> Result<Vec<String>, String> {
    let mut s = tor_login()?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok();
    let mut cmd = String::new();
    for c in commands {
        cmd += c;
        cmd += "\r\n";
    }
    for k in keys {
        cmd += &format!("GETINFO {k}\r\n");
    }
    cmd += "QUIT\r\n";
    s.write_all(cmd.as_bytes()).map_err(|e| e.to_string())?;
    let mut reply = String::new();
    // Read at most 1 MiB. A client's circuit-status is only a few KB.
    std::io::Read::take(s, 1 << 20)
        .read_to_string(&mut reply)
        .map_err(|e| e.to_string())?;
    crate::torctl::values(&reply, keys)
}

/// Returns the appliance's present state: whether it is ready, how far it has started, and what it
/// carried.
pub fn state() -> ApplianceState {
    let mut guard = locked(&APPLIANCE);
    let Some(a) = guard.as_mut() else {
        return ApplianceState {
            ready: false,
            progress: 0,
            time: unix_now(),
            lookups: 0,
            carried: 0,
            refused: 0,
            detail: "not an appliance".into(),
        };
    };
    let lookups = a.counters.names.load(Ordering::Relaxed);
    let (carried, refused) = match &a.socks {
        Some(s) => (
            s.made.load(Ordering::Relaxed),
            s.refused.load(Ordering::Relaxed),
        ),
        None => (
            a.counters.opened.load(Ordering::Relaxed),
            a.counters.refused.load(Ordering::Relaxed),
        ),
    };
    let (ready, progress, detail) = match a.role {
        ApplianceRole::Relay => (true, 100, "relay".to_string()),
        // The detail tells the engine which lists are in force.
        ApplianceRole::Firewall => match &a.firewalls {
            Some(_) if a.held => (false, 100, "held still for a check".into()),
            Some(lists) => (true, 100, sealedoff_firewall::print(lists)),
            None => (false, 0, "no lists yet".into()),
        },
        ApplianceRole::TestVpnServer => (
            a.detail.is_empty(),
            100,
            if a.detail.is_empty() {
                "test server".to_string()
            } else {
                a.detail.clone()
            },
        ),
        ApplianceRole::PiHole => match a.pihole.as_mut() {
            Some(p) => {
                let known = p.known();
                let names = p.names;
                // Pi-hole is tested with a name of its own, which can take seconds. The lock is
                // released first, so that new rules and blocks do not wait for it.
                drop(guard);
                let (up, d) = known.unwrap_or_else(|| crate::pihole::answers(names));
                (up, if up { 100 } else { 0 }, d)
            }
            None => (false, 0, a.detail.clone()),
        },
        ApplianceRole::Vpn => match a.vpn.as_mut() {
            Some(v) => {
                let (up, d) = v.state();
                (up, if up { 100 } else { 0 }, d)
            }
            None => (false, 0, a.detail.clone()),
        },
        ApplianceRole::Tor => {
            let exited = a
                .tor
                .as_mut()
                .map(|t| t.try_wait().ok().flatten().is_some())
                .unwrap_or(true);
            if exited {
                (
                    false,
                    0,
                    if a.detail.is_empty() {
                        "Tor is not running".into()
                    } else {
                        a.detail.clone()
                    },
                )
            } else if a.held {
                (false, 100, "held still for a check".into())
            } else {
                // Tor may take seconds to answer. The lock is released first, so that new rules and
                // blocks do not wait for it.
                drop(guard);
                match tor_control(
                    &[],
                    &["status/bootstrap-phase", "status/circuit-established"],
                ) {
                    Ok(v) => {
                        let progress = v[0]
                            .split_whitespace()
                            .find_map(|w| w.strip_prefix("PROGRESS="))
                            .and_then(|p| p.parse::<u8>().ok())
                            .unwrap_or(0)
                            .min(100);
                        let summary = v[0]
                            .split("SUMMARY=\"")
                            .nth(1)
                            .and_then(|s| s.split('"').next())
                            .unwrap_or("")
                            .to_string();
                        (progress == 100 && v[1] == "1", progress, summary)
                    }
                    Err(e) => (false, 0, format!("starting: {e}")),
                }
            }
        }
    };
    ApplianceState {
        ready,
        progress,
        time: unix_now(),
        lookups,
        carried,
        refused,
        detail: clean(&detail),
    }
}

/// Returns what the check service sees of this gateway's traffic. A Tor gateway asks through Tor. A
/// VPN gateway asks directly, because the VPN's tunnel is this VM's only way out.
pub fn exit_check() -> (bool, String) {
    let vpn = locked(&APPLIANCE)
        .as_ref()
        .is_some_and(|a| a.role == ApplianceRole::Vpn);
    if vpn {
        return exit::check(None, 20);
    }
    exit::check(Some(SOCKS), 45)
}

/// Suspends the service, so that nothing can leave (Tor or Pi-hole is stopped, a VPN's tunnel is
/// taken down, a firewall lets nothing out), or lets it run again. The engine uses this to check that nothing leaves another
/// way.
pub fn hold(hold: bool) -> ApplianceState {
    {
        let mut guard = locked(&APPLIANCE);
        if let Some(a) = guard.as_mut() {
            if let Some(v) = a.vpn.as_mut() {
                v.hold(hold);
            }
            if let Some(p) = a.pihole.as_mut() {
                p.hold(hold);
            }
            if let Some(t) = &a.tor {
                let sig = if hold { libc::SIGSTOP } else { libc::SIGCONT };
                signal(t.id() as i32, sig);
                a.held = hold;
            }
            if a.role == ApplianceRole::Firewall {
                a.held = hold;
                a.judge_again();
            }
        }
    }
    if !hold {
        // Give Tor a moment to notice the time it was stopped for before asking for its state.
        std::thread::sleep(Duration::from_millis(300));
    }
    state()
}
