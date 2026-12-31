// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Guards a running chain of appliances: connects them, checks them, and opens the Space's gate
//! only while everything works.
//!
//! The gate is the switch in a Space's network link that holds its traffic back. An agent inside a
//! VM could lie, so its answers are only claims. Wherever the engine can see the traffic itself, a
//! claim is compared with the engine's own count of what it carried and dropped.
//!
//! How it works:
//! 1. `Chain` is the handle that the rest of the engine keeps. It sends commands to one thread, the
//!    guard.
//! 2. The guard opens a control session to each appliance, tells it its role, and joins the network
//!    links from the internet's end inwards (`wire`).
//! 3. It runs every [check](checks). The gate opens only if none failed.
//! 4. From then on it asks each appliance every [`LOOK_EVERY`] whether it is ready (`watch`). If
//!    one is not ready or does not answer, or if a link broke, the gate closes, and the checks run
//!    again before it opens.
//! 5. When the chain stops, the guard tells each agent to shut down.
//!
//! A failure between two looks leaks nothing: traffic that an appliance does not carry goes
//! nowhere, because the Space has no other way out.
//!
//! Where it fits:
//! - `appliances/chain.rs` boots the VMs and calls [`guard`].
//! - `netview.rs` reads the connections that the first appliance reports.
//! - The gate itself is [`crate::net::Gate`].

mod checks;
#[cfg(test)]
mod tests;

use super::{
    ApplianceKind, CheckState, NetState, NetStatus, Stopped, CHECK_HOST, CONTROL_PORT, STOPPED_HOST,
};
use crate::net::{Gate, NetHandle, Upstream};
use crate::session::Session;
use sealedoff_hypervisor::{Vm, VmState, VsockConnect};
use sealedoff_netbroker::Counters;
use sealedoff_protocol::{
    ApplianceState, GuestMsg, HostMsg, NetRules, Probe, APPLIANCE_PORT, TOR_NOT_STARTED,
};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Makes a time of `n` seconds, for the constants below.
const fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// How long an appliance may take to boot and its agent to answer.
const APPLIANCE_BOOTS: Duration = secs(90);
/// How long the Space's own agent may take to answer. A Space has more to boot than an appliance.
const SPACE_BOOTS: Duration = secs(120);
/// How long to wait for one answer. It is longer than any probe or exit check may take, so silence
/// means a broken agent.
const ANSWER_WAIT: Duration = secs(70);
/// How long an agent may take to accept a message.
const SEND_WAIT: Duration = secs(10);
/// How many messages may come before the answer to a question (heartbeats, notifications).
const MOST_BEFORE_ANSWER: usize = 64;
/// How long an appliance whose agent already answers may take to accept the connection for network
/// frames.
const FRAMES_WAIT: Duration = secs(10);
/// How long an appliance that stopped working may take to be ready again by itself.
const BACK_WAIT: Duration = secs(5 * 60);
/// How often every appliance is asked whether it is ready, while all is well.
#[cfg(not(test))]
const LOOK_EVERY: Duration = secs(10);
/// The same in tests, which must not wait so long.
#[cfg(test)]
const LOOK_EVERY: Duration = Duration::from_millis(200);
/// How often the first appliance is asked for its connections while a screen shows them.
const FLOWS_EVERY: Duration = secs(1);
/// For how long after the screen's last request it still counts as showing the connections.
const FLOWS_WANTED: Duration = secs(5);
/// How often a Pi-hole is asked what it stopped.
const STOPPED_EVERY: Duration = secs(3);
/// How long the guard may take to tell every agent to shut down when the chain stops.
const GOODBYE_WAIT: Duration = secs(4);
/// How long the VMs may then take to power off by themselves. A Tor gateway writes its entry guards
/// first.
const POWER_OFF_WAIT: Duration = secs(6);

/// One appliance VM of a running chain.
pub(crate) struct ApplianceRun {
    pub name: String,
    pub vm: Box<dyn Vm>,
    pub root: crate::disk::DiskServer,
    pub home: crate::disk::DiskServer,
    /// The monitor shows the appliance as running until this is dropped.
    pub watch: crate::monitor::WatchGuard,
}

impl ApplianceRun {
    /// Stops the VM, then the servers of its disks. Returns the VM's name.
    pub fn stop(self) -> String {
        let ApplianceRun {
            name,
            mut vm,
            mut root,
            mut home,
            watch,
        } = self;
        let _ = vm.stop();
        // End the VMM process before the disk servers, so that no server waits on an open
        // connection.
        drop(vm);
        root.stop();
        home.stop();
        drop(watch);
        name
    }
}

