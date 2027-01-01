// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The broker of one Space: takes the guest's frames, applies the policy, and makes the allowed
//! connections from the Mac.
//!
//! A TCP connection of the guest ends in the broker's own TCP/IP stack. For each one the broker
//! opens a socket on the Mac and moves the bytes between the two.
//!
//! How it works:
//! 1. [`Broker::push_frame`] takes a frame from the guest. DHCP is answered at once, and a frame
//!    that may not pass is dropped. A SYN to an allowed address opens a flow; every other frame
//!    waits for the stack.
//! 2. [`Broker::poll`] runs the stack, answers DNS questions, and moves bytes for every open
//!    connection.
//! 3. [`Broker::pop_frame`] returns the frames for the guest.
//! 4. A [`PolicySwitch`] changes the broker from another thread, and [`Counters`] show what it
//!    does.
//!
//! The files beside this one:
//! - `flows.rs`: the TCP connections.
//! - `lookups.rs`: the DNS questions.
//! - `recent.rs`: a map that remembers a limited number of addresses.
//! - `run.rs`: the loops that run a broker on a socket or a stream.
//!
//! Where it fits:
//! - For a Space, the engine's link thread (`crates/engine/src/net.rs`) calls these functions
//!   itself. Elsewhere one of the loops in `run.rs` does.

mod flows;
mod lookups;
mod recent;
mod run;

pub use recent::Recent;

use crate::counters::whose;
use crate::device::Queues;
use crate::packets::{arp_for_guest, ip_not_from_guest, tcp_syn};
use crate::*;
use sealedoff_firewall::{lets_out, Rules};
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::socket::{tcp, udp};
use smoltcp::time::Instant;
use smoltcp::wire::*;
use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Duration;

/// How many bytes one connection buffers in each direction before the sender has to wait.
const TCP_BUF: usize = 256 * 1024;

/// One TCP connection: the guest's end in the broker's stack, and the Mac's end as a socket.
struct Flow {
    /// One of the process's limited number of connections, held while the flow lives.
    _slot: FlowSlot,
    /// The broker's own number for the flow, by which it can be closed.
    id: u64,
    /// The name for which this broker's DNS gave the guest the address, if it did.
    name: Option<String>,
    /// When the flow opened, in seconds since 1970.
    opened: u64,
    /// The guest's end in the stack.
    handle: SocketHandle,
    /// The guest's port. Together with `dst` it identifies the SYN that opened this flow.
    src_port: u16,
    /// When the guest's SYN opened the flow, by the clock that durations are measured with.
    opened_at: std::time::Instant,
    dst: SocketAddrV4,
    /// The Mac's end, once it is connected.
    host: Option<TcpStream>,
    /// Brings the Mac's end from the thread that is making the connection; `None` once that is
    /// over.
    connecting: Option<Receiver<std::io::Result<TcpStream>>>,
    /// Bytes from the guest that the Mac's socket has not taken yet.
    to_host: Vec<u8>,
    /// Whether the server has finished sending.
    host_eof: bool,
    /// The bytes moved from the guest (`up`) and to it (`down`).
    up: u64,
    down: u64,
}

/// How often the Mac's TCP sockets are checked while there are any. They are not among
/// [`Broker::wait_fds`], so nothing wakes the loop when one of them has something for the guest.
const LOOK_AGAIN: Duration = Duration::from_millis(5);

/// A DNS lookup or a connection that takes longer than this is logged as slow.
const SLOW_LOOKUP: std::time::Duration = std::time::Duration::from_millis(300);
const SLOW_CONNECT: std::time::Duration = std::time::Duration::from_millis(1000);

/// The port at the broker's own address where Git in the Space finds its project, if the engine serves one.
pub const GIT_PORT: u16 = 9418;

/// The most connections to [`GIT_PORT`] at once.
pub const MAX_GIT: usize = 8;

/// Takes the Mac's end of a connection that the guest made to [`GIT_PORT`]. It is called on the broker's own
/// thread, so it must hand the connection on and return at once.
pub type Serve = std::sync::Arc<dyn Fn(std::os::fd::OwnedFd) + Send + Sync>;

