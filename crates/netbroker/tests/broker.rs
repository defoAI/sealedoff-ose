// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs the broker against a guest that is made of a second TCP/IP stack.
//!
//! DHCP, DNS and TCP go through the broker as from a real Space. The Mac's side is a local echo
//! server and a resolver with fixed answers. No VM is involved.
//!
//! Where it fits:
//! - Tests everything in `src/broker/` from outside, with the names, UDP and stand-ins beside it.
//!   Parts that can be tested alone have tests in their own files.

use sealedoff_netbroker::*;
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::phy::{self, Device, DeviceCapabilities, Medium};
use smoltcp::socket::{dhcpv4, tcp, udp};
use smoltcp::time::Instant;
use smoltcp::wire::*;
use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

/// The guest's network card: a queue of frames in each direction.
#[derive(Default)]
struct Wire {
    rx: VecDeque<Vec<u8>>,
    tx: VecDeque<Vec<u8>>,
}
/// One frame for the guest's stack to read.
struct Rx(Vec<u8>);
/// The right of the guest's stack to send one frame.
struct Tx<'a>(&'a mut VecDeque<Vec<u8>>);
impl phy::RxToken for Rx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.0)
    }
}
impl phy::TxToken for Tx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut b = vec![0; len];
        let r = f(&mut b);
        self.0.push_back(b);
        r
    }
}
impl Device for Wire {
    type RxToken<'a> = Rx;
    type TxToken<'a> = Tx<'a>;
    fn receive(&mut self, _: Instant) -> Option<(Rx, Tx<'_>)> {
        let f = self.rx.pop_front()?;
        Some((Rx(f), Tx(&mut self.tx)))
    }
    fn transmit(&mut self, _: Instant) -> Option<Tx<'_>> {
        Some(Tx(&mut self.tx))
    }
    fn capabilities(&self) -> DeviceCapabilities {
        let mut c = DeviceCapabilities::default();
        c.medium = Medium::Ethernet;
        c.max_transmission_unit = 1514;
        c
    }
}

/// Sends every TCP connection to the local echo server and not to the internet.
struct ToEcho(SocketAddrV4);
impl Connector for ToEcho {
    fn connect(&self, _dst: SocketAddrV4) -> std::io::Result<TcpStream> {
        TcpStream::connect(self.0)
    }
}

/// Answers a few names with fixed addresses, e.g. example.test with 203.0.113.7 (TEST-NET-3).
struct Stub;
impl Resolver for Stub {
    fn resolve_a(&self, name: &str) -> Vec<Ipv4Addr> {
        match name {
            "example.test" | "www.example.test" => vec![Ipv4Addr::new(203, 0, 113, 7)],
            "evil.test" => vec![Ipv4Addr::new(198, 51, 100, 9)],
            // A proxy app on the Mac in "fake IP" mode answers from 198.18.0.0/15.
            "proxied.test" => vec![Ipv4Addr::new(198, 18, 0, 5)],
            // `getaddrinfo` does the same with an address that is asked for as a name.
            "198.18.0.5" => vec![Ipv4Addr::new(198, 18, 0, 5)],
            // The Mac's resolver knows names of the local network (split DNS, `/etc/hosts`).
            "intranet.test" => vec![Ipv4Addr::new(10, 0, 0, 5)],
            "router.test" => vec![Ipv4Addr::new(192, 168, 1, 1), Ipv4Addr::new(203, 0, 113, 8)],
            "printer.local" | "nas" => vec![Ipv4Addr::new(192, 168, 1, 20)],
            // Every subdomain of many.test: one address for an endless number of names.
            n if n.ends_with(".many.test") => vec![Ipv4Addr::new(203, 0, 113, 9)],
            _ => vec![],
        }
    }
}

/// Starts a TCP server on this Mac that sends back what it gets.
fn echo_server() -> SocketAddrV4 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = match l.local_addr().unwrap() {
        std::net::SocketAddr::V4(a) => a,
        _ => unreachable!(),
    };
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            std::thread::spawn(move || {
                let mut s = s;
                let mut r = s.try_clone().unwrap();
                let _ = std::io::copy(&mut r, &mut s);
            });
        }
    });
    addr
}

fn now() -> Instant {
    Instant::from_micros(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_micros() as i64,
    )
}

/// A guest with a network stack of its own, and the broker it is connected to.
struct Guest {
    iface: Interface,
    wire: Wire,
    sockets: SocketSet<'static>,
    dhcp: SocketHandle,
    broker: Broker,
}

impl Guest {
    /// Makes a guest whose broker uses [`Stub`] and [`ToEcho`].
    fn new(policy: Policy) -> Self {
        Self::with(policy, Box::new(Stub), Arc::new(ToEcho(echo_server())))
    }

    /// Makes a guest whose broker has this policy, resolver and connector.
    fn with(
        policy: Policy,
        resolver: Box<dyn Resolver>,
        connector: Arc<dyn Connector + Sync>,
    ) -> Self {
        let mut wire = Wire::default();
        let iface = Interface::new(
            Config::new(HardwareAddress::Ethernet(EthernetAddress([
                2, 0, 0, 0, 0, 2,
            ]))),
            &mut wire,
            now(),
        );
        let mut sockets = SocketSet::new(vec![]);
        let dhcp = sockets.add(dhcpv4::Socket::new());
        let broker = Broker::new(policy, resolver, connector);
        Self {
            iface,
            wire,
            sockets,
            dhcp,
            broker,
        }
    }

    /// Runs one round: the guest's stack, its frames to the broker, the broker, and its frames
    /// back.
    fn step(&mut self) {
        self.iface.poll(now(), &mut self.wire, &mut self.sockets);
        while let Some(f) = self.wire.tx.pop_front() {
            self.broker.push_frame(f);
        }
        self.broker.poll();
        while let Some(f) = self.broker.pop_frame() {
            self.wire.rx.push_back(f);
        }
        if let Some(dhcpv4::Event::Configured(c)) =
            self.sockets.get_mut::<dhcpv4::Socket>(self.dhcp).poll()
        {
            let (addr, router) = (c.address, c.router);
            self.iface.update_ip_addrs(|a| {
                a.clear();
                let _ = a.push(IpCidr::Ipv4(addr));
            });
            if let Some(r) = router {
                let _ = self.iface.routes_mut().add_default_ipv4_route(r);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }

    fn until(&mut self, mut done: impl FnMut(&mut Self) -> bool) -> bool {
        for _ in 0..3000 {
            self.step();
            if done(self) {
                return true;
            }
        }
        false
    }

    fn configured(&mut self) {
        assert!(
            self.until(|g| g.iface.ipv4_addr() == Some(GUEST)),
            "DHCP gave the guest its address"
        );
    }

    /// Returns the broker's complete answer to a question of type `qtype` for `name`.
    fn ask(&mut self, name: &str, qtype: u8) -> Vec<u8> {
        let mut sock = udp::Socket::new(
            udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 4], vec![0; 4096]),
            udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 4], vec![0; 4096]),
        );
        sock.bind(5353).unwrap();
        let h = self.sockets.add(sock);
        let mut q = vec![0x12, 0x34, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0];
        for l in name.split('.') {
            q.push(l.len() as u8);
            q.extend_from_slice(l.as_bytes());
        }
        q.extend_from_slice(&[0, 0, qtype, 0, 1]);
        self.sockets
            .get_mut::<udp::Socket>(h)
            .send_slice(&q, (IpAddress::Ipv4(GATEWAY), 53))
            .unwrap();
        let mut answer = Vec::new();
        assert!(self.until(|g| {
            let mut buf = [0u8; 1500];
            if let Ok((n, _)) = g.sockets.get_mut::<udp::Socket>(h).recv_slice(&mut buf) {
                answer = buf[..n].to_vec();
                true
            } else {
                false
            }
        }));
        self.sockets.remove(h);
        answer
    }

    /// Asks for the addresses of `name`. Returns the answer's code (0, or 3 for no such name) and
    /// the addresses.
    fn resolve(&mut self, name: &str) -> (u8, Vec<Ipv4Addr>) {
        let answer = self.ask(name, 1);
        let rcode = answer[3] & 0x0f;
        let n = u16::from_be_bytes([answer[6], answer[7]]) as usize;
        let ips = (0..n)
            .map(|i| {
                let at = answer.len() - (n - i) * 16 + 12;
                Ipv4Addr::new(answer[at], answer[at + 1], answer[at + 2], answer[at + 3])
            })
            .collect();
        (rcode, ips)
    }

    /// Connects to port 80 of `dst`, sends `msg` and returns what came back; `None` if it was
    /// refused.
    fn round_trip(&mut self, dst: Ipv4Addr, msg: &[u8]) -> Option<Vec<u8>> {
        let mut sock = tcp::Socket::new(
            tcp::SocketBuffer::new(vec![0; 65536]),
            tcp::SocketBuffer::new(vec![0; 65536]),
        );
        sock.connect(
            self.iface.context(),
            (IpAddress::Ipv4(dst), 80),
            49152 + (msg.len() % 10_000) as u16,
        )
        .unwrap();
        let h = self.sockets.add(sock);
        let opened = self.until(|g| {
            let s = g.sockets.get_mut::<tcp::Socket>(h);
            s.may_send() || s.state() == tcp::State::Closed
        });
        if !opened || self.sockets.get_mut::<tcp::Socket>(h).state() == tcp::State::Closed {
            self.sockets.remove(h);
            return None;
        }
        self.sockets
            .get_mut::<tcp::Socket>(h)
            .send_slice(msg)
            .unwrap();
        let mut got = Vec::new();
        self.until(|g| {
            let s = g.sockets.get_mut::<tcp::Socket>(h);
            let mut buf = [0u8; 4096];
            while let Ok(n) = s.recv_slice(&mut buf) {
                if n == 0 {
                    break;
                }
                got.extend_from_slice(&buf[..n]);
            }
            got.len() >= msg.len()
        });
        self.sockets.get_mut::<tcp::Socket>(h).close();
        Some(got)
    }
}