/// What the rest of the engine asks of a guard's thread.
enum GuardCmd {
    Recheck,
    Rules(NetRules),
    Pause,
    Resume,
    /// Close one connection, by its id. Sent to the first appliance, which carries the Space's
    /// connections.
    Close(u64),
    Block(Vec<String>),
    /// Make a new path through Tor. Sent to the Tor gateway.
    NewPath,
    /// Let these names through. Sent to the Pi-hole.
    Allow(Vec<String>),
    /// Judge by these firewalls. Sent to the firewall.
    Firewalls(Vec<sealedoff_firewall::List>),
    PauseFilter(u32),
}

/// The connections and Tor circuits that the first appliance last reported. The guard asks for them
/// once a second while a screen shows them ([`Chain::flows`]).
#[derive(Debug, Default)]
pub(crate) struct GatewayView {
    pub flows: Vec<sealedoff_protocol::FlowInfo>,
    pub circuits: Vec<sealedoff_protocol::Circuit>,
    /// When the screen last asked; the guard stops asking the gateway [`FLOWS_WANTED`] after.
    pub wanted: Option<Instant>,
    /// When the gateway last answered.
    pub at: Option<Instant>,
}

/// The running appliances of one Space, and the handle on the thread that guards them.
pub(crate) struct Chain {
    pub appliances: Vec<ApplianceRun>,
    /// Sends commands to the guard's thread.
    guard: Sender<GuardCmd>,
    /// Set when the chain stops. The guard then changes nothing any more.
    stop: Arc<AtomicBool>,
    /// Tells when the guard's thread has ended.
    done: Receiver<()>,
    pub status: Arc<Mutex<NetStatus>>,
    /// The connections that the first appliance last reported.
    view: Arc<Mutex<GatewayView>>,
}

impl Chain {
    /// Returns the first appliance's connections and Tor's circuits as last reported, about a
    /// second old while the screen keeps calling this. Each call also keeps the guard asking the
    /// appliance.
    pub fn flows(
        &self,
    ) -> (
        Vec<sealedoff_protocol::FlowInfo>,
        Vec<sealedoff_protocol::Circuit>,
    ) {
        let mut v = self.view.lock().unwrap();
        v.wanted = Some(Instant::now());
        let fresh = v.at.is_some_and(|a| a.elapsed() < FLOWS_WANTED);
        if fresh {
            (v.flows.clone(), v.circuits.clone())
        } else {
            (Vec::new(), Vec::new())
        }
    }

    /// Closes the connection `id`, which the first appliance carries.
    pub fn close(&self, id: u64) {
        let _ = self.guard.send(GuardCmd::Close(id));
    }

    /// Sets the names that the first appliance refuses.
    pub fn block(&self, names: Vec<String>) {
        let _ = self.guard.send(GuardCmd::Block(names));
    }

    /// Lets new connections take a new path through Tor.
    pub fn new_path(&self) {
        let _ = self.guard.send(GuardCmd::NewPath);
    }

    /// Sets the names that the Pi-hole lets through.
    pub fn allow(&self, names: Vec<String>) {
        let _ = self.guard.send(GuardCmd::Allow(names));
    }

    /// Sets the firewalls that every connection of the Space is judged by.
    pub fn firewalls(&self, lists: Vec<sealedoff_firewall::List>) {
        let _ = self.guard.send(GuardCmd::Firewalls(lists));
    }

    /// Lets the Pi-hole pass everything for `secs` seconds; 0 ends the pause.
    pub fn pause_filter(&self, secs: u32) {
        let _ = self.guard.send(GuardCmd::PauseFilter(secs));
    }

    /// Runs the checks again (*Test again*).
    pub fn recheck(&self) {
        let _ = self.guard.send(GuardCmd::Recheck);
    }

    /// Gives the first appliance new rules for what the Space may reach.
    pub fn rules(&self, rules: NetRules) {
        let _ = self.guard.send(GuardCmd::Rules(rules));
    }

    /// Pauses the chain with its Space (one that forgets is paused by a lock, not stopped): the
    /// guard stops watching and the VMs stop running.
    pub fn pause(&mut self) {
        let _ = self.guard.send(GuardCmd::Pause);
        for a in &mut self.appliances {
            let _ = a.vm.pause();
        }
    }

    /// Lets the VMs run again after a pause. The guard then checks the chain before the gate opens.
    pub fn resume(&mut self) {
        for a in &mut self.appliances {
            let _ = a.vm.resume();
        }
        let _ = self.guard.send(GuardCmd::Resume);
    }