/// Counts of the frames moved, for the broker's own thread and [`Broker::trace`]. What other
/// threads watch is in [`Counters`].
#[derive(Debug, Default, Clone)]
pub struct Stats {
    pub frames_in: u64,
    pub frames_out: u64,
    /// Frames for the guest that the link had no room for (TCP sends them again).
    pub frames_dropped: u64,
    /// Frames from the guest that the stack had no room for (TCP sends them again).
    pub frames_in_dropped: u64,
}

/// The network of one Space: frames from the guest go in, and frames for the guest come out.
///
/// One thread owns the broker and calls [`push_frame`](Self::push_frame), [`poll`](Self::poll) and
/// [`pop_frame`](Self::pop_frame) in turn; [`run`](Self::run) and [`run_framed`](Self::run_framed)
/// are such loops. `push_frame` never waits. `poll` may wait for as long as the [`Resolver`] takes
/// to look up a name. Other threads change the broker through [`switch`](Self::switch) and watch it
/// through [`counters`](Self::counters).
///
/// Whatever the guest sends:
///
/// - the broker only connects to what the [`Policy`] allows, which is checked for each connection
///   and again when the policy changes;
/// - it only takes IPv4 packets that come from the guest's one address;
/// - it holds at most [`MAX_FLOWS`] TCP connections, [`datagrams::MAX_UDP_FLOWS`] UDP flows and
///   [`MAX_RX_QUEUE`] frames from the guest. It stops answering DHCP questions while that many
///   frames wait for the guest, and what it remembers of names and addresses is limited too.
pub struct Broker {
    /// The TCP/IP stack, its two queues of frames, and its sockets.
    iface: Interface,
    device: Queues,
    sockets: SocketSet<'static>,
    /// The stack's UDP socket for DNS questions.
    dns: SocketHandle,
    /// The open TCP connections.
    flows: Vec<Flow>,
    /// The SYNs that opened a flow, by the guest's port and the destination.
    syns_seen: HashSet<(u16, SocketAddrV4)>,
    policy: Policy,
    resolver: Box<dyn Resolver>,
    connector: std::sync::Arc<dyn Connector + Sync>,
    /// False once this broker is dropped, so that connections still being made are given up.
    wanted: std::sync::Arc<AtomicBool>,
    /// Under an allowlist: the addresses the broker's DNS gave out, and the names they were for.
    allowed_ips: Recent<HashSet<String>>,
    /// Fake addresses that a proxy app on the Mac answered for names this Space asked for.
    proxy_answers: Recent<()>,
    /// Tells whether an address is the Mac's own or near it: [`is_near_this_mac`], or a test's own
    /// function.
    near: fn(Ipv4Addr) -> bool,
    /// The name each address was last given out for. The app shows a flow by this name, and blocked
    /// names are compared with it.
    names_of: Recent<String>,
    /// What holds for the Space. `None` for a broker that serves no Space, which has its policy.
    rules: Option<Rules>,
    /// The names each address was given out for, the last one at the end. A
    /// firewall decides by the name, and an address can belong to several.
    judged_by: Recent<Vec<String>>,
    /// The number the last flow got.
    next_flow: u64,
    /// When the list of flows was last copied to the counters.
    published_flows: Option<std::time::Instant>,
    /// Connections that closed in the last [`KEEP_CLOSED`], oldest first.
    recently_closed: std::collections::VecDeque<(std::time::Instant, FlowView)>,
    /// Changes that other threads have asked for.
    switch: PolicySwitch,
    /// Becomes readable when a change waits in `switch`.
    woken: Option<crate::Bell>,
    /// How many changes the broker's run loop has been asked for and has not made yet.
    asked: std::sync::Arc<AtomicUsize>,
    /// Whether another appliance is on the far side. The made-up addresses then belong to that
    /// appliance, not to a local network.
    pass_made_up: bool,
    /// Addresses that are never connected to, whatever the policy.
    closed: Vec<Ipv4Addr>,
    /// Who takes the connections to [`GIT_PORT`]. Without one, that port is refused like every other.
    git: Option<Serve>,
    /// Whether the connector makes the connections to [`GIT_PORT`] too, because Git is served in
    /// another process.
    git_asked: bool,
    /// The UDP flows to a VPN's servers.
    nat: datagrams::Nat,
    /// Opens the Mac's sockets for those flows.
    udp: std::sync::Arc<dyn datagrams::UdpConnector>,
    /// The published port of the local VPN test server.
    #[cfg(feature = "test-hooks")]
    published: Vec<stand_ins::Published>,
    pub stats: Stats,
    counters: std::sync::Arc<Counters>,
}