#[test]
fn direct_dhcp_dns_and_tcp_through_the_broker() {
    let mut g = Guest::new(Policy::Direct);
    g.configured();
    assert_eq!(
        g.resolve("example.test"),
        (0, vec![Ipv4Addr::new(203, 0, 113, 7)])
    );
    let msg = b"GET / HTTP/1.1\r\nHost: example.test\r\n\r\n";
    assert_eq!(
        g.round_trip(Ipv4Addr::new(203, 0, 113, 7), msg).as_deref(),
        Some(&msg[..])
    );
    assert_eq!(g.broker.counters().opened.load(Relaxed), 1);
    // Another thread can read how much went in each direction.
    let c = g.broker.counters();
    use std::sync::atomic::Ordering::Relaxed;
    assert_eq!(
        c.up.load(Relaxed),
        msg.len() as u64,
        "the guest's request, out"
    );
    assert_eq!(c.down.load(Relaxed), msg.len() as u64, "the echo, back in");
    assert_eq!(c.refused.load(Relaxed), 0);
}

#[test]
fn a_big_transfer_arrives_intact() {
    let mut g = Guest::new(Policy::Direct);
    g.configured();
    let msg: Vec<u8> = (0..60_000u32).map(|i| (i % 251) as u8).collect();
    assert_eq!(g.round_trip(Ipv4Addr::new(203, 0, 113, 7), &msg), Some(msg));
}

#[test]
fn the_lan_and_the_mac_are_never_reachable() {
    let mut g = Guest::new(Policy::Direct);
    g.configured();
    for ip in [
        [192, 168, 1, 1],
        [10, 0, 0, 5],
        [172, 16, 0, 1],
        [127, 0, 0, 1],
        [169, 254, 1, 1],
        [100, 64, 0, 1],
    ] {
        let ip = Ipv4Addr::from(ip);
        assert_eq!(g.round_trip(ip, b"x"), None, "{ip} must be refused");
    }
    assert!(g.broker.counters().refused.load(Relaxed) >= 6);
}

#[test]
fn an_allowlist_hides_other_names_and_their_addresses() {
    let mut g = Guest::new(Policy::Allowlist(vec!["example.test".into()]));
    g.configured();
    assert_eq!(
        g.resolve("evil.test"),
        (3, vec![]),
        "NXDOMAIN for names not on the list"
    );
    // Knowing an address is not enough: only addresses that the broker's DNS gave out are allowed.
    assert_eq!(g.round_trip(Ipv4Addr::new(198, 51, 100, 9), b"x"), None);
    assert_eq!(
        g.resolve("www.example.test"),
        (0, vec![Ipv4Addr::new(203, 0, 113, 7)]),
        "subdomains count"
    );
    assert_eq!(
        g.round_trip(Ipv4Addr::new(203, 0, 113, 7), b"bank")
            .as_deref(),
        Some(&b"bank"[..])
    );
    // What was refused is kept for the app to show: the name asked for and the address tried.
    let c = g.broker.counters();
    assert!(c.refused.load(std::sync::atomic::Ordering::Relaxed) >= 2);
    let recent: Vec<String> = c.recent_refused.lock().unwrap().iter().cloned().collect();
    assert!(recent.contains(&"evil.test".to_string()), "{recent:?}");
    assert!(recent.contains(&"198.51.100.9".to_string()), "{recent:?}");
}

#[test]
fn refused_names_are_cleaned_and_only_the_last_few_kept() {
    let mut g = Guest::new(Policy::Allowlist(vec![]));
    g.configured();
    for i in 0..12 {
        g.resolve(&format!("n{i}.test"));
    }
    let c = g.broker.counters();
    let recent: Vec<String> = c.recent_refused.lock().unwrap().iter().cloned().collect();
    assert_eq!(recent.len(), RECENT_REFUSED);
    assert_eq!(recent.last().map(String::as_str), Some("n11.test"));
    assert!(recent.iter().all(|n| n.len() <= 64
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-_:".contains(c))));
}

#[test]
fn forbidden_ranges_are_what_nw_2_says() {
    for ip in [
        "192.168.0.1",
        "10.1.2.3",
        "172.31.255.255",
        "127.0.0.1",
        "169.254.169.254",
        "100.100.100.100",
        "224.0.0.1",
        "255.255.255.255",
        // "This network", macOS's CLAT, proxy apps' fake-IP range, 6to4 relays.
        "0.1.2.3",
        "192.0.0.2",
        "198.18.0.1",
        "198.19.255.254",
        "192.88.99.1",
    ] {
        assert!(is_forbidden(ip.parse().unwrap()), "{ip}");
    }
    for ip in [
        "1.1.1.1",
        "93.184.216.34",
        "203.0.113.7",
        "198.20.0.1",
        "192.0.1.1",
    ] {
        assert!(!is_forbidden(ip.parse().unwrap()), "{ip}");
    }
}

/// The Mac's own addresses are never reachable, whatever they are.
#[test]
fn the_mac_s_own_addresses_are_never_reachable() {
    let mine: Vec<Ipv4Addr> = this_mac_links().iter().map(|l| l.addr).collect();
    assert!(mine.contains(&Ipv4Addr::LOCALHOST), "{mine:?}");
    let mut g = Guest::new(Policy::Direct);
    g.configured();
    for ip in mine {
        assert!(is_near_this_mac(ip));
        assert_eq!(g.round_trip(ip, b"x"), None, "{ip} must be refused");
    }
}

/// A network that gives its machines public addresses is still the local network. The mask of a
/// point-to-point link (a VPN app on the Mac) only closes the link's own address.
#[test]
fn a_local_network_with_public_addresses_is_not_reachable() {
    /// Stands in for a Mac with these interfaces.
    fn near(ip: Ipv4Addr) -> bool {
        let link = |addr: [u8; 4], mask: [u8; 4], shared| Link {
            addr: addr.into(),
            mask: mask.into(),
            shared,
        };
        is_near(
            ip,
            &[
                link([127, 0, 0, 1], [255, 0, 0, 0], false),
                // A campus network: 203.0.113.0/25.
                link([203, 0, 113, 20], [255, 255, 255, 128], true),
                // A VPN app's utun whose mask covers everything, and one whose mask covers half of
                // it.
                link([198, 51, 100, 1], [0, 0, 0, 0], false),
                link([198, 51, 100, 2], [128, 0, 0, 0], false),
                // An interface with an empty mask says nothing about its network.
                link([192, 0, 2, 1], [0, 0, 0, 0], true),
            ],
        )
    }
    let mut g = Guest::new(Policy::Direct);
    g.broker.set_near(near);
    g.configured();
    for ip in [
        [203, 0, 113, 7],
        [203, 0, 113, 20],
        [203, 0, 113, 127],
        [198, 51, 100, 1],
        [198, 51, 100, 2],
    ] {
        let ip = Ipv4Addr::from(ip);
        assert_eq!(g.round_trip(ip, b"x"), None, "{ip} must be refused");
    }
    // Names with addresses in it are treated as names of the local network.
    assert_eq!(g.resolve("example.test"), (3, vec![]));
    // Everything else can still be reached.
    assert_eq!(
        g.resolve("evil.test"),
        (0, vec![Ipv4Addr::new(198, 51, 100, 9)])
    );
    for ip in [[203, 0, 113, 128], [198, 51, 100, 9], [9, 9, 9, 9]] {
        let ip = Ipv4Addr::from(ip);
        assert_eq!(g.round_trip(ip, b"ok").as_deref(), Some(&b"ok"[..]), "{ip}");
    }

    // A VPN gateway sends no UDP to a server on that network either.
    let server = SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 7), 51820);
    let mut g = Guest::new(Policy::Endpoints(vec![(server, Transport::Udp)]));
    g.broker.set_near(near);
    let map = std::collections::HashMap::from([(server, udp_echo())]);
    g.broker
        .set_udp_connector(Arc::new(stand_ins::MappedUdp(map)));
    g.configured();
    assert_eq!(g.udp_round_trip(server, b"x"), None);
}