    /// Stops every appliance: the guard asks each agent to power off (a Tor gateway keeps its entry
    /// guards first), then whatever still runs is stopped. Returns the VM names.
    pub fn stop(mut self) -> Vec<String> {
        {
            // From here on this guard no longer changes the Space's link, which the next chain may
            // use ([`Guard::if_running`]).
            let _status = self.status.lock().unwrap();
            self.stop.store(true, Ordering::SeqCst);
        }
        drop(self.guard);
        // The guard tells each agent to shut down. If it is in the middle of a probe it may be too
        // late for that; the appliances are stopped below all the same.
        let _ = self.done.recv_timeout(GOODBYE_WAIT);
        let deadline = Instant::now() + POWER_OFF_WAIT;
        while Instant::now() < deadline
            && self
                .appliances
                .iter()
                .any(|a| a.vm.state() == VmState::Running)
        {
            std::thread::sleep(Duration::from_millis(100));
        }
        self.appliances.drain(..).map(ApplianceRun::stop).collect()
    }
}

/// What a guard needs: how to reach each VM's agent, and the links between them.
pub(crate) struct Wiring {
    pub space_name: String,
    pub space: Option<Arc<dyn VsockConnect>>,
    pub space_net: NetHandle,
    /// The appliances, nearest the Space first: the kind, how to reach its agent, and its network
    /// link.
    pub appliances: Vec<(ApplianceKind, Arc<dyn VsockConnect>, NetHandle)>,
    /// Counts what the last appliance's broker on the Mac carried.
    pub last_counters: Arc<Counters>,
    pub rules: NetRules,
    pub keeps: bool,
    /// A VPN appliance's configuration file, with its servers still named as in the file.
    pub vpn: Option<sealedoff_protocol::VpnSetup>,
    /// The names the Space blocks: the first appliance refuses them.
    pub blocked: Vec<String>,
    /// The names its Pi-hole lets through.
    pub allowed: Vec<String>,
    /// The lists of its firewalls.
    pub firewalls: Vec<sealedoff_firewall::List>,
}

/// Starts the guard for a chain whose VMs are running. The guard's thread connects the appliances
/// and checks them. `appliances` is emptied into the returned chain only once the thread has
/// started, so on an error the caller still has them to stop.
pub(crate) fn guard(
    wiring: Wiring,
    appliances: &mut Vec<ApplianceRun>,
    kinds: Vec<ApplianceKind>,
    status: Arc<Mutex<NetStatus>>,
) -> std::io::Result<Chain> {
    // What the handle and the guard's thread share: the channel for commands, the sign that the
    // thread has ended, the switch that stops it, and the view of the connections.
    let (tx, rx) = channel();
    let (done_tx, done) = channel();
    let stop = Arc::new(AtomicBool::new(false));
    let view = Arc::new(Mutex::new(GatewayView::default()));
    // The state of the thread, before anything is connected.
    let g = Guard {
        w: wiring,
        kinds,
        status: status.clone(),
        stop: stop.clone(),
        sessions: Vec::new(),
        wired: false,
        space: None,
        view: view.clone(),
        checking: std::cell::Cell::new(Instant::now()),
    };
    // Start the thread. It reports when it has ended, so that a stop can wait for that.
    let name = format!("guard {}", g.w.space_name);
    std::thread::Builder::new().name(name).spawn(move || {
        g.run(rx);
        let _ = done_tx.send(());
    })?;
    Ok(Chain {
        appliances: std::mem::take(appliances),
        guard: tx,
        stop,
        done,
        status,
        view,
    })
}

/// Why a check did not pass.
#[derive(Debug)]
struct Fail {
    /// The key of the check, one of [`super::step_keys`].
    step: &'static str,
    /// What was seen, for the screen alone ([`super::CheckStep::detail`]): it may name an address,
    /// a site or a name on the Space's own list, so it is never logged.
    detail: String,
    /// Slowness alone can look like this, so the checks are worth one more run.
    may_be_slow: bool,
}

impl Fail {
    /// Returns a failure that slowness alone could explain: something did not answer or is not
    /// ready yet, such as Tor's bootstrap or a slow circuit.
    fn slow(step: &'static str, detail: impl Into<String>) -> Self {
        Fail {
            step,
            detail: detail.into(),
            may_be_slow: true,
        }
    }