/// Changes a running broker from another thread: its policy (SP-4: a protection level changes
/// without a restart), its blocked names, or a connection to close.
///
/// The broker is woken, and applies the change at the start of the next turn of its loop. A name that
/// is being looked up just then is waited for. It looks up no other name before the change.
#[derive(Clone, Default)]
pub struct PolicySwitch(
    std::sync::Arc<std::sync::Mutex<Pending>>,
    /// Wakes the broker's loop.
    Option<crate::Ringer>,
);

/// The changes that wait for the broker to apply them.
#[derive(Default)]
struct Pending {
    policy: Option<Policy>,
    rules: Option<Rules>,
    git: Option<bool>,
    /// The numbers of the connections to reset.
    close: Vec<u64>,
}

impl PolicySwitch {
    /// Replaces the policy.
    pub fn set(&self, policy: Policy) {
        self.0.lock().unwrap().policy = Some(policy);
        self.wake();
    }

    /// Replaces what holds for the Space.
    pub fn rules(&self, rules: Rules) {
        self.0.lock().unwrap().rules = Some(rules);
        self.wake();
    }

    /// Lets the connector make the connections to Git, or nobody.
    pub fn git(&self, on: bool) {
        self.0.lock().unwrap().git = Some(on);
        self.wake();
    }

    /// Resets the connection `id`.
    pub fn close(&self, id: u64) {
        let mut p = self.0.lock().unwrap();
        if p.close.len() < MAX_FLOWS {
            p.close.push(id);
        }
        drop(p);
        self.wake();
    }

    /// Returns whether a new policy or other rules are waiting to be applied.
    fn asked(&self) -> bool {
        let p = self.0.lock().unwrap();
        p.policy.is_some() || p.rules.is_some()
    }

    /// Ends the sleep of the broker's loop.
    fn wake(&self) {
        if let Some(r) = &self.1 {
            r.ring();
        }
    }

    /// Takes the waiting changes out.
    fn take(&self) -> Pending {
        std::mem::take(&mut *self.0.lock().unwrap())
    }
}

impl Drop for Broker {
    fn drop(&mut self) {
        // Connections this broker is still making are given up, and none completes from the Mac
        // afterwards.
        self.wanted.store(false, Ordering::SeqCst);
    }
}