/// The system's list of this Mac's interfaces is read correctly.
#[test]
fn the_mac_s_interfaces_are_read_with_their_masks() {
    let links = this_mac_links();
    let lo = links.iter().find(|l| l.addr == Ipv4Addr::LOCALHOST);
    assert_eq!(
        lo,
        Some(&Link {
            addr: Ipv4Addr::LOCALHOST,
            mask: Ipv4Addr::new(255, 0, 0, 0),
            shared: false,
        })
    );
    for l in links {
        let mask = u32::from(l.mask);
        assert_eq!(mask.leading_ones() + mask.trailing_zeros(), 32, "{l:?}");
    }
}

/// A Space can't explore the local network through the Mac's resolver: a name whose addresses are
/// all local does not exist for it, local addresses are removed from mixed answers, and mDNS names
/// and single labels are not looked up at all.
#[test]
fn the_mac_s_resolver_does_not_map_the_lan() {
    let mut g = Guest::new(Policy::Direct);
    g.configured();
    assert_eq!(g.resolve("intranet.test"), (3, vec![]));
    assert_eq!(
        g.resolve("router.test"),
        (0, vec![Ipv4Addr::new(203, 0, 113, 8)])
    );
    assert_eq!(g.resolve("printer.local"), (3, vec![]));
    assert_eq!(g.resolve("nas"), (3, vec![]));
    assert_eq!(
        g.resolve("example.test"),
        (0, vec![Ipv4Addr::new(203, 0, 113, 7)])
    );
}

/// A name with only local addresses gets the same bytes as an answer as one that does not exist,
/// for every type of question, so a Space can't list the names of the local network.
#[test]
fn a_local_name_and_a_missing_one_get_the_same_answer() {
    let mut g = Guest::new(Policy::Direct);
    g.configured();
    // The types A, AAAA, TXT, HTTPS and ANY.
    for qtype in [1, 28, 16, 65, 255] {
        let local = g.ask("intranet.test", qtype);
        let missing = g.ask("missing1.test", qtype);
        let rest = |a: &[u8]| [&a[..12], &a[12 + "intranet.test".len() + 2..]].concat();
        assert_eq!(local.len(), missing.len(), "type {qtype}");
        assert_eq!(rest(&local), rest(&missing), "type {qtype}");
    }
    assert_eq!(g.resolve("missing1.test"), (3, vec![]));
}

/// When a gateway is given new rules while it looks a name up, it drops the names that are queued
/// behind that one.
#[test]
fn a_policy_asked_for_during_a_lookup_drops_the_queued_ones() {
    /// Asks for the change of policy during its first lookup, and counts the lookups.
    struct Switching(
        Arc<std::sync::Mutex<Option<PolicySwitch>>>,
        Arc<std::sync::atomic::AtomicUsize>,
    );
    impl Resolver for Switching {
        fn resolve_a(&self, _: &str) -> Vec<Ipv4Addr> {
            self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some(s) = self.0.lock().unwrap().take() {
                s.set(Policy::Allowlist(vec![]));
            }
            vec![]
        }
    }
    let (switch, lookups) = (Arc::default(), Arc::default());
    let mut g = Guest::with(
        Policy::Direct,
        Box::new(Switching(Arc::clone(&switch), Arc::clone(&lookups))),
        Arc::new(Unreachable),
    );
    g.configured();
    *switch.lock().unwrap() = Some(g.broker.switch());
    let mut sock = udp::Socket::new(
        udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 8], vec![0; 4096]),
        udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 8], vec![0; 4096]),
    );
    sock.bind(5353).unwrap();
    for i in 0..8 {
        let q = dns::query_a(&format!("n{i}.test"), i);
        sock.send_slice(&q, (IpAddress::Ipv4(GATEWAY), 53)).unwrap();
    }
    g.sockets.add(sock);
    for _ in 0..200 {
        g.step();
    }
    assert_eq!(lookups.load(std::sync::atomic::Ordering::SeqCst), 1);
}

/// A Mac that can't connect: a firewall holds the connection, or there is no route.
struct Unreachable;
impl Connector for Unreachable {
    fn connect(&self, _dst: SocketAddrV4) -> std::io::Result<TcpStream> {
        std::thread::sleep(std::time::Duration::from_millis(200));
        Err(std::io::ErrorKind::TimedOut.into())
    }
}

#[test]
fn a_failed_mac_connection_resets_the_guest_connection() {
    // When the Mac can't connect, the guest's connection, which the broker has opened already, must
    // be reset. Otherwise the guest's program would wait forever.
    let mut g = Guest::new(Policy::Direct);
    g.broker = Broker::new(Policy::Direct, Box::new(Stub), Arc::new(Unreachable));
    g.configured();
    let mut sock = tcp::Socket::new(
        tcp::SocketBuffer::new(vec![0; 4096]),
        tcp::SocketBuffer::new(vec![0; 4096]),
    );
    sock.connect(
        g.iface.context(),
        (IpAddress::Ipv4(Ipv4Addr::new(203, 0, 113, 7)), 443),
        50000,
    )
    .unwrap();
    let h = g.sockets.add(sock);
    assert!(g.until(|g| g.sockets.get_mut::<tcp::Socket>(h).may_send()));
    g.sockets
        .get_mut::<tcp::Socket>(h)
        .send_slice(b"hello")
        .unwrap();
    assert!(
        g.until(|g| g.sockets.get_mut::<tcp::Socket>(h).state() == tcp::State::Closed),
        "the guest learns the connection is gone"
    );
    assert!(g.until(|g| g.broker.open_flows() == 0));
}

#[test]
fn a_new_policy_applies_to_open_connections_at_once() {
    // SP-4: the policy changes to an empty allowlist, which allows nothing, while a connection is
    // open.
    let mut g = Guest::new(Policy::Direct);
    g.configured();
    let dst = Ipv4Addr::new(203, 0, 113, 7);
    let mut sock = tcp::Socket::new(
        tcp::SocketBuffer::new(vec![0; 4096]),
        tcp::SocketBuffer::new(vec![0; 4096]),
    );
    sock.connect(g.iface.context(), (IpAddress::Ipv4(dst), 80), 40000)
        .unwrap();
    let h = g.sockets.add(sock);
    assert!(g.until(|g| g.sockets.get_mut::<tcp::Socket>(h).may_send()));
    g.broker.set_policy(Policy::Allowlist(vec![]));
    assert!(
        g.until(|g| g.sockets.get_mut::<tcp::Socket>(h).state() == tcp::State::Closed),
        "the open connection is reset"
    );
    assert_eq!(g.resolve("example.test").0, 3, "no name resolves any more");
    assert_eq!(g.round_trip(dst, b"x"), None);
}

#[test]
fn narrowing_an_allowlist_closes_what_it_no_longer_lists() {
    let mut g = Guest::new(Policy::Allowlist(vec![
        "example.test".into(),
        "evil.test".into(),
    ]));
    g.configured();
    g.resolve("example.test");
    g.resolve("evil.test");
    let evil = Ipv4Addr::new(198, 51, 100, 9);
    let good = Ipv4Addr::new(203, 0, 113, 7);
    assert!(g.round_trip(evil, b"x").is_some());
    g.broker
        .set_policy(Policy::Allowlist(vec!["example.test".into()]));
    assert_eq!(g.round_trip(evil, b"x"), None, "its address is closed too");
    assert_eq!(
        g.round_trip(good, b"ok").as_deref(),
        Some(&b"ok"[..]),
        "still listed: still open, without a new lookup"
    );
}

/// Starts a SOCKS5 proxy in the place of Tor. It records what it was asked for and joins every
/// connection to `echo`.
fn socks_to_echo(echo: SocketAddrV4) -> (std::net::SocketAddr, Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{Read, Write};
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let asked = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = asked.clone();
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let log = log.clone();
            std::thread::spawn(move || {
                let mut s = s;
                let mut g = [0u8; 3];
                s.read_exact(&mut g).unwrap();
                s.write_all(&[5, 0]).unwrap();
                let mut h = [0u8; 4];
                s.read_exact(&mut h).unwrap();
                let target = if h[3] == 3 {
                    let mut l = [0u8; 1];
                    s.read_exact(&mut l).unwrap();
                    let mut n = vec![0u8; l[0] as usize];
                    s.read_exact(&mut n).unwrap();
                    String::from_utf8(n).unwrap()
                } else {
                    let mut a = [0u8; 4];
                    s.read_exact(&mut a).unwrap();
                    Ipv4Addr::from(a).to_string()
                };
                let mut port = [0u8; 2];
                s.read_exact(&mut port).unwrap();
                log.lock()
                    .unwrap()
                    .push(format!("{target}:{}", u16::from_be_bytes(port)));
                s.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
                let far = TcpStream::connect(echo).unwrap();
                let mut r = far.try_clone().unwrap();
                let mut w = s.try_clone().unwrap();
                std::thread::spawn(move || {
                    let _ = std::io::copy(&mut r, &mut w);
                });
                let mut far = far;
                let _ = std::io::copy(&mut s, &mut far);
            });
        }
    });
    (addr, asked)
}