    /// Returns a failure that is certain: something got out or went around, or a part is not what
    /// it should be. The checks are not run again after it.
    fn wrong(step: &'static str, detail: impl Into<String>) -> Self {
        Fail {
            step,
            detail: detail.into(),
            may_be_slow: false,
        }
    }

    /// Returns the words that a log may use for this failure, without its detail.
    fn sort(&self) -> &'static str {
        match self.may_be_slow {
            true => "it may only be slow",
            false => "not slowness",
        }
    }
}

/// The state of a guard's thread.
struct Guard {
    /// How to reach each VM, and the rules and names to give them.
    w: Wiring,
    kinds: Vec<ApplianceKind>,
    status: Arc<Mutex<NetStatus>>,
    /// Set by [`Chain::stop`].
    stop: Arc<AtomicBool>,
    /// A control session per appliance, nearest the Space first.
    sessions: Vec<Session>,
    /// Whether every appliance has its session and its links. False again once one of them is lost;
    /// then only a new start ([`Self::restart`]) can mend the chain. See [`Self::is_wired`].
    wired: bool,
    /// The session with the Space's own agent, opened at the first probe.
    space: Option<Session>,
    view: Arc<Mutex<GatewayView>>,
    /// When the check that is running now began. Used by the development log only.
    checking: std::cell::Cell<Instant>,
}

/// Opens a control session with a VM's agent, trying again for up to `wait` while the VM boots.
pub(super) fn open_session(
    c: &Arc<dyn VsockConnect>,
    wait: Duration,
    stop: &AtomicBool,
) -> Result<Session, String> {
    let until = Instant::now() + wait;
    loop {
        match c.connect_fd(CONTROL_PORT) {
            Ok(fd) => {
                let s = UnixStream::from(fd);
                let _ = s.set_read_timeout(Some(ANSWER_WAIT));
                let _ = s.set_write_timeout(Some(SEND_WAIT));
                return Session::open(Box::new(s), 1).map_err(|e| e.to_string());
            }
            Err(e) if Instant::now() >= until || stop.load(Ordering::SeqCst) => {
                return Err(e.to_string())
            }
            Err(_) => std::thread::sleep(Duration::from_millis(250)),
        }
    }
}