impl Broker {
    /// Makes a broker that applies `policy`, asks `resolver` for names and connects through
    /// `connector`.
    pub fn new(
        policy: Policy,
        resolver: Box<dyn Resolver>,
        connector: std::sync::Arc<dyn Connector + Sync>,
    ) -> Self {
        let mut device = Queues::default();
        let mut config = Config::new(HardwareAddress::Ethernet(GATEWAY_MAC));
        // The stack derives its sequence numbers and ports from this seed.
        config.random_seed = getrandom::u64().expect("randomness from the OS");
        let mut iface = Interface::new(config, &mut device, now());
        iface.update_ip_addrs(|a| {
            let _ = a.push(IpCidr::new(IpAddress::Ipv4(GATEWAY), 24));
        });
        // Accept the guest's packets to any address, since the broker answers in place of the whole
        // internet.
        iface.set_any_ip(true);
        let _ = iface.routes_mut().add_default_ipv4_route(GATEWAY);
        let mut sockets = SocketSet::new(vec![]);
        let mut dns = udp::Socket::new(
            udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 16], vec![0; 16 * 1024]),
            udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 16], vec![0; 16 * 1024]),
        );
        dns.bind((IpAddress::Ipv4(GATEWAY), 53)).expect("bind dns");
        let dns = sockets.add(dns);
        Self {
            iface,
            device,
            sockets,
            dns,
            flows: Vec::new(),
            syns_seen: HashSet::new(),
            policy,
            resolver,
            connector,
            wanted: std::sync::Arc::new(AtomicBool::new(true)),
            allowed_ips: Recent::new(MAX_ALLOWED_ADDRESSES),
            proxy_answers: Recent::new(MAX_ALLOWED_ADDRESSES),
            near: is_near_this_mac,
            names_of: Recent::new(MAX_REMEMBERED_NAMES),
            rules: None,
            judged_by: Recent::new(MAX_REMEMBERED_NAMES),
            next_flow: 0,
            published_flows: None,
            recently_closed: std::collections::VecDeque::new(),
            switch: PolicySwitch::default(),
            woken: None,
            asked: Default::default(),
            pass_made_up: false,
            closed: Vec::new(),
            git: None,
            git_asked: false,
            nat: datagrams::Nat::default(),
            udp: std::sync::Arc::new(datagrams::DirectUdp),
            #[cfg(feature = "test-hooks")]
            published: Vec::new(),
            stats: Stats::default(),
            counters: Default::default(),
        }
    }

    /// Returns the counts of what the broker carries and refuses, which other threads can read
    /// while it runs.
    pub fn counters(&self) -> std::sync::Arc<Counters> {
        self.counters.clone()
    }

    /// Replaces how the Mac's UDP sockets are opened, so that tests can map a VPN server's address
    /// to this Mac.
    #[cfg(feature = "test-hooks")]
    pub fn set_udp_connector(&mut self, c: std::sync::Arc<dyn datagrams::UdpConnector>) {
        self.udp = c;
    }

    /// Publishes a UDP socket of the Mac to a port in the guest (only for the local VPN test
    /// server).
    #[cfg(feature = "test-hooks")]
    pub fn publish_udp(&mut self, p: stand_ins::Published) {
        self.published.push(p);
    }

    /// Lists the file descriptors other than the link for which a run loop must wake: the Mac's UDP
    /// sockets, and the one by which a [`PolicySwitch`] says that a change waits.
    #[cfg(unix)]
    pub fn wait_fds(&self) -> Vec<i32> {
        #[cfg(feature = "test-hooks")]
        let published = self.published.iter().map(|p| p.fd());
        #[cfg(not(feature = "test-hooks"))]
        let published = std::iter::empty();
        let woken = self.woken.iter().map(crate::Bell::fd);
        let udp = self.nat.fds().into_iter().chain(published);
        udp.chain(woken).collect()
    }

    /// Replaces the function that tells which addresses are the Mac's own or near it.
    #[cfg(feature = "test-hooks")]
    pub fn set_near(&mut self, f: fn(Ipv4Addr) -> bool) {
        self.near = f;
    }

    /// Lets connections to made-up addresses (10.192.0.0/10) through, or stops doing so. This is
    /// for a broker whose far side is another appliance that hands them out (a Tor gateway behind
    /// this one).
    pub fn pass_made_up(&mut self, on: bool) {
        self.pass_made_up = on;
    }

    /// Closes `ips` whatever the policy. A VPN gateway passes the addresses of its VPN's servers,
    /// which are reached outside the tunnel. Call this before the broker runs.
    pub fn close_addresses(&mut self, ips: Vec<Ipv4Addr>) {
        self.closed = ips;
    }

    /// Counts into `counters` from now on, so that one set of counts can outlive a broker that is
    /// replaced by another.
    pub fn set_counters(&mut self, counters: std::sync::Arc<Counters>) {
        self.counters = counters;
    }

    /// Shares the count of changes that the run loop has been asked for (another policy, or a
    /// different way to the internet). While it is not 0, no name is looked up.
    pub fn set_asked(&mut self, asked: std::sync::Arc<AtomicUsize>) {
        self.asked = asked;
    }

    /// Returns a handle that changes this broker while it runs.
    pub fn switch(&mut self) -> PolicySwitch {
        if self.woken.is_none() {
            // Without it a change waits for the loop's next turn, a second at most.
            if let Ok((bell, ringer)) = crate::Bell::new() {
                self.woken = Some(bell);
                self.switch.1 = Some(ringer);
            }
        }
        self.switch.clone()
    }

    /// Changes the policy now. Connections that the new policy does not allow are reset, and an
    /// address stays allowed only if one of its names is still on the new list.
    pub fn set_policy(&mut self, policy: Policy) {
        self.policy = policy;
        let names: Vec<String> = match &self.policy {
            Policy::Allowlist(n) => n.clone(),
            Policy::Direct | Policy::Addresses | Policy::Endpoints(_) => Vec::new(),
        };
        self.allowed_ips.retain(|ns| {
            ns.retain(|n| on_list(&names, n));
            !ns.is_empty()
        });
        let policy = self.policy.clone();
        let near = self.near;
        self.nat.retain(|d| udp_allowed(&policy, d, near));
        self.reset_refused();
    }

    /// Resets every open connection that would not be allowed to open now.
    fn reset_refused(&mut self) {
        for i in 0..self.flows.len() {
            let dst_full = self.flows[i].dst;
            let dst = *dst_full.ip();
            if !is_git(dst_full) && !self.allows_dst(dst_full) {
                let f = &mut self.flows[i];
                self.sockets.get_mut::<tcp::Socket>(f.handle).abort();
                f.host = None;
                f.connecting = None;
                self.counters.refused(&dst.to_string());
            }
        }
    }

    /// Applies the changes that wait in [`Broker::switch`]: a policy, blocked names, connections to
    /// close.
    fn apply_switch(&mut self) {
        if let Some(w) = &mut self.woken {
            w.hush();
        }
        let p = self.switch.take();
        if let Some(policy) = p.policy {
            self.set_policy(policy);
        }
        if let Some(rules) = p.rules {
            self.set_rules(rules);
        }
        if let Some(on) = p.git {
            self.git_by_connector(on);
        }
        for id in p.close {
            self.close_flow(id);
        }
    }

    /// Lets `serve` take the connections to [`GIT_PORT`], or nobody. The open ones are reset: they belong to
    /// what was served before.
    pub fn set_git(&mut self, serve: Option<Serve>) {
        self.git = serve;
        self.reset_git();
    }

    /// Lets the connector make the connections to [`GIT_PORT`], or nobody. The open ones are reset.
    pub fn git_by_connector(&mut self, on: bool) {
        self.git_asked = on;
        self.reset_git();
    }

    /// Resets the connections to Git.
    fn reset_git(&mut self) {
        let open = self.flows.iter().filter(|f| is_git(f.dst));
        for id in open.map(|f| f.id).collect::<Vec<_>>() {
            self.close_flow(id);
        }
    }

    /// Sets what holds for the Space. From now on every connection and lookup is judged by it, and open
    /// connections that it does not allow are reset.
    pub fn set_rules(&mut self, rules: Rules) {
        self.rules = Some(rules);
        self.reset_refused();
    }

    /// Takes a frame from the guest. It answers, drops or queues the frame, and never waits.
    pub fn push_frame(&mut self, frame: Vec<u8>) {
        if let Some(reply) = dhcp::answer(&frame) {
            // When this many frames wait, the guest asks faster than it takes the answers. It will
            // ask again.
            if self.device.tx.len() < MAX_RX_QUEUE {
                self.device.tx.push_back(reply);
            }
            return;
        }
        // Nobody may answer the guest's question for its own address.
        if arp_for_guest(&frame) {
            return;
        }
        // The guest has only the address it was given, so a packet that claims another source is
        // dropped. This also protects the app: smoltcp panics when it answers 0.0.0.0, and that
        // would end every Space.
        if ip_not_from_guest(&frame) {
            return;
        }
        if let Some(d) = datagrams::parse(&frame) {
            #[cfg(feature = "test-hooks")]
            if self.published.iter_mut().any(|p| p.from_vm(&d)) {
                return;
            }
            // The stack answers DNS to the broker; any other UDP only goes to a VPN's servers.
            if !(*d.dst.ip() == GATEWAY && d.dst.port() == 53) {
                if udp_allowed(&self.policy, d.dst, self.near) {
                    match self.nat.send(&d, &*self.udp) {
                        Ok(opened) => {
                            if opened {
                                self.counters.opened.fetch_add(1, Ordering::Relaxed);
                            }
                            self.counters
                                .up
                                .fetch_add(d.payload.len() as u64, Ordering::Relaxed);
                        }
                        Err(_) => self.counters.refused(&d.dst.to_string()),
                    }
                } else {
                    self.counters.refused(&d.dst.ip().to_string());
                }
                return;
            }
        }
        // When the queue is full, the frame is dropped before it can open anything: a SYN that
        // opened a flow and was then dropped would leave that flow open for good.
        if self.device.rx.len() >= MAX_RX_QUEUE {
            self.stats.frames_in_dropped += 1;
            return;
        }
        if let Some((src_port, dst)) = tcp_syn(&frame) {
            // Only SYNs that opened a flow are remembered, so that a retransmission does not open a
            // second one. Refused SYNs are not remembered, so they can't make the set grow.
            if !self.syns_seen.contains(&(src_port, dst)) {
                if is_git(dst) && (self.git.is_some() || self.git_asked) {
                    if self.open_git(src_port, dst) {
                        self.syns_seen.insert((src_port, dst));
                    }
                } else if !self.allows_dst(dst) {
                    // There is no listener for it, so the stack answers the SYN with a reset.
                    self.counters.refused(&dst.ip().to_string());
                } else if self.open_flow(src_port, dst) {
                    self.syns_seen.insert((src_port, dst));
                }
            }
        }
        self.device.rx.push_back(frame);
    }

    /// Returns how many frames from the guest are waiting for the stack.
    pub fn queued_frames(&self) -> usize {
        self.device.rx.len()
    }

    /// Returns how many names the allowlist remembers in all, over all addresses.
    pub fn allowed_names(&self) -> usize {
        self.allowed_ips.values().map(|n| n.len()).sum()
    }

    /// Takes the next frame for the guest, if there is one.
    pub fn pop_frame(&mut self) -> Option<Vec<u8>> {
        self.device.tx.pop_front()
    }

    /// Returns whether the policy allows the address `ip`, without regard to the port.
    fn allows(&self, ip: Ipv4Addr) -> bool {
        // A made-up address that this broker's resolver handed out stands for a name. Every other
        // private address is refused, including the rest of the made-up range.
        let virtual_name = self.resolver.is_virtual(ip)
            || (self.pass_made_up && names::VirtualNames::in_range(ip));
        // An address of the Mac's own (the interface of a VPN or a proxy) is never allowed, whoever
        // gave it as an answer.
        let proxy_answer =
            is_benchmark_range(ip) && self.proxy_answers.get(&ip).is_some() && !(self.near)(ip);
        if (is_forbidden(ip) || (self.near)(ip)) && !virtual_name && !proxy_answer {
            return false;
        }
        match &self.policy {
            Policy::Direct => true,
            Policy::Addresses => !virtual_name,
            Policy::Allowlist(_) => self.allowed_ips.get(&ip).is_some(),
            Policy::Endpoints(e) => e.iter().any(|(x, _)| *x.ip() == ip),
        }
    }

    /// Returns whether a TCP connection to `dst` may open. Under [`Policy::Endpoints`] the port and
    /// the transport must match too.
    fn allows_dst(&self, dst: SocketAddrV4) -> bool {
        if self.closed.contains(dst.ip()) {
            return false;
        }
        let names = self.judged_by.get(dst.ip()).map_or(&[][..], Vec::as_slice);
        let judged = |r: &Rules| lets_out(r, names, *dst.ip(), dst.port());
        if !self.rules.as_ref().is_none_or(judged) {
            return false;
        }
        match &self.policy {
            Policy::Endpoints(e) => {
                e.contains(&(dst, Transport::Tcp))
                    && !is_forbidden(*dst.ip())
                    && !(self.near)(*dst.ip())
            }
            _ => self.allows(*dst.ip()),
        }
    }

    /// Returns whether the policy lets the guest ask for `name`.
    fn name_allowed(&self, name: &str) -> bool {
        let plain = name.trim_end_matches('.').to_ascii_lowercase();
        if !self.rules.as_ref().is_none_or(|r| r.may_look_up(&plain)) {
            return false;
        }
        match &self.policy {
            Policy::Direct => true,
            Policy::Addresses | Policy::Endpoints(_) => false,
            Policy::Allowlist(names) => on_list(names, name),
        }
    }

    /// Runs the stack once: answers DNS and moves bytes between the guest's connections and the
    /// Mac's sockets.
    pub fn poll(&mut self) {
        let now = now();
        let mut frames = Vec::new();
        let down = self.nat.receive(&mut frames);
        if down > 0 {
            self.counters.down.fetch_add(down, Ordering::Relaxed);
        }
        #[cfg(feature = "test-hooks")]
        for p in &mut self.published {
            p.to_vm(&mut frames);
        }
        self.device.tx.extend(frames);
        self.iface.poll(now, &mut self.device, &mut self.sockets);
        self.answer_dns();
        self.pump_flows();
        self.iface.poll(now, &mut self.device, &mut self.sockets);
    }

    /// Returns how long the run loop may sleep before the stack has something to do.
    pub fn poll_delay(&mut self) -> Duration {
        let busy = !self.flows.is_empty();
        let d = self
            .iface
            .poll_delay(now(), &self.sockets)
            .map(|d| Duration::from_micros(d.total_micros()))
            .unwrap_or(Duration::from_secs(1));
        if busy {
            d.min(LOOK_AGAIN)
        } else {
            d.min(Duration::from_secs(1))
        }
    }

    /// Returns a line with the frame counts, then one for each open connection: destination, TCP
    /// state, bytes in each direction and bytes that are queued.
    pub fn trace(&self) -> String {
        let mut out = format!(
            "frames in {} out {} dropped {}\n",
            self.stats.frames_in, self.stats.frames_out, self.stats.frames_dropped
        );
        for f in &self.flows {
            let s = self.sockets.get::<tcp::Socket>(f.handle);
            out += &format!(
                "  {} {:?} up {} down {} send_q {} recv_q {} to_host {} host {} eof {}\n",
                f.dst,
                s.state(),
                f.up,
                f.down,
                s.send_queue(),
                s.recv_queue(),
                f.to_host.len(),
                if f.host.is_some() {
                    "open"
                } else if f.connecting.is_some() {
                    "connecting"
                } else {
                    "none"
                },
                f.host_eof,
            );
        }
        out
    }
}