/// Makes a guest behind a Tor gateway. Also returns the made-up names, and what the proxy was asked
/// for.
fn tor_gateway(
    policy: Policy,
) -> (
    Guest,
    Arc<names::VirtualNames>,
    Arc<std::sync::Mutex<Vec<String>>>,
) {
    let (proxy, asked) = socks_to_echo(echo_server());
    let v = Arc::new(names::VirtualNames::new());
    let g = Guest::with(
        policy,
        Box::new(names::VirtualResolver(v.clone())),
        Arc::new(names::SocksConnector::new(proxy, v.clone())),
    );
    (g, v, asked)
}

#[test]
fn a_tor_gateway_answers_made_up_addresses_and_connects_by_name() {
    let (mut g, v, asked) = tor_gateway(Policy::Direct);
    g.configured();
    let (rcode, ips) = g.resolve("check.torproject.org");
    assert_eq!(rcode, 0);
    assert_eq!(ips.len(), 1);
    assert!(
        names::VirtualNames::in_range(ips[0]),
        "{:?} is made up",
        ips[0]
    );
    let onion = g
        .resolve("duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad.onion")
        .1[0];
    assert_eq!(
        g.round_trip(ips[0], b"through tor").as_deref(),
        Some(&b"through tor"[..])
    );
    assert_eq!(
        g.round_trip(onion, b"onion").as_deref(),
        Some(&b"onion"[..])
    );
    let asked = asked.lock().unwrap().clone();
    // The proxy was asked for the names, on the port `round_trip` uses, and never for an address.
    assert_eq!(
        asked,
        vec![
            "check.torproject.org:80".to_string(),
            "duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad.onion:80".to_string()
        ]
    );
    assert_eq!(v.lookups.load(std::sync::atomic::Ordering::Relaxed), 2);
}

#[test]
fn made_up_addresses_nobody_was_given_and_the_lan_stay_closed_behind_tor() {
    let (mut g, _v, asked) = tor_gateway(Policy::Direct);
    g.configured();
    for ip in [[10, 192, 0, 77], [192, 168, 1, 1], [127, 0, 0, 1]] {
        assert_eq!(g.round_trip(Ipv4Addr::from(ip), b"x"), None);
    }
    assert!(
        asked.lock().unwrap().is_empty(),
        "nothing reached the proxy"
    );
}

#[test]
fn a_strict_space_behind_tor_still_reaches_only_its_sites() {
    let (mut g, _v, asked) = tor_gateway(Policy::Allowlist(vec!["bank.test".into()]));
    g.configured();
    assert_eq!(g.resolve("evil.test"), (3, vec![]));
    let bank = g.resolve("www.bank.test").1[0];
    assert_eq!(g.round_trip(bank, b"ok").as_deref(), Some(&b"ok"[..]));
    assert_eq!(
        g.round_trip(Ipv4Addr::new(9, 9, 9, 9), b"x"),
        None,
        "raw addresses refused"
    );
    assert_eq!(
        asked.lock().unwrap().clone(),
        vec!["www.bank.test:80".to_string()]
    );
}

#[test]
fn addresses_only_answers_no_names() {
    let mut g = Guest::new(Policy::Addresses);
    g.configured();
    assert_eq!(g.resolve("example.test"), (3, vec![]));
    let msg = b"tor relay";
    assert_eq!(
        g.round_trip(Ipv4Addr::new(203, 0, 113, 7), msg).as_deref(),
        Some(&msg[..])
    );
    assert_eq!(g.round_trip(Ipv4Addr::new(192, 168, 1, 1), b"x"), None);
    let c = g.broker.counters();
    assert_eq!(c.opened.load(std::sync::atomic::Ordering::Relaxed), 1);
}

#[test]
fn an_appliance_in_front_of_another_carries_its_made_up_addresses_on() {
    // A Tor gateway is behind this broker, so the 10.192.x addresses are that gateway's and not a
    // local network.
    let mut g = Guest::new(Policy::Direct);
    g.configured();
    let made_up = Ipv4Addr::new(10, 192, 0, 1);
    assert_eq!(g.round_trip(made_up, b"x"), None, "refused unless told");
    g.broker.pass_made_up(true);
    assert_eq!(g.round_trip(made_up, b"tor").as_deref(), Some(&b"tor"[..]));
    // The other private addresses stay closed.
    assert_eq!(g.round_trip(Ipv4Addr::new(10, 0, 0, 5), b"x"), None);
    assert_eq!(g.round_trip(Ipv4Addr::new(192, 168, 1, 1), b"x"), None);
}

impl Guest {
    /// Sends `msg` over UDP from the guest's port 40001 to `dst`, and returns what came back within
    /// a second.
    fn udp_round_trip(&mut self, dst: SocketAddrV4, msg: &[u8]) -> Option<(SocketAddrV4, Vec<u8>)> {
        let mut sock = udp::Socket::new(
            udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 4], vec![0; 4096]),
            udp::PacketBuffer::new(vec![udp::PacketMetadata::EMPTY; 4], vec![0; 4096]),
        );
        sock.bind(40001).unwrap();
        let h = self.sockets.add(sock);
        self.sockets
            .get_mut::<udp::Socket>(h)
            .send_slice(msg, (IpAddress::Ipv4(*dst.ip()), dst.port()))
            .unwrap();
        let mut got = None;
        for _ in 0..1000 {
            self.step();
            let mut buf = [0u8; 2048];
            if let Ok((n, meta)) = self.sockets.get_mut::<udp::Socket>(h).recv_slice(&mut buf) {
                let IpAddress::Ipv4(a) = meta.endpoint.addr;
                got = Some((SocketAddrV4::new(a, meta.endpoint.port), buf[..n].to_vec()));
                break;
            }
        }
        self.sockets.remove(h);
        got
    }
}

/// Starts a UDP server on this Mac that sends back what it gets.
fn udp_echo() -> std::net::SocketAddr {
    let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let a = s.local_addr().unwrap();
    std::thread::spawn(move || {
        let mut buf = [0u8; 2048];
        while let Ok((n, from)) = s.recv_from(&mut buf) {
            let _ = s.send_to(&buf[..n], from);
        }
    });
    a
}

#[test]
fn a_vpn_appliance_reaches_its_server_over_udp_and_nothing_else() {
    // The VPN's server: a TEST-NET address, which the test maps to a local echo server.
    let server = SocketAddrV4::new(Ipv4Addr::new(198, 51, 100, 7), 51820);
    let elsewhere = SocketAddrV4::new(Ipv4Addr::new(198, 51, 100, 8), 51820);
    let mut map = std::collections::HashMap::new();
    map.insert(server, udp_echo());
    map.insert(elsewhere, udp_echo());
    let mut g = Guest::new(Policy::Endpoints(vec![(server, Transport::Udp)]));
    g.broker
        .set_udp_connector(Arc::new(stand_ins::MappedUdp(map)));
    g.configured();
    let c = g.broker.counters();
    use std::sync::atomic::Ordering::Relaxed;
    let (from, back) = g
        .udp_round_trip(server, b"wireguard handshake")
        .expect("an answer");
    assert_eq!(
        (from, back.as_slice()),
        (server, &b"wireguard handshake"[..])
    );
    assert_eq!(c.opened.load(Relaxed), 1);
    assert!(c.down.load(Relaxed) >= 19);
    // Another address on the same port gets nothing, and is counted as refused.
    assert_eq!(g.udp_round_trip(elsewhere, b"x"), None);
    assert!(c
        .recent_refused
        .lock()
        .unwrap()
        .contains(&"198.51.100.8".to_string()));
    // TCP does not reach the server either, and no names are answered.
    assert_eq!(
        g.round_trip(*server.ip(), b"x"),
        None,
        "port 80 is not the VPN's"
    );
    assert_eq!(g.resolve("example.test"), (3, vec![]));
}

