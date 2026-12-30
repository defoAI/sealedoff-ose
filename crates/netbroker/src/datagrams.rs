// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Carries the guest's UDP to a VPN's servers, the only UDP that the broker lets out.
//!
//! How it works:
//! 1. [`parse`] reads a datagram from a guest's frame. The broker checks that it goes to one of the
//!    servers in [`crate::Policy::Endpoints`].
//! 2. [`Nat::send`] sends it from a socket on the Mac, one for each guest port and server.
//! 3. [`Nat::receive`] puts the replies in frames for the guest.
//!
//! Where it fits:
//! - Used by `broker/mod.rs`. Only a VPN appliance's broker has such a policy.

use crate::{GATEWAY_MAC, GUEST};
use smoltcp::phy::ChecksumCapabilities;
use smoltcp::wire::*;
use std::io;
use std::net::{SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

/// Opens a socket on the Mac for the guest's datagrams.
pub trait UdpConnector: Send + Sync {
    /// Opens a socket that sends to `dst` and never blocks.
    fn bind(&self, dst: SocketAddrV4) -> io::Result<UdpSocket>;
}

/// Opens a real socket, connected to the server.
pub struct DirectUdp;

impl UdpConnector for DirectUdp {
    fn bind(&self, dst: SocketAddrV4) -> io::Result<UdpSocket> {
        let s = UdpSocket::bind("0.0.0.0:0")?;
        s.connect(dst)?;
        s.set_nonblocking(true)?;
        Ok(s)
    }
}

/// A UDP datagram from a guest's frame: the guest's MAC address, where it comes from, where it
/// goes, and its payload.
pub struct Datagram<'a> {
    pub mac: EthernetAddress,
    pub src: SocketAddrV4,
    pub dst: SocketAddrV4,
    pub payload: &'a [u8],
}

/// Reads the UDP datagram in `frame`. Returns `None` when the frame holds anything else, or a
/// fragment.
pub fn parse(frame: &[u8]) -> Option<Datagram<'_>> {
    let eth = EthernetFrame::new_checked(frame).ok()?;
    if eth.ethertype() != EthernetProtocol::Ipv4 {
        return None;
    }
    let ip = Ipv4Packet::new_checked(eth.payload()).ok()?;
    if ip.next_header() != IpProtocol::Udp || ip.more_frags() || ip.frag_offset() != 0 {
        return None;
    }
    let udp = UdpPacket::new_checked(ip.payload()).ok()?;
    let mac = eth.src_addr();
    let (src, dst) = (
        SocketAddrV4::new(ip.src_addr(), udp.src_port()),
        SocketAddrV4::new(ip.dst_addr(), udp.dst_port()),
    );
    // The payload's position is counted from the front of the frame. A short frame is padded after
    // the IP packet, so the end of the frame may not be the end of the payload.
    let start = EthernetFrame::<&[u8]>::header_len() + ip.header_len() as usize + 8;
    let end = start + udp.payload().len();
    Some(Datagram {
        mac,
        src,
        dst,
        payload: frame.get(start..end)?,
    })
}

/// Makes a frame for the guest: a UDP datagram with `payload` from `src` to `dst`.
pub fn frame(
    mac: EthernetAddress,
    src: SocketAddrV4,
    dst: SocketAddrV4,
    payload: &[u8],
) -> Vec<u8> {
    // Describe the three headers from the inside out.
    let udp = UdpRepr {
        src_port: src.port(),
        dst_port: dst.port(),
    };
    let ip = Ipv4Repr {
        src_addr: *src.ip(),
        dst_addr: *dst.ip(),
        next_header: IpProtocol::Udp,
        payload_len: udp.header_len() + payload.len(),
        hop_limit: 64,
    };
    let eth = EthernetRepr {
        src_addr: GATEWAY_MAC,
        dst_addr: mac,
        ethertype: EthernetProtocol::Ipv4,
    };
    // Write them into one buffer, with their checksums.
    let mut out = vec![0u8; eth.buffer_len() + ip.buffer_len() + ip.payload_len];
    let caps = ChecksumCapabilities::default();
    let mut e = EthernetFrame::new_unchecked(&mut out[..]);
    eth.emit(&mut e);
    let mut i = Ipv4Packet::new_unchecked(e.payload_mut());
    ip.emit(&mut i, &caps);
    let mut u = UdpPacket::new_unchecked(i.payload_mut());
    udp.emit(
        &mut u,
        &IpAddress::Ipv4(*src.ip()),
        &IpAddress::Ipv4(*dst.ip()),
        payload.len(),
        |b| b.copy_from_slice(payload),
        &caps,
    );
    out
}

/// The datagrams between one guest port and one server, with the Mac's socket for them.
struct Flow {
    /// The guest's port.
    guest_port: u16,
    dst: SocketAddrV4,
    sock: UdpSocket,
    /// When the guest last sent something, or a reply came.
    last: Instant,
    /// Its place among the connections that the whole process may have.
    _slot: crate::FlowSlot,
}

/// The most UDP flows of one broker. A VPN uses one for each server, and each is a socket on the
/// Mac.
pub const MAX_UDP_FLOWS: usize = 64;

/// The guest's UDP flows to allowed servers, each through a socket on the Mac.
#[derive(Default)]
pub struct Nat {
    flows: Vec<Flow>,
    /// The guest's MAC address, known once it has sent something.
    mac: Option<EthernetAddress>,
}

/// A flow that nothing used for this long is closed. WireGuard's keepalive is far more frequent.
const IDLE: Duration = Duration::from_secs(180);

