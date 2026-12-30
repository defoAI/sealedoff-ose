// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! TCP connections of a hostile Space, after the handshake: segments with right checksums and every kind
//! of wrong number, flag, window and option. The `network` target never gets this far, because it has no
//! server to connect to.
//!
//! The server is in this program, on the Mac's own loopback address, and sends back what it gets.
//!
//! Where it fits: run by scripts/fuzz.sh.

#![no_main]
use libfuzzer_sys::fuzz_target;
use sealedoff_netbroker::{Broker, Connector, Policy, Resolver, GATEWAY_MAC, GUEST};
use smoltcp::wire::{
    EthernetFrame, EthernetProtocol, IpAddress, IpProtocol, Ipv4Packet, TcpPacket,
};
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// The address the Space connects to. It is one of those kept for documents.
const SERVER: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);
/// The Space's own hardware address.
const MAC: [u8; 6] = [2, 0, 0, 0, 0, 2];

struct Nobody;
impl Resolver for Nobody {
    fn resolve_a(&self, _: &str) -> Vec<Ipv4Addr> {
        Vec::new()
    }
}

/// Connects everything to the server in this program.
struct Here;
impl Connector for Here {
    fn connect(&self, _: SocketAddrV4) -> std::io::Result<TcpStream> {
        TcpStream::connect(server())
    }
}

/// Starts the server once, and returns its address.
fn server() -> SocketAddr {
    static AT: OnceLock<SocketAddr> = OnceLock::new();
    *AT.get_or_init(|| {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let at = l.local_addr().unwrap();
        std::thread::spawn(move || {
            for mut s in l.incoming().flatten() {
                let serve = move || {
                    let _ = s.set_read_timeout(Some(Duration::from_millis(500)));
                    let _ = s.write_all(&[7; 9000]);
                    let mut b = [0; 4096];
                    while let Ok(n @ 1..) = s.read(&mut b) {
                        if s.write_all(&b[..n]).is_err() {
                            break;
                        }
                    }
                };
                let _ = std::thread::Builder::new()
                    .stack_size(128 * 1024)
                    .spawn(serve);
            }
        });
        at
    })
}

/// Hands out the fuzzer's bytes as numbers.
struct Bytes<'a>(&'a [u8]);
impl Bytes<'_> {
    fn next<const N: usize>(&mut self) -> Option<[u8; N]> {
        let (a, rest) = self.0.split_first_chunk::<N>()?;
        self.0 = rest;
        Some(*a)
    }
    /// Returns a number at, near or far from `at`.
    fn near(&mut self, at: u32) -> Option<u32> {
        let [how, a, b, c, d] = self.next()?;
        let small = u32::from(u16::from_be_bytes([a, b]));
        Some(match how % 8 {
            0..=3 => at,
            4 => at.wrapping_add(small % 5).wrapping_sub(2),
            5 | 6 => at.wrapping_add(small).wrapping_sub(32768),
            _ => u32::from_be_bytes([a, b, c, d]),
        })
    }
}

/// Makes the frame of one segment, with right checksums.
fn frame(
    seq: u32,
    ack: Option<u32>,
    flags: u8,
    window: [u8; 2],
    options: &[u8],
    len: usize,
) -> Vec<u8> {
    let header = 20 + options.len().div_ceil(4) * 4;
    let total = 20 + header + len;
    let mut f = vec![0; 14 + total];
    f[..6].copy_from_slice(&GATEWAY_MAC.0);
    f[6..12].copy_from_slice(&MAC);
    f[12] = 8;
    let ip = &mut f[14..];
    ip[0] = 0x45;
    ip[2..4].copy_from_slice(&(total as u16).to_be_bytes());
    ip[8] = 64;
    ip[9] = 6;
    ip[12..16].copy_from_slice(&GUEST.octets());
    ip[16..20].copy_from_slice(&SERVER.octets());
    let t = &mut ip[20..];
    t[..4].copy_from_slice(&[0x80, 0, 0, 80]);
    t[4..8].copy_from_slice(&seq.to_be_bytes());
    t[8..12].copy_from_slice(&ack.unwrap_or(0).to_be_bytes());
    t[12] = ((header / 4) as u8) << 4;
    t[13] = flags & !0x10 | if ack.is_some() { 0x10 } else { 0 };
    t[14..16].copy_from_slice(&window);
    t[20..20 + options.len()].copy_from_slice(options);
    let mut p = Ipv4Packet::new_unchecked(&mut f[14..]);
    p.fill_checksum();
    TcpPacket::new_unchecked(p.payload_mut())
        .fill_checksum(&IpAddress::Ipv4(GUEST), &IpAddress::Ipv4(SERVER));
    f
}