/// Returns whether `dst` is where Git in the Space finds its project.
pub fn is_git(dst: SocketAddrV4) -> bool {
    dst == SocketAddrV4::new(GATEWAY, GIT_PORT)
}

/// Returns whether a datagram to `dst` may be sent: only to a VPN server that uses UDP, and never
/// to the local network.
fn udp_allowed(policy: &Policy, dst: SocketAddrV4, near: fn(Ipv4Addr) -> bool) -> bool {
    matches!(policy, Policy::Endpoints(e) if e.contains(&(dst, Transport::Udp)))
        && !is_forbidden(*dst.ip())
        && !near(*dst.ip())
}

/// Returns the seconds since 1970.
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Returns the stack's clock: the time since it was first asked. Setting the computer's clock does
/// not move it.
fn now() -> Instant {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    let start = START.get_or_init(std::time::Instant::now);
    Instant::from_micros(start.elapsed().as_micros() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_broker_tells_its_connects() {
        let b = Broker::new(
            Policy::Direct,
            Box::new(SystemResolver),
            std::sync::Arc::new(DirectConnector),
        );
        let wanted = b.wanted.clone();
        assert!(wanted.load(Ordering::SeqCst));
        drop(b);
        assert!(!wanted.load(Ordering::SeqCst));
    }
}
