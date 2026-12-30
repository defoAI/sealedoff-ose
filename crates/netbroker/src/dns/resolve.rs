// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Looks names up: through the Mac's own resolver, or by asking DNS servers directly.
//!
//! An appliance asks directly. The C library also asks for IPv6 addresses, and a server that
//! refuses that question can make its whole lookup fail; here only IPv4 is asked for.
//!
//! Where it fits:
//! - The engine's brokers use [`SystemResolver`]. A VPN appliance uses [`ResolvConfResolver`], and
//!   `filter.rs` asks Pi-hole with [`ask_a`].

use std::net::{Ipv4Addr, SocketAddrV4, ToSocketAddrs};
use std::time::{Duration, Instant};

/// Finds the addresses of a name.
///
/// The broker calls it on its own thread and waits, and the guest's other traffic waits too, so a
/// lookup must end within a limited time.
pub trait Resolver: Send {
    /// Returns the IPv4 addresses of `name`; none when it has none or was not found.
    fn resolve_a(&self, name: &str) -> Vec<Ipv4Addr>;
    /// Returns whether `addr` is a made-up address that this resolver handed out for a name. The
    /// broker then allows it although it is private.
    fn is_virtual(&self, _addr: Ipv4Addr) -> bool {
        false
    }
}

/// The Mac's own resolver (`getaddrinfo`).
pub struct SystemResolver;

impl Resolver for SystemResolver {
    fn resolve_a(&self, name: &str) -> Vec<Ipv4Addr> {
        (name, 0)
            .to_socket_addrs()
            .map(|it| {
                it.filter_map(|a| match a.ip() {
                    std::net::IpAddr::V4(v4) => Some(v4),
                    _ => None,
                })
                .collect()
            })
            .unwrap_or_default()
    }
}

/// Asks the servers in `/etc/resolv.conf` over UDP, for IPv4 addresses only.
///
/// In a VPN appliance those servers are the VPN's, and are reached through its tunnel.
pub struct ResolvConfResolver {
    /// The file to read the servers from. Only tests use another one.
    pub path: std::path::PathBuf,
}

impl Default for ResolvConfResolver {
    fn default() -> Self {
        Self {
            path: "/etc/resolv.conf".into(),
        }
    }
}

impl ResolvConfResolver {
    fn servers(&self) -> Vec<Ipv4Addr> {
        std::fs::read_to_string(&self.path)
            .unwrap_or_default()
            .lines()
            .filter_map(|l| l.trim().strip_prefix("nameserver"))
            .filter_map(|a| a.trim().parse().ok())
            .take(3)
            .collect()
    }
}

/// Makes a DNS query for the A records of `name`, with the number `id`.
pub fn query_a(name: &str, id: u16) -> Vec<u8> {
    let mut q = id.to_be_bytes().to_vec();
    q.extend_from_slice(&[0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0]);
    for l in name.split('.').filter(|l| !l.is_empty()) {
        q.push(l.len().min(63) as u8);
        q.extend_from_slice(&l.as_bytes()[..l.len().min(63)]);
    }
    q.extend_from_slice(&[0, 0, 1, 0, 1]);
    q
}

/// Reads the A records in the answer to query `id`. Returns `None` if `msg` is not an answer to it.
pub fn answers_a(msg: &[u8], id: u16) -> Option<Vec<Ipv4Addr>> {
    if msg.len() < 12 || msg[..2] != id.to_be_bytes() || msg[2] & 0x80 == 0 {
        return None;
    }
    if msg[3] & 0x0f != 0 {
        return Some(Vec::new());
    }
    let qd = u16::from_be_bytes([msg[4], msg[5]]);
    let an = u16::from_be_bytes([msg[6], msg[7]]);
    // A name ends with an empty label or with a pointer to an earlier name.
    let skip_name = |mut i: usize| -> Option<usize> {
        loop {
            let len = *msg.get(i)? as usize;
            if len & 0xc0 == 0xc0 {
                return Some(i + 2);
            }
            if len == 0 {
                return Some(i + 1);
            }
            i += 1 + len;
        }
    };
    let mut i = 12;
    // Skip the questions, then collect the A records and skip all others.
    for _ in 0..qd {
        i = skip_name(i)? + 4;
    }
    let mut out = Vec::new();
    for _ in 0..an {
        i = skip_name(i)?;
        let kind = u16::from_be_bytes([*msg.get(i)?, *msg.get(i + 1)?]);
        let len = u16::from_be_bytes([*msg.get(i + 8)?, *msg.get(i + 9)?]) as usize;
        if kind == 1 && len == 4 {
            let d = msg.get(i + 10..i + 14)?;
            out.push(Ipv4Addr::new(d[0], d[1], d[2], d[3]));
        }
        i += 10 + len;
    }
    Some(out)
}