/// A server is only reached over the transport that the VPN's file names.
#[test]
fn a_vpn_s_server_is_reached_over_its_own_transport_only() {
    let server = SocketAddrV4::new(Ipv4Addr::new(198, 51, 100, 7), 80);
    for (transport, tcp, udp) in [(Transport::Tcp, true, false), (Transport::Udp, false, true)] {
        let mut g = Guest::new(Policy::Endpoints(vec![(server, transport)]));
        let map = std::collections::HashMap::from([(server, udp_echo())]);
        g.broker
            .set_udp_connector(Arc::new(stand_ins::MappedUdp(map)));
        g.configured();
        assert_eq!(
            g.round_trip(*server.ip(), b"x").is_some(),
            tcp,
            "{transport:?}"
        );
        assert_eq!(
            g.udp_round_trip(server, b"x").is_some(),
            udp,
            "{transport:?}"
        );
    }
}

/// Inside a VPN gateway the Space can't reach the VPN's own server, by its address or by a name for
/// it, because that connection would go around the tunnel.
#[test]
fn a_vpn_gateway_refuses_the_space_its_server_s_own_address() {
    let server = Ipv4Addr::new(203, 0, 113, 7);
    for policy in [
        Policy::Direct,
        Policy::Allowlist(vec!["example.test".into(), "evil.test".into()]),
    ] {
        let mut g = Guest::new(policy);
        g.broker.close_addresses(vec![server]);
        g.configured();
        assert_eq!(g.resolve("example.test"), (0, vec![server]));
        assert_eq!(g.round_trip(server, b"x"), None);
        assert_eq!(g.broker.counters().opened.load(Relaxed), 0);
        let other = g.resolve("evil.test").1[0];
        assert_eq!(g.round_trip(other, b"ok").as_deref(), Some(&b"ok"[..]));
    }
}

#[test]
fn no_policy_but_a_vpn_s_carries_udp() {
    for policy in [
        Policy::Direct,
        Policy::Addresses,
        Policy::Allowlist(vec!["example.test".into()]),
    ] {
        let mut g = Guest::new(policy.clone());
        let to = SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 7), 443);
        let mut map = std::collections::HashMap::new();
        map.insert(to, udp_echo());
        g.broker
            .set_udp_connector(Arc::new(stand_ins::MappedUdp(map)));
        g.configured();
        assert_eq!(g.udp_round_trip(to, b"quic"), None, "{policy:?}");
    }
}

/// Makes a guest's TCP SYN from `src_port` to `dst`, as one Ethernet frame.
fn syn(src_port: u16, dst: SocketAddrV4) -> Vec<u8> {
    syn_from(GUEST, src_port, dst)
}

/// Makes the same frame with `from` as its source address.
fn syn_from(from: Ipv4Addr, src_port: u16, dst: SocketAddrV4) -> Vec<u8> {
    let src = IpAddress::Ipv4(from);
    let to = IpAddress::Ipv4(*dst.ip());
    let tcp = TcpRepr {
        src_port,
        dst_port: dst.port(),
        control: TcpControl::Syn,
        seq_number: TcpSeqNumber(1),
        ack_number: None,
        window_len: 64240,
        window_scale: None,
        max_seg_size: Some(1460),
        sack_permitted: false,
        sack_ranges: [None, None, None],
        timestamp: None,
        payload: &[],
    };
    let ip = Ipv4Repr {
        src_addr: from,
        dst_addr: *dst.ip(),
        next_header: IpProtocol::Tcp,
        payload_len: tcp.buffer_len(),
        hop_limit: 64,
    };
    let mut buf = vec![0u8; 14 + ip.buffer_len() + tcp.buffer_len()];
    let mut eth = EthernetFrame::new_unchecked(&mut buf);
    eth.set_src_addr(EthernetAddress([0x02, 0, 0, 0, 0, 2]));
    eth.set_dst_addr(GATEWAY_MAC);
    eth.set_ethertype(EthernetProtocol::Ipv4);
    let mut ipp = Ipv4Packet::new_unchecked(eth.payload_mut());
    ip.emit(&mut ipp, &smoltcp::phy::ChecksumCapabilities::default());
    let mut t = TcpPacket::new_unchecked(ipp.payload_mut());
    tcp.emit(
        &mut t,
        &src,
        &to,
        &smoltcp::phy::ChecksumCapabilities::default(),
    );
    buf
}

/// A Mac whose connections get no answer: each attempt takes a while and fails, and the largest
/// number of attempts at the same time is recorded.
struct Slow {
    /// How many attempts are under way, and in `most` the largest number so far.
    now: std::sync::atomic::AtomicUsize,
    most: std::sync::atomic::AtomicUsize,
}
impl Connector for Slow {
    fn connect(&self, _dst: SocketAddrV4) -> std::io::Result<TcpStream> {
        use std::sync::atomic::Ordering::SeqCst;
        let n = self.now.fetch_add(1, SeqCst) + 1;
        self.most.fetch_max(n, SeqCst);
        std::thread::sleep(std::time::Duration::from_millis(300));
        self.now.fetch_sub(1, SeqCst);
        Err(std::io::Error::other("unreachable"))
    }
}

/// A flood of SYNs from one Space opens only a limited number of connections and connecting
/// threads, and refused SYNs are not remembered.
#[test]
fn one_space_cannot_use_up_the_engine_s_connections() {
    use std::sync::atomic::Ordering::SeqCst;
    let slow = Arc::new(Slow {
        now: Default::default(),
        most: Default::default(),
    });
    let mut b = Broker::new(Policy::Direct, Box::new(Stub), slow.clone());
    let public = SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 7), 443);
    for port in 0..2000u16 {
        b.push_frame(syn(10_000 + port, public));
        b.poll();
        while b.pop_frame().is_some() {}
    }
    // Each attempt takes 300 ms, so the flood reaches the limit of connections being made, and
    // stops there.
    assert_eq!(
        b.connecting_flows(),
        MAX_CONNECTING,
        "{} flows",
        b.open_flows()
    );
    assert!(b.open_flows() <= MAX_FLOWS);
    assert!(
        slow.most.load(SeqCst) <= MAX_CONNECTING,
        "{} connects at once",
        slow.most.load(SeqCst)
    );
    assert_eq!(
        b.remembered_syns(),
        b.open_flows(),
        "only SYNs that opened a flow are kept"
    );

    // SYNs to the local network are refused, and nothing is kept about them.
    let mut b = Broker::new(Policy::Direct, Box::new(Stub), slow.clone());
    for port in 0..5000u16 {
        b.push_frame(syn(
            port.wrapping_add(1),
            SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 1), port),
        ));
        b.poll();
        while b.pop_frame().is_some() {}
    }
    assert_eq!(b.open_flows(), 0);
    assert_eq!(b.remembered_syns(), 0);
}

/// A guest that sends faster than its broker runs can't make the queue grow without end.
#[test]
fn the_broker_s_queue_from_the_guest_is_bounded() {
    let mut b = Broker::new(Policy::Direct, Box::new(Stub), Arc::new(Unreachable));
    let lan = SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 1), 80);
    for port in 0..5000u16 {
        b.push_frame(syn(port.wrapping_add(1), lan));
    }
    assert_eq!(b.queued_frames(), MAX_RX_QUEUE);
    assert_eq!(b.stats.frames_in_dropped, 5000 - MAX_RX_QUEUE as u64);
}

/// A guest that asks for its address over and over can't make the queue of answers grow without
/// end. Once the waiting answers are taken, it is answered again.
#[test]
fn the_broker_s_answers_to_dhcp_are_bounded() {
    let mut g = Guest::new(Policy::Direct);
    g.iface.poll(now(), &mut g.wire, &mut g.sockets);
    let question = g.wire.tx.pop_front().expect("a guest starts by asking");
    let answers = |g: &mut Guest| {
        for _ in 0..5000 {
            g.broker.push_frame(question.clone());
        }
        std::iter::from_fn(|| g.broker.pop_frame()).count()
    };
    assert_eq!(answers(&mut g), MAX_RX_QUEUE);
    assert_eq!(answers(&mut g), MAX_RX_QUEUE);
}

/// When a broker has no room for another address, the oldest answer makes room for the newest. So a
/// name is always reachable after it was looked up, even with a proxy app that makes up a new
/// address for each name.
#[test]
fn the_newest_name_opens_however_many_came_before() {
    /// Answers each name `x<n>.…` with an address of its own.
    struct EachItsOwn;
    impl Resolver for EachItsOwn {
        fn resolve_a(&self, name: &str) -> Vec<Ipv4Addr> {
            let n: u32 = name.split('.').next().unwrap()[1..].parse().unwrap();
            vec![Ipv4Addr::from(u32::from(Ipv4Addr::new(198, 18, 0, 0)) + n)]
        }
    }
    for policy in [Policy::Direct, Policy::Allowlist(vec!["many.test".into()])] {
        let mut g = Guest::with(
            policy,
            Box::new(EachItsOwn),
            Arc::new(ToEcho(echo_server())),
        );
        g.configured();
        for n in 1..=MAX_ALLOWED_ADDRESSES as u32 + 1 {
            assert_eq!(g.resolve(&format!("x{n}.many.test")).1.len(), 1, "{n}");
        }
        let newest = u32::from(Ipv4Addr::new(198, 18, 0, 1)) + MAX_ALLOWED_ADDRESSES as u32;
        let said = g.round_trip(newest.into(), b"open");
        assert_eq!(said.as_deref(), Some(&b"open"[..]));
    }
}

