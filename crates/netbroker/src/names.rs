// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Answers names with made-up addresses and connects by name through a SOCKS proxy, which is how a
//! Tor gateway carries a Space's traffic.
//!
//! Nobody near the user may see which names a Space asks for, and no real address may reach the
//! Space. So the name itself travels to Tor, and the Tor exit looks it up. This is also what makes
//! `.onion` names work.
//!
//! How it works:
//! 1. The Space asks the gateway's DNS for a name. [`VirtualResolver`] answers with an address from
//!    10.192.0.0/10 that stands for that name (as with Tor's `AutomapHostsOnResolve`).
//! 2. The Space connects to that address.
//! 3. [`SocksConnector`] finds the name again and asks Tor to connect to the *name*.
//!
//! Where it fits:
//! - The agent gives both to the broker in a Tor gateway (`crates/guest-agent/src/appliance.rs`).
//! - `broker/mod.rs` lets made-up addresses pass only if the resolver handed them out.

use crate::{Connector, Resolver};
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

/// The first and last made-up addresses, in 10.192.0.0/10, which is also Tor's default range.
const FIRST: u32 = u32::from_be_bytes([10, 192, 0, 1]);
const LAST: u32 = u32::from_be_bytes([10, 255, 255, 254]);
/// The most names remembered at once. Beyond it the oldest is forgotten, and its address is not
/// used again before every other address of the range had its turn.
pub const MAX_NAMES: usize = 1 << 16;
/// The shortest time in which all addresses of the range may be used up: twice as long as a DNS
/// answer may be kept. So a Space never holds an answer whose address now stands for another name.
const MIN_ROUND: std::time::Duration = std::time::Duration::from_secs(2 * crate::dns::TTL as u64);

/// The names that were asked for, and the made-up address of each.
#[derive(Default)]
pub struct VirtualNames {
    inner: Mutex<Table>,
    /// How many names were looked up so far, for the gateway's checks.
    pub lookups: AtomicU64,
}

/// The maps between names and addresses.
#[derive(Default)]
struct Table {
    by_name: HashMap<String, Ipv4Addr>,
    by_addr: HashMap<Ipv4Addr, String>,
    /// The addresses in use, oldest first.
    order: VecDeque<Ipv4Addr>,
    /// The address to hand out next, as a number.
    next: u32,
    /// When the addresses were last started again from [`FIRST`].
    round: Option<std::time::Instant>,
}

impl VirtualNames {
    /// Makes an empty table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the made-up address for `name`, which stays the same while the name is remembered.
    ///
    /// Returns `None` when the range would be used up sooner than [`MIN_ROUND`] allows (millions of
    /// new names in a couple of minutes), so that an address never stands for two names while a DNS
    /// answer is still valid.
    pub fn address(&self, name: &str) -> Option<Ipv4Addr> {
        self.address_at(name, std::time::Instant::now())
    }

    /// Does the work of [`Self::address`] for the time `now`, which a test can choose.
    fn address_at(&self, name: &str, now: std::time::Instant) -> Option<Ipv4Addr> {
        self.lookups.fetch_add(1, Ordering::Relaxed);
        let mut t = self.inner.lock().unwrap();
        if let Some(a) = t.by_name.get(name) {
            return Some(*a);
        }
        // The range was used up too quickly: hand out nothing for now.
        let start = *t.round.get_or_insert(now);
        if t.next > LAST && now.duration_since(start) < MIN_ROUND {
            return None;
        }
        // Forget the oldest name if there is no room for another.
        if t.order.len() >= MAX_NAMES {
            if let Some(old) = t.order.pop_front() {
                if let Some(n) = t.by_addr.remove(&old) {
                    t.by_name.remove(&n);
                }
            }
        }
        // Take the next free address. After the last one it starts again from the first, and notes
        // the time.
        let mut n = if t.next < FIRST || t.next > LAST {
            if t.next > LAST {
                t.round = Some(now);
            }
            FIRST
        } else {
            t.next
        };
        while t.by_addr.contains_key(&Ipv4Addr::from(n)) {
            n = if n >= LAST { FIRST } else { n + 1 };
        }
        t.next = n + 1;
        let a = Ipv4Addr::from(n);
        t.by_name.insert(name.to_string(), a);
        t.by_addr.insert(a, name.to_string());
        t.order.push_back(a);
        Some(a)
    }

    /// Returns the name that the made-up address `addr` stands for.
    pub fn name(&self, addr: Ipv4Addr) -> Option<String> {
        self.inner.lock().unwrap().by_addr.get(&addr).cloned()
    }

    /// Returns whether `addr` is in the range of made-up addresses, whether or not it was handed
    /// out.
    pub fn in_range(addr: Ipv4Addr) -> bool {
        (FIRST..=LAST).contains(&u32::from(addr))
    }
}

/// Answers every name with its made-up address.
pub struct VirtualResolver(pub std::sync::Arc<VirtualNames>);