fuzz_target!(|data: &[u8]| {
    let _ = run(data);
});

/// Plays one connection. Ends when the bytes are used up.
fn run(data: &[u8]) -> Option<()> {
    let mut bytes = Bytes(data);
    let mut b = Broker::new(Policy::Direct, Box::new(Nobody), Arc::new(Here));
    b.set_near(|_| false);
    // The first segment opens the connection, with options of the fuzzer's choice.
    let first = u32::from_be_bytes(bytes.next()?);
    let [scale, a, z] = bytes.next()?;
    b.push_frame(frame(
        first,
        None,
        2,
        [a, z],
        &[2, 4, 5, 0xb4, 1, 3, 3, scale % 20],
        0,
    ));
    b.poll();
    let (mut mine, mut theirs) = (first.wrapping_add(1), None);
    let mut idle = 0;
    loop {
        // Hear what the broker says, and answer when it asks for the Space's hardware address.
        while let Some(f) = b.pop_frame() {
            let Ok(e) = EthernetFrame::new_checked(&f[..]) else {
                continue;
            };
            if e.ethertype() == EthernetProtocol::Arp && f.len() >= 42 && f[21] == 1 {
                let mut a = f[..42].to_vec();
                a[..6].copy_from_slice(&f[6..12]);
                a[6..12].copy_from_slice(&MAC);
                a[21] = 2;
                a[22..28].copy_from_slice(&MAC);
                a[28..32].copy_from_slice(&f[38..42]);
                a[32..38].copy_from_slice(&f[22..28]);
                a[38..42].copy_from_slice(&f[28..32]);
                b.push_frame(a);
                b.poll();
                continue;
            }
            let Ok(ip) = Ipv4Packet::new_checked(e.payload()) else {
                continue;
            };
            if ip.next_header() != IpProtocol::Tcp {
                continue;
            }
            if let Ok(t) = TcpPacket::new_checked(ip.payload()) {
                let len = t.payload().len() as u32 + u32::from(t.syn()) + u32::from(t.fin());
                theirs = Some((t.seq_number().0 as u32).wrapping_add(len));
            }
        }
        let Some(high) = theirs else {
            // The connection to the server is made on another thread.
            idle += 1;
            if idle > 50 {
                return None;
            }
            std::thread::sleep(Duration::from_micros(200));
            b.poll();
            continue;
        };
        let seq = bytes.near(mine)?;
        let ack = bytes.near(high)?;
        let [flags, a, z, size, n] = bytes.next()?;
        let mut options = [0; 40];
        let n = usize::from(n % 41);
        let n = if flags & 0x40 == 0 {
            0
        } else {
            n.min(bytes.0.len())
        };
        options[..n].copy_from_slice(&bytes.0[..n]);
        bytes.0 = &bytes.0[n..];
        let len = usize::from(size) * 5;
        if seq == mine && flags & 6 == 0 {
            mine = mine.wrapping_add(len as u32 + u32::from(flags & 1));
        }
        b.push_frame(frame(
            seq,
            (flags & 0x80 == 0).then_some(ack),
            flags & 0x2f,
            [a, z],
            &options[..n],
            len,
        ));
        b.poll();
    }
}