/// Random subdomains of an allowed name don't make the allowlist's memory grow without end, and the
/// address they share stays reachable.
#[test]
fn an_allowlist_s_memory_of_names_is_bounded() {
    let mut g = Guest::new(Policy::Allowlist(vec!["many.test".into()]));
    g.configured();
    for i in 0..300 {
        let (rcode, ips) = g.resolve(&format!("x{i}.many.test"));
        assert_eq!((rcode, ips), (0, vec![Ipv4Addr::new(203, 0, 113, 9)]));
    }
    assert!(
        g.broker.allowed_names() <= MAX_NAMES_PER_ADDRESS,
        "{}",
        g.broker.allowed_names()
    );
}

/// When a proxy app on the Mac answers names with fake addresses (198.18.0.0/15), a Space reaches
/// what it asked for by name, and nothing else in that range.
#[test]
fn a_proxy_app_s_fake_addresses_work_only_for_names_asked() {
    let mut g = Guest::new(Policy::Direct);
    g.configured();
    assert_eq!(
        g.round_trip(Ipv4Addr::new(198, 18, 0, 5), b"x"),
        None,
        "not asked yet"
    );
    assert_eq!(
        g.resolve("proxied.test"),
        (0, vec![Ipv4Addr::new(198, 18, 0, 5)])
    );
    assert_eq!(
        g.round_trip(Ipv4Addr::new(198, 18, 0, 5), b"via proxy")
            .as_deref(),
        Some(&b"via proxy"[..])
    );
    assert_eq!(
        g.round_trip(Ipv4Addr::new(198, 18, 0, 6), b"x"),
        None,
        "never answered"
    );
}

/// Asking for an address as if it were a name allows nothing. The Mac's own address in that range
/// stays closed even when the Mac's resolver gave it as an answer.
#[test]
fn an_address_asked_as_a_name_and_the_mac_s_own_open_nothing() {
    let ip = Ipv4Addr::new(198, 18, 0, 5);
    let mut g = Guest::new(Policy::Direct);
    g.configured();
    assert_eq!(g.resolve("198.18.0.5"), (3, vec![]));
    assert_eq!(g.round_trip(ip, b"x"), None);

    g.broker.set_near(|ip| ip == Ipv4Addr::new(198, 18, 0, 5));
    assert_eq!(g.resolve("proxied.test"), (3, vec![]));
    assert_eq!(g.round_trip(ip, b"x"), None);
}

/// A SYN that arrives while the queue is full is dropped before it can open a connection.
#[test]
fn a_syn_dropped_for_a_full_queue_opens_nothing() {
    let mut b = Broker::new(Policy::Direct, Box::new(Stub), Arc::new(Unreachable));
    let lan = SocketAddrV4::new(Ipv4Addr::new(10, 0, 0, 1), 80);
    for port in 0..MAX_RX_QUEUE as u16 {
        b.push_frame(syn(port + 1, lan));
    }
    b.push_frame(syn(
        60000,
        SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 7), 443),
    ));
    assert_eq!(b.open_flows(), 0);
    assert_eq!(b.remembered_syns(), 0);
}

/// Opens a connection from the guest's `port` to port 80 of `dst`, and waits until it is open.
fn open(g: &mut Guest, dst: Ipv4Addr, port: u16) -> SocketHandle {
    let mut sock = tcp::Socket::new(
        tcp::SocketBuffer::new(vec![0; 4096]),
        tcp::SocketBuffer::new(vec![0; 4096]),
    );
    sock.connect(g.iface.context(), (IpAddress::Ipv4(dst), 80), port)
        .unwrap();
    let h = g.sockets.add(sock);
    assert!(g.until(|g| g.sockets.get_mut::<tcp::Socket>(h).may_send()));
    h
}

#[test]
fn each_open_connection_is_listed_with_the_name_it_was_looked_up_by_and_can_be_closed() {
    // The app lists connections by the name the Space asked for.
    let mut g = Guest::new(Policy::Direct);
    g.configured();
    g.resolve("www.example.test");
    let dst = Ipv4Addr::new(203, 0, 113, 7);
    let h = open(&mut g, dst, 41000);
    g.sockets
        .get_mut::<tcp::Socket>(h)
        .send_slice(b"hello")
        .unwrap();
    assert!(g.until(|g| g.broker.flows().first().is_some_and(|f| f.down == 5)));
    let f = g.broker.flows()[0].clone();
    assert_eq!(f.name.as_deref(), Some("www.example.test"));
    assert_eq!(f.dst, SocketAddrV4::new(dst, 80));
    assert_eq!((f.up, f.down, f.connecting), (5, 5, false));
    assert!(f.opened > 1_700_000_000);
    // Other threads get the list too, updated a few times a second.
    assert!(g.until(|g| g.broker.counters().flows.lock().unwrap().len() == 1));
    // An address the guest never looked up has no name.
    let other = open(&mut g, Ipv4Addr::new(198, 51, 100, 9), 41001);
    assert!(g.until(|g| g.broker.flows().len() == 2));
    assert_eq!(g.broker.flows()[1].name, None);
    assert!(g.broker.close_flow(f.id));
    assert!(
        g.until(|g| g.sockets.get_mut::<tcp::Socket>(h).state() == tcp::State::Closed),
        "the guest's connection is reset"
    );
    assert!(!g.broker.close_flow(999), "no such connection");
    // A closed connection stays in the list for a while, marked as closed, so that a short one can
    // be seen.
    assert!(g.until(|g| {
        let v = g.broker.flows();
        v.iter().filter(|x| !x.closed).count() == 1
            && v.iter()
                .any(|x| x.closed && x.id == f.id && x.name.as_deref() == Some("www.example.test"))
    }));
    assert!(
        g.sockets.get_mut::<tcp::Socket>(other).may_send(),
        "the other one stays"
    );
}

#[test]
fn a_blocked_name_and_its_subdomains_are_never_answered_or_reached() {
    // The user blocks example.test in this Space.
    let mut g = Guest::new(Policy::Direct);
    g.configured();
    g.resolve("example.test");
    let dst = Ipv4Addr::new(203, 0, 113, 7);
    let h = open(&mut g, dst, 42000);
    g.broker.set_rules(blocking(&["example.test"]));
    assert!(
        g.until(|g| g.sockets.get_mut::<tcp::Socket>(h).state() == tcp::State::Closed),
        "its open connection is reset"
    );
    assert_eq!(g.resolve("example.test").0, 3, "the name does not exist");
    assert_eq!(g.resolve("www.example.test").0, 3, "nor its subdomains");
    assert_eq!(g.round_trip(dst, b"x"), None, "its address is refused too");
    assert_eq!(
        g.resolve("evil.test"),
        (0, vec![Ipv4Addr::new(198, 51, 100, 9)]),
        "other names are not affected"
    );
    assert!(g
        .round_trip(Ipv4Addr::new(198, 51, 100, 9), b"ok")
        .is_some());
    g.broker.set_rules(blocking(&[]));
    assert_eq!(g.resolve("example.test").0, 0, "unblocked");
    assert!(g.round_trip(dst, b"again").is_some());
}

#[test]
fn names_kept_for_the_screen_are_plain_host_names() {
    use sealedoff_netbroker::{clean_host_name, on_list};
    assert_eq!(
        clean_host_name("News.Example.ORG."),
        Some("news.example.org".into())
    );
    for bad in [
        "",
        "a..b",
        "-a.b",
        "a b.c",
        "a\nb",
        "x".repeat(254).as_str(),
        "<script>",
    ] {
        assert_eq!(clean_host_name(bad), None, "{bad:?}");
    }
    let b = vec!["example.test".to_string()];
    assert!(on_list(&b, "example.test") && on_list(&b, "a.b.example.test"));
    assert!(!on_list(&b, "notexample.test") && !on_list(&b, "example.test.evil"));
}