/// How long one server has to answer.
const ANSWER_WITHIN: Duration = Duration::from_secs(3);

/// Asks each of `servers` in turn for the IPv4 addresses of `name`. Returns `None` if none
/// answered.
pub fn ask_a(servers: &[SocketAddrV4], name: &str) -> Option<Vec<Ipv4Addr>> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    // The number must be hard to guess: it and the port tell a real answer from a forged one.
    let id = getrandom::u32().ok()? as u16;
    let q = query_a(name, id);
    for server in servers {
        if sock.send_to(&q, server).is_err() {
            continue;
        }
        let mut buf = [0u8; 1500];
        let until = Instant::now() + ANSWER_WITHIN;
        // One deadline for all packets, so that packets that are no answer can't prolong the wait.
        while let Some(left) = until
            .checked_duration_since(Instant::now())
            .filter(|l| !l.is_zero())
        {
            sock.set_read_timeout(Some(left)).ok()?;
            let Ok((n, from)) = sock.recv_from(&mut buf) else {
                break;
            };
            if from != std::net::SocketAddr::V4(*server) {
                continue;
            }
            if let Some(a) = answers_a(&buf[..n], id) {
                return Some(a);
            }
        }
    }
    None
}

impl Resolver for ResolvConfResolver {
    fn resolve_a(&self, name: &str) -> Vec<Ipv4Addr> {
        let servers: Vec<_> = self
            .servers()
            .into_iter()
            .map(|s| SocketAddrV4::new(s, 53))
            .collect();
        ask_a(&servers, name).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dns::{parse, respond};

    #[test]
    fn a_resolver_asks_for_ipv4_and_reads_the_answer() {
        // A DNS server on this Mac that answers every A question with 198.18.0.1.
        let srv = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = srv.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            while let Ok((n, from)) = srv.recv_from(&mut buf) {
                let q = parse(&buf[..n]).unwrap();
                assert_eq!(q.qtype, 1, "IPv4 only is asked for");
                let _ = srv.send_to(&respond(&q, &[Ipv4Addr::new(198, 18, 0, 1)], true), from);
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("resolv.conf");
        std::fs::write(&path, "# test\nnameserver 127.0.0.1\n").unwrap();
        // The test's server does not listen on port 53, so the query is sent to its port here.
        let r = ResolvConfResolver { path };
        assert_eq!(r.servers(), vec![Ipv4Addr::LOCALHOST]);
        let sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.send_to(
            &query_a("check.torproject.org", 0x4242),
            ("127.0.0.1", port),
        )
        .unwrap();
        let mut buf = [0u8; 512];
        let n = sock.recv(&mut buf).unwrap();
        assert_eq!(
            answers_a(&buf[..n], 0x4242),
            Some(vec![Ipv4Addr::new(198, 18, 0, 1)])
        );
        assert_eq!(answers_a(&buf[..n], 0x4243), None, "another query's answer");
    }

    #[test]
    fn an_address_is_found_behind_another_name() {
        // Built like a real answer: the question, a CNAME with a compressed name, and an A record.
        let mut a = vec![0x12, 0x34, 0x81, 0x80, 0, 1, 0, 2, 0, 0, 0, 0];
        a.extend(&query_a("www.example.org", 0)[12..]);
        a.extend([0xc0, 0x0c, 0, 5, 0, 1, 0, 0, 0, 60, 0, 2, 0xc0, 0x10]);
        a.extend([0xc0, 0x10, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 10, 192, 0, 1]);
        let found = Some(vec![Ipv4Addr::new(10, 192, 0, 1)]);
        assert_eq!(answers_a(&a, 0x1234), found);
        let mut none = a.clone();
        none[3] = 0x83;
        assert_eq!(answers_a(&none, 0x1234), Some(vec![]), "no such name");
        assert_eq!(
            answers_a(&a[..20], 0x1234),
            None,
            "a cut answer is no answer"
        );
    }

    /// A server that sends rubbish without end is given up after the same time as a silent one.
    #[test]
    fn packets_that_are_no_answer_do_not_keep_a_question_open() {
        let srv = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let std::net::SocketAddr::V4(server) = srv.local_addr().unwrap() else {
            unreachable!()
        };
        std::thread::spawn(move || {
            let (_, from) = srv.recv_from(&mut [0u8; 512]).unwrap();
            while srv.send_to(b"rubbish", from).is_ok() {
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        let asked = Instant::now();
        assert_eq!(ask_a(&[server], "example.com"), None);
        assert!(asked.elapsed() < ANSWER_WITHIN + Duration::from_secs(1));
    }
}