impl Resolver for VirtualResolver {
    fn resolve_a(&self, name: &str) -> Vec<Ipv4Addr> {
        self.0.address(name).into_iter().collect()
    }

    fn is_virtual(&self, addr: Ipv4Addr) -> bool {
        self.0.name(addr).is_some()
    }
}

/// Connects through a SOCKS5 proxy (Tor's `SocksPort`): by name for a made-up address, by address
/// otherwise. It has no way to connect without the proxy.
pub struct SocksConnector {
    pub proxy: SocketAddr,
    pub names: std::sync::Arc<VirtualNames>,
    /// How long Tor may take to build a circuit and reach the site.
    pub timeout: Duration,
    /// How many connections were made (`made`) and how many failed (`refused`), for the gateway's
    /// checks.
    pub made: AtomicU64,
    pub refused: AtomicU64,
}

impl SocksConnector {
    /// Makes a connector for the proxy at `proxy`. `names` is shared with the resolver.
    pub fn new(proxy: SocketAddr, names: std::sync::Arc<VirtualNames>) -> Self {
        Self {
            proxy,
            names,
            timeout: Duration::from_secs(90),
            made: AtomicU64::new(0),
            refused: AtomicU64::new(0),
        }
    }
}

/// The destination of a SOCKS request.
pub enum Target<'a> {
    Name(&'a str),
    Addr(Ipv4Addr),
}

/// Opens a SOCKS5 connection to `target`:`port` over `s`, without authentication. After it
/// succeeds, the stream carries the connection.
pub fn socks5_connect(s: &mut TcpStream, target: Target<'_>, port: u16) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    // Checked before anything is written, because Tor reads a name only up to a NUL.
    if let Target::Name(n) = &target {
        if !n.bytes().all(|b| crate::dns::name_byte(b) || b == b'.') {
            return Err(Error::new(ErrorKind::InvalidInput, "not a host name"));
        }
    }
    // The greeting: version 5, and the one method "no authentication".
    s.write_all(&[5, 1, 0])?;
    let mut hello = [0u8; 2];
    s.read_exact(&mut hello)?;
    if hello != [5, 0] {
        return Err(Error::new(ErrorKind::PermissionDenied, "SOCKS greeting"));
    }
    // The request: connect to a name or an address, and a port.
    let mut req = vec![5, 1, 0];
    match target {
        Target::Name(n) => {
            if n.is_empty() || n.len() > 255 {
                return Err(Error::new(ErrorKind::InvalidInput, "name length"));
            }
            req.push(3);
            req.push(n.len() as u8);
            req.extend_from_slice(n.as_bytes());
        }
        Target::Addr(a) => {
            req.push(1);
            req.extend_from_slice(&a.octets());
        }
    }
    req.extend_from_slice(&port.to_be_bytes());
    s.write_all(&req)?;
    let mut head = [0u8; 4];
    s.read_exact(&mut head)?;
    if head[0] != 5 {
        return Err(Error::new(ErrorKind::InvalidData, "SOCKS reply"));
    }
    if head[1] != 0 {
        let kind = match head[1] {
            // Tor answers 4 for host unreachable, 5 for refused and 6 for TTL expired (its
            // timeout).
            5 => ErrorKind::ConnectionRefused,
            6 => ErrorKind::TimedOut,
            _ => ErrorKind::NotFound,
        };
        return Err(Error::new(kind, format!("SOCKS refused ({})", head[1])));
    }
    // Read the address the proxy bound, which is not needed.
    let rest = match head[3] {
        1 => 4 + 2,
        4 => 16 + 2,
        3 => {
            let mut l = [0u8; 1];
            s.read_exact(&mut l)?;
            l[0] as usize + 2
        }
        _ => return Err(Error::new(ErrorKind::InvalidData, "SOCKS address type")),
    };
    let mut skip = vec![0u8; rest];
    s.read_exact(&mut skip)?;
    Ok(())
}