/// macOS announces its leased address with an ARP request for that address, and gives up the
/// network as a conflict if anyone answers. The broker answers ARP for every address, the gateway's
/// included, except the guest's own.
#[test]
fn the_broker_never_claims_the_guest_s_own_address() {
    let mac = EthernetAddress([0x02, 0, 0, 0, 0, 0x22]);
    let arp = |sender: Ipv4Addr, target: Ipv4Addr| {
        let repr = ArpRepr::EthernetIpv4 {
            operation: ArpOperation::Request,
            source_hardware_addr: mac,
            source_protocol_addr: sender,
            target_hardware_addr: EthernetAddress([0; 6]),
            target_protocol_addr: target,
        };
        let mut buf = vec![0u8; 14 + repr.buffer_len()];
        let mut eth = EthernetFrame::new_unchecked(&mut buf);
        eth.set_src_addr(mac);
        eth.set_dst_addr(EthernetAddress::BROADCAST);
        eth.set_ethertype(EthernetProtocol::Arp);
        repr.emit(&mut ArpPacket::new_unchecked(eth.payload_mut()));
        buf
    };
    let replies = |b: &mut Broker| {
        b.poll();
        let mut n = 0;
        while let Some(f) = b.pop_frame() {
            let eth = EthernetFrame::new_checked(&f[..]).unwrap();
            if eth.ethertype() == EthernetProtocol::Arp {
                n += 1;
            }
        }
        n
    };
    let mut b = Broker::new(Policy::Direct, Box::new(Stub), Arc::new(Unreachable));
    // The guest's announcement, with its own address as sender and target, gets no answer.
    b.push_frame(arp(GUEST, GUEST));
    assert_eq!(replies(&mut b), 0, "the guest's announcement");
    // The guest's question for the gateway is answered.
    b.push_frame(arp(GUEST, GATEWAY));
    assert_eq!(replies(&mut b), 1, "the gateway");
}

/// The guest has one address, and a packet that claims another source is dropped. Without that, a
/// SYN from 0.0.0.0 would make the TCP/IP stack panic, and end the app that runs every Space.
#[test]
fn a_packet_from_an_address_the_guest_does_not_have_is_dropped() {
    /// An address that the policies in this test allow.
    const PUBLIC: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 7);
    for policy in [
        Policy::Direct,
        Policy::Allowlist(vec!["example.test".into()]),
    ] {
        let mut b = Broker::new(
            policy.clone(),
            Box::new(Stub),
            Arc::new(ToEcho(echo_server())),
        );
        for from in [
            Ipv4Addr::UNSPECIFIED,
            Ipv4Addr::BROADCAST,
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::new(224, 0, 0, 1),
            Ipv4Addr::new(10, 88, 0, 255),
            GATEWAY,
            PUBLIC,
        ] {
            for dst in [PUBLIC, GATEWAY] {
                b.push_frame(syn_from(from, 4000, SocketAddrV4::new(dst, 80)));
                b.poll();
                assert!(b.pop_frame().is_none(), "{policy:?}: {from} to {dst}");
                assert!(b.flows().is_empty(), "{policy:?}: {from} to {dst}");
            }
        }
    }
}

/// Whatever a Space sends, and whatever a DNS server answers, is read without a panic and within
/// the limits. The random numbers start from a fixed seed, so every run tries the same input.
#[test]
fn rubbish_from_a_space_never_hurts() {
    let mut seed = 0x5ea1_ed0f_u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize
    };
    let allowed = "example.test".to_string();
    let mut b = Broker::new(
        Policy::Allowlist(vec![allowed]),
        Box::new(Stub),
        Arc::new(Unreachable),
    );
    let site = SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 7), 443);
    let dns = SocketAddrV4::new(GATEWAY, 53);
    let query = dns::query_a("www.example.test", 7);
    let from = SocketAddrV4::new(GUEST, 5353);
    let good = [
        syn(40_000, site),
        datagrams::frame(GATEWAY_MAC, from, dns, &query),
        datagrams::frame(GATEWAY_MAC, from, site, b"quic"),
        dns::respond(&dns::parse(&query).unwrap(), &[*site.ip()], true),
    ];
    let mut reader = frames::FrameReader::new();
    for i in 0..200_000 {
        let mut bytes = good[next() % good.len()].clone();
        if i % 4 == 0 {
            bytes = (0..next() % 200).map(|_| next() as u8).collect();
        }
        for _ in 0..next() % 5 {
            let n = bytes.len().max(1);
            match bytes.get_mut(next() % n) {
                Some(b) => *b = next() as u8,
                None => bytes.push(next() as u8),
            }
        }
        if i % 7 == 0 {
            bytes.truncate(next() % (bytes.len() + 1));
        }
        let _ = dns::parse(&bytes);
        let _ = dns::answers_a(&bytes, 7);
        let _ = filter::classify(&bytes);
        let _ = filter::arp_answer(&bytes);
        reader.push(&bytes);
        if reader.next_frame().is_err() {
            reader = frames::FrameReader::new();
        }
        b.push_frame(bytes);
        if i % 50 == 0 {
            b.poll();
            while b.pop_frame().is_some() {}
        }
        assert!(b.queued_frames() <= MAX_RX_QUEUE);
        assert!(b.open_flows() <= MAX_FLOWS && b.remembered_syns() <= MAX_FLOWS);
        assert!(b.allowed_names() <= MAX_ALLOWED_ADDRESSES * MAX_NAMES_PER_ADDRESS);
    }
    let seen = b.counters();
    assert!(seen.names.load(Relaxed) > 0, "some got as far as an answer");
    assert!(seen.opened.load(Relaxed) > 0, "and some as a connection");
}

/// Connects the guest to `port` at the broker's own address. Returns the connection, or `None` if it was
/// refused.
fn to_gateway(g: &mut Guest, port: u16, from: u16) -> Option<SocketHandle> {
    let mut sock = tcp::Socket::new(
        tcp::SocketBuffer::new(vec![0; 65536]),
        tcp::SocketBuffer::new(vec![0; 65536]),
    );
    sock.connect(g.iface.context(), (IpAddress::Ipv4(GATEWAY), port), from)
        .unwrap();
    let h = g.sockets.add(sock);
    g.until(|g| {
        let s = g.sockets.get_mut::<tcp::Socket>(h);
        s.may_send() || s.state() == tcp::State::Closed
    });
    let open = g.sockets.get_mut::<tcp::Socket>(h).may_send();
    open.then_some(h)
}

/// Serves Git with an echo that keeps count, and never reaches the network.
fn echo_git(count: &Arc<std::sync::atomic::AtomicUsize>) -> sealedoff_netbroker::Serve {
    let count = count.clone();
    use std::io::{Read, Write};
    Arc::new(move |fd| {
        count.fetch_add(1, Relaxed);
        std::thread::spawn(move || {
            let mut s = std::os::unix::net::UnixStream::from(fd);
            let mut b = [0; 4096];
            while let Ok(n @ 1..) = s.read(&mut b) {
                if s.write_all(&b[..n]).is_err() {
                    break;
                }
            }
        });
    })
}

#[test]
fn git_is_served_at_one_port_and_only_once_somebody_does() {
    use sealedoff_netbroker::GIT_PORT;
    // Whatever the Space may reach: the address is no part of the internet.
    for policy in [Policy::Direct, Policy::Allowlist(vec![])] {
        let mut g = Guest::new(policy);
        g.configured();
        assert!(
            to_gateway(&mut g, GIT_PORT, 40001).is_none(),
            "off to start with"
        );
        let count = Arc::default();
        g.broker.set_git(Some(echo_git(&count)));
        let h = to_gateway(&mut g, GIT_PORT, 40002).expect("served");
        g.sockets
            .get_mut::<tcp::Socket>(h)
            .send_slice(b"hello")
            .unwrap();
        let mut got = Vec::new();
        assert!(g.until(|g| {
            let mut b = [0; 64];
            if let Ok(n) = g.sockets.get_mut::<tcp::Socket>(h).recv_slice(&mut b) {
                got.extend_from_slice(&b[..n]);
            }
            got == b"hello"
        }));
        for other in [22, 80, 443, GIT_PORT - 1, GIT_PORT + 1] {
            assert!(
                to_gateway(&mut g, other, 41000 + other % 1000).is_none(),
                "{other}"
            );
        }
        assert_eq!(count.load(Relaxed), 1);
        // A new list of websites leaves it open; ending the service doesn't.
        g.broker.set_policy(Policy::Allowlist(vec![]));
        for _ in 0..20 {
            g.step();
        }
        assert!(g.sockets.get_mut::<tcp::Socket>(h).may_send());
        g.broker.set_git(None);
        assert!(g.until(|g| g.sockets.get_mut::<tcp::Socket>(h).state() == tcp::State::Closed));
        assert!(to_gateway(&mut g, GIT_PORT, 40003).is_none());
    }
}

#[test]
fn a_space_can_hold_only_a_few_connections_to_git() {
    let mut g = Guest::new(Policy::Direct);
    g.configured();
    let count = Arc::default();
    g.broker.set_git(Some(echo_git(&count)));
    let open = (0..12)
        .filter(|i| to_gateway(&mut g, sealedoff_netbroker::GIT_PORT, 42000 + i).is_some())
        .count();
    assert_eq!((open, count.load(Relaxed)), (8, 8));
}