impl Nat {
    /// Sends a datagram of the guest on. Returns `Ok(true)` if that opened a new flow.
    pub fn send(&mut self, d: &Datagram<'_>, connector: &dyn UdpConnector) -> io::Result<bool> {
        self.mac = Some(d.mac);
        let mut opened = false;
        let i = match self
            .flows
            .iter()
            .position(|f| f.guest_port == d.src.port() && f.dst == d.dst)
        {
            Some(i) => i,
            None => {
                // At the limit, the flow that was unused for longest makes room.
                if self.flows.len() >= MAX_UDP_FLOWS {
                    self.drop_oldest();
                }
                let slot = match crate::FlowSlot::take() {
                    Some(s) => s,
                    None => {
                        self.drop_oldest();
                        crate::FlowSlot::take()
                            .ok_or_else(|| io::Error::other("too many connections"))?
                    }
                };
                let sock = connector.bind(d.dst)?;
                self.flows.push(Flow {
                    guest_port: d.src.port(),
                    dst: d.dst,
                    sock,
                    last: Instant::now(),
                    _slot: slot,
                });
                opened = true;
                self.flows.len() - 1
            }
        };
        let f = &mut self.flows[i];
        f.last = Instant::now();
        match f.sock.send(d.payload) {
            Ok(_) => {}
            // When the socket's buffer is full, the datagram is dropped, as on any network.
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e),
        }
        Ok(opened)
    }

    /// Closes the flow that was unused for longest.
    fn drop_oldest(&mut self) {
        let oldest = (0..self.flows.len()).min_by_key(|&i| self.flows[i].last);
        if let Some(i) = oldest {
            self.flows.remove(i);
        }
    }

    /// Adds the replies of every flow to `out` as frames for the guest. Returns how many bytes of
    /// payload they carry.
    pub fn receive(&mut self, out: &mut Vec<Vec<u8>>) -> u64 {
        let Some(mac) = self.mac else {
            return 0;
        };
        let mut bytes = 0;
        let mut buf = [0u8; 65536];
        for f in &mut self.flows {
            while let Ok(n) = f.sock.recv(&mut buf) {
                f.last = Instant::now();
                bytes += n as u64;
                out.push(frame(
                    mac,
                    f.dst,
                    SocketAddrV4::new(GUEST, f.guest_port),
                    &buf[..n],
                ));
            }
        }
        self.flows.retain(|f| f.last.elapsed() < IDLE);
        bytes
    }

    /// Closes every flow whose destination `keep` refuses, after a change of policy.
    pub fn retain(&mut self, keep: impl Fn(SocketAddrV4) -> bool) {
        self.flows.retain(|f| keep(f.dst));
    }

    /// Returns how many flows are open.
    pub fn len(&self) -> usize {
        self.flows.len()
    }

    /// Lists the Mac's sockets, for a run loop to wait on.
    #[cfg(unix)]
    pub fn fds(&self) -> Vec<i32> {
        use std::os::fd::AsRawFd;
        self.flows.iter().map(|f| f.sock.as_raw_fd()).collect()
    }

    /// Returns whether no flow is open.
    pub fn is_empty(&self) -> bool {
        self.flows.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, SocketAddr};

    #[test]
    fn a_datagram_frames_and_parses_back() {
        let mac = EthernetAddress([2, 0, 0, 0, 0, 2]);
        let src = SocketAddrV4::new(Ipv4Addr::new(198, 51, 100, 7), 51820);
        let dst = SocketAddrV4::new(GUEST, 40001);
        let f = frame(mac, src, dst, b"handshake");
        let d = parse(&f).expect("a datagram");
        assert_eq!((d.src, d.dst, d.payload), (src, dst, &b"handshake"[..]));
        assert_eq!(d.mac, GATEWAY_MAC, "the frame comes from the gateway");
        // smoltcp's own check accepts the checksums.
        let eth = EthernetFrame::new_checked(&f[..]).unwrap();
        let ip = Ipv4Packet::new_checked(eth.payload()).unwrap();
        assert!(ip.verify_checksum());
        let udp = UdpPacket::new_checked(ip.payload()).unwrap();
        assert!(udp.verify_checksum(&IpAddress::Ipv4(*src.ip()), &IpAddress::Ipv4(GUEST)));
    }

    #[test]
    fn ten_thousand_source_ports_hold_few_sockets() {
        // Each flow is a file descriptor of the engine, which all Spaces share.
        struct Here;
        impl UdpConnector for Here {
            fn bind(&self, dst: SocketAddrV4) -> io::Result<UdpSocket> {
                let s = UdpSocket::bind("127.0.0.1:0")?;
                s.connect(dst)?;
                s.set_nonblocking(true)?;
                Ok(s)
            }
        }
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(dst) = server.local_addr().unwrap() else {
            unreachable!()
        };
        let mut nat = Nat::default();
        let mut send = |port: u16| {
            let d = Datagram {
                mac: EthernetAddress([2, 0, 0, 0, 0, 2]),
                src: SocketAddrV4::new(GUEST, port),
                dst,
                payload: b"x",
            };
            (nat.send(&d, &Here).unwrap(), nat.len())
        };
        assert!(send(1).0);
        for port in 1000..11_000 {
            assert!(send(port).1 <= MAX_UDP_FLOWS);
            // The tunnel in use keeps its flow while all the others come and go.
            assert!(!send(1).0, "port {port}");
        }
    }

    #[test]
    fn a_padded_short_frame_gives_its_own_bytes() {
        // Ethernet pads a short frame to 60 bytes after the IP packet.
        let mac = EthernetAddress([2, 0, 0, 0, 0, 2]);
        let src = SocketAddrV4::new(Ipv4Addr::new(198, 51, 100, 7), 51820);
        let mut f = frame(mac, src, SocketAddrV4::new(GUEST, 40001), b"hi");
        assert!(f.len() < 60);
        f.resize(60, 0xEE);
        assert_eq!(parse(&f).expect("a datagram").payload, b"hi");
    }
}