impl Connector for SocksConnector {
    fn connect(&self, dst: SocketAddrV4) -> std::io::Result<TcpStream> {
        let name = self.names.name(*dst.ip());
        let mut s = TcpStream::connect_timeout(&self.proxy, Duration::from_secs(5))?;
        s.set_read_timeout(Some(self.timeout))?;
        s.set_write_timeout(Some(self.timeout))?;
        let target = match &name {
            Some(n) => Target::Name(n),
            None => Target::Addr(*dst.ip()),
        };
        match socks5_connect(&mut s, target, dst.port()) {
            Ok(()) => {
                self.made.fetch_add(1, Ordering::Relaxed);
                s.set_read_timeout(None)?;
                s.set_write_timeout(None)?;
                Ok(s)
            }
            Err(e) => {
                self.refused.fetch_add(1, Ordering::Relaxed);
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::Arc;

    #[test]
    fn a_name_keeps_its_address_and_addresses_are_never_real() {
        let v = VirtualNames::new();
        let a = v.address("example.org").unwrap();
        assert_eq!(v.address("example.org").unwrap(), a);
        let b = v
            .address("duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad.onion")
            .unwrap();
        assert_ne!(a, b);
        for x in [a, b] {
            assert!(VirtualNames::in_range(x));
            assert!(
                crate::is_forbidden(x),
                "made-up addresses are never real ones"
            );
        }
        assert_eq!(v.name(a).as_deref(), Some("example.org"));
        assert_eq!(v.name(Ipv4Addr::new(10, 192, 9, 9)), None);
        assert_eq!(v.lookups.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn the_oldest_name_goes_when_the_table_is_full() {
        let v = VirtualNames::new();
        let first = v.address("n0.test").unwrap();
        for i in 1..MAX_NAMES {
            v.address(&format!("n{i}.test")).unwrap();
        }
        assert_eq!(v.name(first).as_deref(), Some("n0.test"));
        let next = v.address("one-more.test").unwrap();
        assert_eq!(v.name(first), None, "n0 was forgotten");
        assert_eq!(v.name(next).as_deref(), Some("one-more.test"));
        assert_eq!(v.address("n1.test").unwrap(), v.address("n1.test").unwrap());
    }

    #[test]
    fn an_address_is_not_handed_out_again_within_an_answer_s_ttl() {
        // If the whole range were used up within two minutes, one address would stand for two
        // names.
        let v = VirtualNames::new();
        let t0 = std::time::Instant::now();
        let first = v.address_at("a.test", t0).unwrap();
        v.inner.lock().unwrap().next = LAST + 1;
        assert_eq!(v.address_at("b.test", t0 + Duration::from_secs(30)), None);
        assert_eq!(
            v.address_at("a.test", t0 + Duration::from_secs(30)),
            Some(first)
        );
        let b = v.address_at("b.test", t0 + MIN_ROUND).unwrap();
        assert_ne!(b, first, "a remembered name keeps its address");
        assert_eq!(b, Ipv4Addr::from(FIRST + 1));
    }

    /// Starts a SOCKS5 server that records the request and answers with the code `rep`.
    fn socks_server(rep: u8) -> (SocketAddr, std::sync::mpsc::Receiver<Vec<u8>>) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let mut s = s;
                let mut g = [0u8; 3];
                s.read_exact(&mut g).unwrap();
                s.write_all(&[5, 0]).unwrap();
                let mut head = [0u8; 4];
                s.read_exact(&mut head).unwrap();
                let mut req = head.to_vec();
                let n = match head[3] {
                    1 => 4,
                    3 => {
                        let mut l = [0u8; 1];
                        s.read_exact(&mut l).unwrap();
                        req.push(l[0]);
                        l[0] as usize
                    }
                    _ => 16,
                };
                let mut rest = vec![0u8; n + 2];
                s.read_exact(&mut rest).unwrap();
                req.extend(rest);
                tx.send(req).unwrap();
                s.write_all(&[5, rep, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
                if rep == 0 {
                    s.write_all(b"hello from the far end").unwrap();
                }
            }
        });
        (addr, rx)
    }

    #[test]
    fn made_up_addresses_connect_by_name_others_by_address() {
        let (proxy, rx) = socks_server(0);
        let names = Arc::new(VirtualNames::new());
        let c = SocksConnector::new(proxy, names.clone());
        let a = names.address("check.torproject.org").unwrap();
        let mut s = c.connect(SocketAddrV4::new(a, 443)).unwrap();
        let mut got = vec![0u8; 22];
        s.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"hello from the far end");
        let req = rx.recv().unwrap();
        assert_eq!(&req[..4], &[5, 1, 0, 3]);
        assert_eq!(&req[5..5 + 20], b"check.torproject.org");
        assert_eq!(&req[req.len() - 2..], &443u16.to_be_bytes());

        c.connect(SocketAddrV4::new(Ipv4Addr::new(9, 9, 9, 9), 80))
            .unwrap();
        let req = rx.recv().unwrap();
        assert_eq!(req, vec![5, 1, 0, 1, 9, 9, 9, 9, 0, 80]);
        assert_eq!(c.made.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn a_refusal_from_the_proxy_is_an_error_and_counted() {
        let (proxy, _rx) = socks_server(5);
        let c = SocksConnector::new(proxy, Arc::new(VirtualNames::new()));
        let e = c
            .connect(SocketAddrV4::new(Ipv4Addr::new(9, 9, 9, 9), 80))
            .unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::ConnectionRefused);
        assert_eq!(c.refused.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn no_proxy_means_no_connection() {
        // Nothing listens on this port, and the connector has no other way out.
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let proxy = l.local_addr().unwrap();
        drop(l);
        let c = SocksConnector::new(proxy, Arc::new(VirtualNames::new()));
        assert!(c
            .connect(SocketAddrV4::new(Ipv4Addr::new(9, 9, 9, 9), 80))
            .is_err());
    }
}