/// Sends `msg` and waits for the answer that `pick` accepts. Notifications in between, such as the
/// agent's heartbeat while it works, are skipped.
fn ask<T>(
    s: &mut Session,
    msg: &HostMsg,
    pick: impl Fn(GuestMsg) -> Option<T>,
) -> Result<T, String> {
    s.send(msg).map_err(|e| e.to_string())?;
    for _ in 0..MOST_BEFORE_ANSWER {
        match s.recv() {
            Ok(m) => {
                if let Some(v) = pick(m) {
                    return Ok(v);
                }
            }
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("no answer".into())
}

/// Sends `msg`, to which the answer is the appliance's state, and returns that state.
pub(super) fn appliance_state(s: &mut Session, msg: &HostMsg) -> Result<ApplianceState, String> {
    ask(s, msg, |m| match m {
        GuestMsg::ApplianceState(a) => Some(a),
        _ => None,
    })
}

impl Guard {
    /// Does `f` with the status and the Space's link, unless the chain was stopped. A guard in the
    /// middle of a probe can outlive its chain, and by then the link may belong to the next chain.
    fn if_running(&self, f: impl FnOnce(&mut NetStatus, &NetHandle)) {
        let mut status = self.status.lock().unwrap();
        if !self.stopped() {
            f(&mut status, &self.w.space_net);
        }
    }

    /// Changes the status with `f`, unless the chain was stopped.
    fn set(&self, f: impl FnOnce(&mut NetStatus)) {
        self.if_running(|status, _| f(status));
    }

    /// Returns whether every appliance has a control session and no link of the chain is broken.
    fn is_wired(&self) -> bool {
        let mut links =
            std::iter::once(&self.w.space_net).chain(self.w.appliances.iter().map(|a| &a.2));
        self.wired && !links.any(|l| l.broken.load(Ordering::SeqCst))
    }

    /// Sets how far the check `key` has come, with a detail for the screen, and writes the state to
    /// the development log.
    fn step(&self, key: &'static str, state: CheckState, detail: impl Into<String>) {
        let detail = detail.into();
        // The detail is never logged: it may name an address.
        if state == CheckState::Running {
            self.checking.set(Instant::now());
        }
        let took = sealedoff_devlog::ms(self.checking.get().elapsed());
        let space = &self.w.space_name;
        sealedoff_devlog::event!(Info, "net", space, "{key}: {state:?} took={took}");
        self.set(|s| {
            if let Some(x) = s.steps.iter_mut().find(|x| x.key == key) {
                x.state = state;
                x.detail = detail;
            }
        });
    }

    /// Opens or closes the Space's gate, and shows it in the status, unless the chain was stopped.
    fn gate(&self, g: Gate) {
        self.if_running(|s, link| {
            link.set_gate(g);
            s.gate = match g {
                Gate::Open => "open",
                Gate::Probes => "probes",
                Gate::Closed => "closed",
            }
        });
    }

    /// Returns whether the chain was stopped.
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    /// Returns the place of the Tor gateway in the chain, if it has one.
    fn tor_index(&self) -> Option<usize> {
        self.kinds.iter().position(|k| *k == ApplianceKind::Tor)
    }

    /// Returns the place of the Pi-hole in the chain, if it has one.
    fn pihole_index(&self) -> Option<usize> {
        self.kinds.iter().position(|k| *k == ApplianceKind::PiHole)
    }

    /// Returns the place of the firewall in the chain, if it has one.
    fn firewall_index(&self) -> Option<usize> {
        self.kinds
            .iter()
            .position(|k| *k == ApplianceKind::Firewall)
    }

    /// Asks the Pi-hole what it stopped, for the screen.
    fn ask_stopped(&mut self) {
        let Some(s) = self.pihole_index().and_then(|i| self.sessions.get_mut(i)) else {
            return;
        };
        let r = ask(s, &HostMsg::ApplianceStopped, |m| match m {
            GuestMsg::ApplianceStopped {
                count,
                recent,
                paused_secs,
            } => Some(Stopped {
                count,
                recent,
                paused_secs,
            }),
            _ => None,
        });
        if let Ok(r) = r {
            self.set(|s| s.stopped = Some(r));
        }
    }

    /// Returns the place of the VPN appliance in the chain, if it has one.
    fn vpn_index(&self) -> Option<usize> {
        self.kinds.iter().position(|k| *k == ApplianceKind::Vpn)
    }

    /// Connects and checks the chain for the first time, and then watches it until it stops.
    fn run(mut self, rx: Receiver<GuardCmd>) {
        self.gate(Gate::Probes);
        self.set(|s| s.state = NetState::Checking);
        self.step("start", CheckState::Running, "");
        match self.wire() {
            Ok(detail) => self.step("start", CheckState::Passed, detail),
            Err(e) => {
                self.fail(Fail::wrong("start", e));
                return self.watch(rx, true);
            }
        }
        let ok = self.check_all();
        self.watch(rx, !ok);
    }

    /// Opens a control session to each appliance, tells it its role and rules, and joins the
    /// network links. Returns the chain in words, for the screen.
    fn wire(&mut self) -> Result<String, String> {
        self.wired = false;
        self.sessions.clear();
        let vpn = self.find_vpn_servers()?;
        // Open the sessions, nearest the Space first, and give each appliance its role and rules.
        let n = self.w.appliances.len();
        for i in 0..n {
            let (kind, conn, _) = &self.w.appliances[i];
            let mut s = open_session(conn, APPLIANCE_BOOTS, &self.stop)
                .map_err(|e| format!("{} did not answer: {e}", kind.key()))?;
            let rules = if i == 0 {
                self.w.rules.clone()
            } else {
                NetRules::Direct
            };
            let st = appliance_state(
                &mut s,
                &HostMsg::ApplianceStart {
                    role: kind.role(),
                    rules,
                    keeps: self.w.keeps,
                    last: i + 1 == n,
                    vpn: if *kind == ApplianceKind::Vpn {
                        vpn.clone()
                    } else {
                        None
                    },
                },
            )?;
            if *kind == ApplianceKind::Tor
                && st.progress == 0
                && st.detail.starts_with(TOR_NOT_STARTED)
            {
                return Err(st.detail);
            }
            // The nearest appliance refuses what the Space blocked.
            if i == 0 && !self.w.blocked.is_empty() {
                s.send(&HostMsg::ApplianceBlock {
                    names: self.w.blocked.clone(),
                })
                .map_err(|e| e.to_string())?;
            }
            if *kind == ApplianceKind::PiHole && !self.w.allowed.is_empty() {
                s.send(&HostMsg::ApplianceAllow {
                    names: self.w.allowed.clone(),
                })
                .map_err(|e| e.to_string())?;
            }
            self.sessions.push(s);
        }
        // Join the links from the internet's end inwards. The link of each appliance goes to the
        // next one in the chain, and the Space's link goes to the first.
        for i in (0..n).rev() {
            let (_, conn, _) = &self.w.appliances[i];
            let until = Instant::now() + FRAMES_WAIT;
            let stream = loop {
                match conn.connect_fd(APPLIANCE_PORT) {
                    Ok(fd) => break UnixStream::from(fd),
                    Err(e) if Instant::now() >= until => return Err(format!("frames: {e}")),
                    Err(_) => std::thread::sleep(Duration::from_millis(100)),
                }
            };
            let link =
                sealedoff_netbroker::frames::FramedLink::new(stream).map_err(|e| e.to_string())?;
            if i == 0 {
                self.if_running(|_, space| space.set_upstream(Upstream::Chain(link)));
            } else {
                self.w.appliances[i - 1]
                    .2
                    .set_upstream(Upstream::Chain(link));
            }
        }
        self.wired = true;
        Ok(self
            .w
            .appliances
            .iter()
            .map(|(k, _, _)| k.key())
            .collect::<Vec<_>>()
            .join(" → "))
    }

    /// Returns the VPN's file with its servers' names replaced by addresses. Those addresses become
    /// the only ones its appliance may reach. The names are looked up on the Mac, because the
    /// appliance looks nothing up outside its tunnel, and on the guard's thread, because a slow DNS
    /// server would hold up any other caller.
    fn find_vpn_servers(&self) -> Result<Option<sealedoff_protocol::VpnSetup>, String> {
        let Some(file) = &self.w.vpn else {
            return Ok(None);
        };
        let find = |host: &str| -> Option<std::net::Ipv4Addr> {
            use std::net::ToSocketAddrs;
            let found = (host, 0).to_socket_addrs().ok()?;
            found
                .filter_map(|a| match a.ip() {
                    std::net::IpAddr::V4(v4) => Some(v4),
                    _ => None,
                })
                .next()
        };
        let (config, servers) =
            sealedoff_protocol::vpn::with_addresses(file.kind, &file.config, &find)?;
        if let Some((_, _, link)) = self.w.appliances.last() {
            link.set_policy(super::endpoints(servers));
        }
        let mut found = file.clone();
        found.config = config;
        Ok(Some(found))
    }

    /// Closes the gate and shows which check failed and why. The checks after it are shown as not
    /// run.
    fn fail(&self, why: Fail) {
        let (key, sort) = (why.step, why.sort());
        let took = sealedoff_devlog::ms(self.checking.get().elapsed());
        let space = &self.w.space_name;
        sealedoff_devlog::event!(Warn, "net", space, "{key}: failed: {sort} took={took}");
        self.gate(Gate::Closed);
        self.set(|s| {
            s.state = NetState::Failed;
            let mut after = false;
            for x in &mut s.steps {
                if x.key == key {
                    x.state = CheckState::Failed;
                    x.detail = why.detail.clone();
                    after = true;
                } else if after || x.state == CheckState::Running {
                    x.state = CheckState::NotRun;
                    x.detail.clear();
                }
            }
        });
    }

    /// Returns the session with the Space's own agent, and opens it if there is none.
    fn space(&mut self) -> Result<&mut Session, String> {
        if self.space.is_none() {
            let c = self
                .w
                .space
                .clone()
                .ok_or_else(|| "this backend cannot reach the Space".to_string())?;
            let s = open_session(&c, SPACE_BOOTS, &self.stop)
                .map_err(|e| format!("{} did not answer: {e}", self.w.space_name))?;
            self.space = Some(s);
        }
        Ok(self.space.as_mut().expect("opened"))
    }

    /// Has the Space's agent run `probe` inside the Space. Returns whether it succeeded, and what
    /// was seen.
    fn probe(&mut self, probe: Probe) -> Result<(bool, String), String> {
        let r = ask(self.space()?, &HostMsg::NetProbe { probe }, |m| match m {
            GuestMsg::Probed { ok, detail } => Some((ok, detail)),
            _ => None,
        });
        if r.is_err() {
            // Drop the broken session, so that the next probe opens a new one.
            self.space = None;
        }
        r
    }

    /// Asks appliance `i` for its state.
    fn status_of(&mut self, i: usize) -> Result<ApplianceState, String> {
        self.ask_of(i, &HostMsg::ApplianceStatus, |m| match m {
            GuestMsg::ApplianceState(a) => Some(a),
            _ => None,
        })
    }

    /// Asks appliance `i` something. If it does not answer, its session counts as lost and the
    /// chain as no longer wired, so it is wired again before the next check.
    fn ask_of<T>(
        &mut self,
        i: usize,
        msg: &HostMsg,
        pick: impl Fn(GuestMsg) -> Option<T>,
    ) -> Result<T, String> {
        let s = self.sessions.get_mut(i).ok_or("it is not connected")?;
        let answer = ask(s, msg, pick);
        self.wired &= answer.is_ok();
        answer
    }

    /// Sends appliance `i` a change of what the Space may reach. An appliance answers messages in
    /// order, so its answer to a status question sent afterwards shows that it has the change.
    /// While the chain is paused (`held`), no answer is waited for. If the appliance does not take
    /// the change, the gate closes, so that the Space is never online with older, wider rules;
    /// *Test again* then starts from the beginning and gives the gateway the rules that hold by
    /// then. Returns whether the change failed that way.
    fn change(&mut self, i: Option<usize>, msg: HostMsg, held: bool) -> bool {
        let Some(s) = i
            .filter(|_| self.wired)
            .and_then(|i| self.sessions.get_mut(i))
        else {
            return false;
        };
        let mut told = s.send(&msg).map_err(|e| e.to_string());
        if let (Ok(()), false, Some(i)) = (&told, held, i) {
            told = self.status_of(i).map(|_| ());
        }
        let Err(e) = told else {
            return false;
        };
        self.wired = false;
        self.fail(Fail::wrong(
            "start",
            format!("its gateway did not take the change: {e}"),
        ));
        true
    }

    /// Waits until appliance `i` says it is ready, up to `wait`.
    fn appliance_ready(&mut self, i: usize, wait: Duration) -> Result<ApplianceState, String> {
        let until = Instant::now() + wait;
        loop {
            let st = self.status_of(i)?;
            self.set(|s| s.progress = st.progress);
            if st.ready {
                return Ok(st);
            }
            if Instant::now() >= until || self.stopped() {
                return Err(if st.detail.is_empty() {
                    format!("{}%", st.progress)
                } else {
                    format!("{}% · {}", st.progress, st.detail)
                });
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    /// Runs the guard's loop after the first checks: carries out commands, and looks at every
    /// appliance every [`LOOK_EVERY`]. Ends when the chain stops.
    fn watch(mut self, rx: Receiver<GuardCmd>, mut broken: bool) {
        let mut paused = false;
        let mut looked = Instant::now();
        loop {
            if self.stopped() {
                break;
            }
            // While a screen shows the connections, ask for them often.
            let watched = self
                .view
                .lock()
                .unwrap()
                .wanted
                .is_some_and(|w| w.elapsed() < FLOWS_WANTED);
            if watched && !paused && !broken {
                self.ask_flows();
            }
            // Keep the numbers of what Pi-hole stopped at most a few seconds old.
            let filters = !paused && !broken && self.pihole_index().is_some();
            if filters {
                self.ask_stopped();
            }
            let wait = if watched {
                FLOWS_EVERY
            } else if filters {
                STOPPED_EVERY
            } else {
                LOOK_EVERY.saturating_sub(looked.elapsed())
            };
            match rx.recv_timeout(wait.max(Duration::from_millis(100))) {
                Ok(GuardCmd::Close(id)) => {
                    if let Some(s) = self.sessions.first_mut() {
                        let _ = s.send(&HostMsg::ApplianceClose { id });
                    }
                }
                Ok(GuardCmd::Block(names)) => {
                    self.w.blocked = names.clone();
                    broken |= self.change(Some(0), HostMsg::ApplianceBlock { names }, paused);
                }
                Ok(GuardCmd::NewPath) => {
                    if let Some(s) = self.tor_index().and_then(|t| self.sessions.get_mut(t)) {
                        let _ = s.send(&HostMsg::ApplianceNewPath);
                    }
                }
                Ok(GuardCmd::Allow(names)) => {
                    self.w.allowed = names.clone();
                    let pihole = self.pihole_index();
                    broken |= self.change(pihole, HostMsg::ApplianceAllow { names }, paused);
                }
                Ok(GuardCmd::Firewalls(lists)) => {
                    self.w.firewalls = lists.clone();
                    // While the chain is broken its gate is shut, and the checks give the firewall
                    // the lists that hold by then.
                    let i = self.firewall_index().filter(|_| !broken);
                    broken |= self.change(i, HostMsg::ApplianceFirewalls { lists }, paused);
                }
                Ok(GuardCmd::PauseFilter(secs)) => {
                    if let Some(s) = self.pihole_index().and_then(|p| self.sessions.get_mut(p)) {
                        let _ = s.send(&HostMsg::AppliancePause { secs });
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
                Ok(GuardCmd::Rules(rules)) => {
                    self.w.rules = rules.clone();
                    broken |= self.change(Some(0), HostMsg::ApplianceRules { rules }, paused);
                }
                Ok(GuardCmd::Pause) => paused = true,
                Ok(GuardCmd::Resume) => {
                    paused = false;
                    broken = self.recover();
                }
                Ok(GuardCmd::Recheck) => {
                    // *Test again* runs the checks with the gate as it was the first time
                    // ([`Gate::Probes`]), so the Space's own connections pause meanwhile. Names
                    // that its apps look up and packets they send around the gateway cannot be told
                    // from the probes' own, and are counted with them.
                    broken = match self.is_wired() {
                        true => !self.check_all(),
                        false => self.restart(),
                    };
                }
                Err(RecvTimeoutError::Timeout) if paused || broken => {}
                Err(RecvTimeoutError::Timeout) => {
                    if looked.elapsed() >= LOOK_EVERY {
                        looked = Instant::now();
                        broken = self.health();
                    }
                }
            }
        }
        // Tell each agent to shut down: it stores what it keeps and powers off.
        for s in &mut self.sessions {
            let _ = s.send(&HostMsg::Shutdown);
        }
    }

    /// Asks the first appliance for its connections, and keeps the answer for [`Chain::flows`].
    fn ask_flows(&mut self) {
        let Some(s) = self.sessions.first_mut() else {
            return;
        };
        let r = ask(s, &HostMsg::ApplianceFlows, |m| match m {
            GuestMsg::ApplianceFlows { flows, circuits } => Some((flows, circuits)),
            _ => None,
        });
        if let Ok((flows, circuits)) = r {
            let mut v = self.view.lock().unwrap();
            v.flows = flows;
            v.circuits = circuits;
            v.at = Some(Instant::now());
        }
    }

    /// Connects the whole chain again from the beginning and runs the checks. Returns whether it is
    /// broken now.
    fn restart(&mut self) -> bool {
        self.gate(Gate::Probes);
        self.set(|s| s.state = NetState::Checking);
        self.step("start", CheckState::Running, "");
        match self.wire() {
            Ok(d) => self.step("start", CheckState::Passed, d),
            Err(e) => {
                self.fail(Fail::wrong("start", e));
                return true;
            }
        }
        !self.check_all()
    }

    /// Asks every appliance whether it is ready. If one is not, the gate closes until it is, and
    /// the checks run again. Returns whether the chain is broken now.
    fn health(&mut self) -> bool {
        // A broken link carries nothing any more, so the gate closes and the Space is not shown as
        // online.
        if !self.is_wired() {
            self.fail(Fail::wrong("start", "the link to its appliance broke"));
            return true;
        }
        for i in 0..self.sessions.len() {
            match self.status_of(i) {
                Ok(st) if st.ready => {}
                Ok(_) => return self.recover(),
                Err(e) => {
                    self.fail(Fail::wrong(
                        "start",
                        format!("an appliance stopped answering: {e}"),
                    ));
                    return true;
                }
            }
        }
        false
    }

    /// Closes the gate, waits for every appliance to be ready again, and runs the checks. Returns
    /// whether the chain is broken now.
    fn recover(&mut self) -> bool {
        // The chain was never connected, or lost its sessions: waiting would not help, only a new
        // start.
        if !self.is_wired() {
            return self.restart();
        }
        self.gate(Gate::Closed);
        self.set(|s| s.state = NetState::Waiting);
        let until = Instant::now() + BACK_WAIT;
        // Ask all of them, again from the first whenever one is not ready.
        let mut waiting_for = 0;
        'wait: while Instant::now() < until && !self.stopped() {
            for i in 0..self.sessions.len() {
                match self.status_of(i) {
                    Ok(st) => {
                        self.set(|s| s.progress = st.progress);
                        if !st.ready {
                            waiting_for = i;
                            std::thread::sleep(Duration::from_secs(2));
                            continue 'wait;
                        }
                    }
                    Err(e) => {
                        self.fail(Fail::wrong(
                            "start",
                            format!("an appliance stopped answering: {e}"),
                        ));
                        return true;
                    }
                }
            }
            return !self.check_all();
        }
        // The time is over: show which appliance did not come back.
        let step = self.kinds[waiting_for].step();
        let minutes = BACK_WAIT.as_secs() / 60;
        let detail = format!("it did not come back within {minutes} minutes");
        self.fail(Fail::slow(step, detail));
        true
    }
}
