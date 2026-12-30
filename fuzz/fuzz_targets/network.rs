// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Network frames from a Space, against the engine's network stack. Nothing leaves this program.
//!
//! Where it fits: run by scripts/fuzz.sh.

#![no_main]
use libfuzzer_sys::fuzz_target;
use sealedoff_netbroker::{Broker, Connector, Policy, Resolver};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream, UdpSocket};
use std::sync::Arc;

/// Knows one name, and gives an address of those kept for documents.
struct Names;
impl Resolver for Names {
    fn resolve_a(&self, name: &str) -> Vec<Ipv4Addr> {
        match name {
            "a.example" => vec![Ipv4Addr::new(192, 0, 2, 1)],
            _ => Vec::new(),
        }
    }
}

/// Opens no connection at all.
struct Nowhere;
impl Connector for Nowhere {
    fn connect(&self, _: SocketAddrV4) -> std::io::Result<TcpStream> {
        Err(std::io::ErrorKind::ConnectionRefused.into())
    }
}
impl sealedoff_netbroker::datagrams::UdpConnector for Nowhere {
    fn bind(&self, _: SocketAddrV4) -> std::io::Result<UdpSocket> {
        Err(std::io::ErrorKind::ConnectionRefused.into())
    }
}

fuzz_target!(|data: &[u8]| {
    let Some((how, mut rest)) = data.split_first() else { return };
    let policy = match how % 3 {
        0 => Policy::Direct,
        1 => Policy::Allowlist(vec!["a.example".into()]),
        _ => Policy::Addresses,
    };
    let mut b = Broker::new(policy, Box::new(Names), Arc::new(Nowhere));
    b.set_udp_connector(Arc::new(Nowhere));
    // Each frame has its length before it, in two bytes.
    while let [a, z, more @ ..] = rest {
        let n = (usize::from(u16::from_le_bytes([*a, *z])) % 2048).min(more.len());
        let (frame, next) = more.split_at(n);
        b.push_frame(frame.to_vec());
        b.poll();
        while b.pop_frame().is_some() {}
        rest = next;
    }
});