/// Returns the rules of a Space: exact ones (`allow example.test 80`), and what happens to the rest.
fn rules(lines: &[&str], reach: &str) -> sealedoff_firewall::Rules {
    let lines: Vec<_> = lines
        .iter()
        .map(|l| {
            let mut w = l.splitn(3, ' ');
            let mut next = || w.next().unwrap();
            serde_json::json!({"action": next(), "to": next(), "ports": next()})
        })
        .collect();
    let rest =
        serde_json::json!({"reach": reach, "allow": [], "block": [], "rules": lines, "every": {}});
    serde_json::from_value(rest).unwrap()
}

/// Whether a connection to `port` of `dst` opens.
fn opens(g: &mut Guest, dst: Ipv4Addr, port: u16, from: u16) -> bool {
    let mut sock = tcp::Socket::new(
        tcp::SocketBuffer::new(vec![0; 4096]),
        tcp::SocketBuffer::new(vec![0; 4096]),
    );
    sock.connect(g.iface.context(), (IpAddress::Ipv4(dst), port), from)
        .unwrap();
    let h = g.sockets.add(sock);
    g.until(|g| {
        let s = g.sockets.get_mut::<tcp::Socket>(h);
        s.may_send() || s.state() == tcp::State::Closed
    });
    let open = g.sockets.get_mut::<tcp::Socket>(h).may_send();
    g.sockets.get_mut::<tcp::Socket>(h).abort();
    g.step();
    g.sockets.remove(h);
    open
}

const EXAMPLE: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 7);
const EVIL: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 9);

#[test]
fn a_firewall_that_blocks_lets_out_only_what_it_allows_and_looks_nothing_else_up() {
    let mut g = Guest::new(Policy::Direct);
    g.broker
        .set_rules(rules(&["allow example.test 80, 8000-8100"], "listed"));
    g.configured();
    assert!(
        !opens(&mut g, EXAMPLE, 80, 41000),
        "an address that was not looked up is no allowed name"
    );
    assert_eq!(g.resolve("evil.test").0, 3, "no other name exists");
    assert_eq!(g.resolve("secret.data.many.test").0, 3);
    assert_eq!(g.resolve("Example.TEST"), (0, vec![EXAMPLE]));
    for (port, open) in [(80, true), (8100, true), (443, false), (8101, false)] {
        assert_eq!(opens(&mut g, EXAMPLE, port, 41100 + port), open, "{port}");
    }
    assert!(!opens(&mut g, EVIL, 80, 41001));
}

#[test]
fn a_blocked_range_holds_whatever_name_leads_there() {
    let mut g = Guest::new(Policy::Direct);
    g.broker
        .set_rules(rules(&["block 203.0.113.0/24 any", "block any 21"], "any"));
    g.configured();
    assert_eq!(g.resolve("example.test"), (0, vec![EXAMPLE]));
    assert_eq!(g.resolve("evil.test"), (0, vec![EVIL]));
    assert!(!opens(&mut g, EXAMPLE, 80, 41000));
    assert!(opens(&mut g, EVIL, 80, 41001) && !opens(&mut g, EVIL, 21, 41002));
}

/// No rule opens the local network or the Mac, not even one that names it.
#[test]
fn a_firewall_never_allows_what_a_space_may_not_reach_anyway() {
    let mut g = Guest::new(Policy::Direct);
    let mut own = rules(
        &["allow 192.168.0.0/16 any", "allow intranet.test any"],
        "listed",
    );
    own.allow = vec!["evil.test".into()];
    g.broker.set_rules(own);
    g.configured();
    assert!(!opens(&mut g, Ipv4Addr::new(192, 168, 1, 1), 80, 41000));
    assert!(!opens(&mut g, Ipv4Addr::LOCALHOST, 80, 41001));
    assert_eq!(g.resolve("intranet.test").0, 3);
    assert_eq!(
        g.resolve("example.test").0,
        3,
        "not on the Space's own list"
    );
    assert_eq!(g.resolve("evil.test").0, 0);
    assert!(opens(&mut g, EVIL, 80, 41002));
}

/// Returns the rules of a Space that reaches any website but these.
fn blocking(names: &[&str]) -> sealedoff_firewall::Rules {
    let mut r = rules(&[], "any");
    r.block = names.iter().map(|n| n.to_string()).collect();
    r
}

/// `example.test` and `www.example.test` have one address, and different rules.
#[test]
fn two_names_with_one_address_keep_their_own_rules() {
    let mut g = Guest::new(Policy::Direct);
    g.broker.set_rules(rules(
        &["allow *.example.test 80", "allow example.test 22"],
        "listed",
    ));
    g.configured();
    g.resolve("example.test");
    assert!(opens(&mut g, EXAMPLE, 22, 41000) && !opens(&mut g, EXAMPLE, 80, 41001));
    g.resolve("www.example.test");
    assert!(opens(&mut g, EXAMPLE, 80, 41002));
    assert!(
        opens(&mut g, EXAMPLE, 22, 41003),
        "in whatever order they are asked"
    );
}

#[test]
fn a_changed_firewall_cuts_what_it_no_longer_allows() {
    let mut g = Guest::new(Policy::Direct);
    g.configured();
    g.resolve("example.test");
    g.resolve("evil.test");
    let kept = open(&mut g, EXAMPLE, 42000);
    let cut = open(&mut g, EVIL, 42001);
    g.broker
        .set_rules(rules(&["allow example.test any"], "listed"));
    assert!(
        g.until(|g| g.sockets.get_mut::<tcp::Socket>(cut).state() == tcp::State::Closed),
        "reset"
    );
    assert!(g.sockets.get_mut::<tcp::Socket>(kept).may_send());
    g.broker.set_rules(rules(&[], "any"));
    assert!(
        g.until(|g| g.resolve("evil.test").0 == 0),
        "and all is open again"
    );
}

/// What the rules say is what happens: firewalls made at random are judged by the code that a
/// screen uses for a try, and then met by a guest that looks names up and connects.
#[test]
fn a_try_says_what_happens_for_firewalls_made_at_random() {
    let mut x = 5u64;
    let mut pick = move |n: usize| {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (x >> 33) as usize % n
    };
    let places = [
        "any",
        "example.test",
        "*.example.test",
        "evil.test",
        "203.0.113.0/24",
        "198.51.100.9",
        "0.0.0.0/1",
    ];
    let ports = ["any", "80", "22, 80", "81-65535"];
    let mut from = 30000;
    let mut met = [0, 0];
    for _ in 0..40 {
        let lines: Vec<String> = (0..pick(4))
            .map(|_| {
                let action = ["allow", "block"][pick(2)];
                let to = places[pick(places.len())];
                format!("{action} {to} {}", ports[pick(ports.len())])
            })
            .collect();
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        let mut lists = rules(&lines, ["any", "listed"][pick(2)]);
        for site in ["example.test", "www.example.test", "evil.test"] {
            match pick(5) {
                0 => lists.allow.push(site.into()),
                1 => lists.block.push(site.into()),
                2 => lists.every.block.push(site.into()),
                _ => {}
            }
        }
        let mut g = Guest::new(Policy::Direct);
        g.broker.set_rules(lists.clone());
        g.configured();
        for (name, ip) in [("www.example.test", EXAMPLE), ("evil.test", EVIL)] {
            let found = lists.may_look_up(name);
            assert_eq!(g.resolve(name).0 == 0, found, "{name}: {lists:?}");
            // A name that was not found gives no address, so an address of its own is tried.
            let names: Vec<String> = found.then(|| name.to_string()).into_iter().collect();
            for port in [22, 80] {
                from += 1;
                let says = sealedoff_firewall::lets_out(&lists, &names, ip, port);
                assert_eq!(
                    opens(&mut g, ip, port, from),
                    says,
                    "{name} {port}: {lists:?}"
                );
                met[usize::from(says)] += 1;
            }
        }
    }
    assert!(met[0] > 20 && met[1] > 20, "both came: {met:?}");
}

/// A loop that sleeps for up to a second must not leave a website blocked for that long after the user
/// has allowed it.
#[test]
fn a_change_wakes_the_loop() {
    let mut b = Broker::new(
        Policy::Direct,
        Box::new(Stub),
        Arc::new(ToEcho(echo_server())),
    );
    let switch = b.switch();
    let ready = |b: &Broker| {
        let mut fds: Vec<_> = b
            .wait_fds()
            .into_iter()
            .map(|fd| libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        // SAFETY: that many initialised entries, and no waiting.
        unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, 0) > 0 }
    };
    assert!(!ready(&b));
    switch.rules(rules(&[], "listed"));
    switch.git(true);
    assert!(ready(&b));
}
