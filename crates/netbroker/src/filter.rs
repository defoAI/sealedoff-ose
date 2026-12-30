// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tells what kind of frame a Space sent, for the engine's filter in front of the Space's
//! appliances.
//!
//! The engine passes on ARP, DHCP, DNS to the gateway, and TCP. It drops the rest before an
//! appliance sees it (other UDP, and so WebRTC and QUIC; ICMP; IPv6; anything else) and counts what
//! it dropped, which the network checks read.
//!
//! Where it fits:
//! - Used by `crates/engine/src/net.rs` for every frame of a Space that has appliances.
//! - The agent sends the checks' probes to [`PROBE_TARGET`] (`crates/guest-agent/src/probe.rs`).

use crate::GATEWAY;
use smoltcp::wire::*;

/// The kind of a frame, in as much detail as the filter needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Arp,
    /// DHCP, by which the guest gets its address.
    Dhcp,
    /// DNS to the gateway's resolver.
    Dns,
    /// TCP to any address. The ports are kept because the network checks recognise their probes by
    /// them.
    Tcp {
        src_port: u16,
        dst_port: u16,
    },
    /// Any other UDP, which is never passed on.
    Udp,
    Icmp,
    Ipv6,
    /// Anything else, including a fragment and a frame that can't be read.
    Other,
}

/// The port to which the network checks send their TCP probes: plain HTTP.
pub const PROBE_TARGET: u16 = 80;

impl Class {
    /// Returns whether the engine may pass this kind on to the appliances. TCP also has to wait
    /// until the network checks have passed.
    pub fn carried(self) -> bool {
        matches!(
            self,
            Class::Arp | Class::Dhcp | Class::Dns | Class::Tcp { .. }
        )
    }
}

/// Returns the kind of `frame`. One that can't be read is [`Class::Other`], which is never passed
/// on.
pub fn classify(frame: &[u8]) -> Class {
    let Ok(eth) = EthernetFrame::new_checked(frame) else {
        return Class::Other;
    };
    match eth.ethertype() {
        EthernetProtocol::Arp => return Class::Arp,
        EthernetProtocol::Ipv6 => return Class::Ipv6,
        EthernetProtocol::Ipv4 => {}
        _ => return Class::Other,
    }
    // An IPv4 packet. The ports of a fragment can't be trusted, so it counts as something else.
    let Ok(ip) = Ipv4Packet::new_checked(eth.payload()) else {
        return Class::Other;
    };
    if ip.more_frags() || ip.frag_offset() != 0 {
        return Class::Other;
    }
    match ip.next_header() {
        IpProtocol::Tcp => match TcpPacket::new_checked(ip.payload()) {
            Ok(t) => Class::Tcp {
                src_port: t.src_port(),
                dst_port: t.dst_port(),
            },
            Err(_) => Class::Other,
        },
        IpProtocol::Udp => match UdpPacket::new_checked(ip.payload()) {
            Ok(u) if u.dst_port() == 67 && u.src_port() == 68 => Class::Dhcp,
            Ok(u) if u.dst_port() == 53 && ip.dst_addr() == GATEWAY => Class::Dns,
            Ok(_) => Class::Udp,
            Err(_) => Class::Other,
        },
        IpProtocol::Icmp => Class::Icmp,
        _ => Class::Other,
    }
}

/// Answers a guest's ARP question for the gateway, for a link that has nothing behind it at the
/// moment.
///
/// Every broker answers with the same MAC address, so the guest's ARP entry stays right when
/// something is behind the link again.
pub fn arp_answer(frame: &[u8]) -> Option<Vec<u8>> {
    let eth = EthernetFrame::new_checked(frame).ok()?;
    if eth.ethertype() != EthernetProtocol::Arp {
        return None;
    }
    // Only a question for the gateway's address is answered.
    let ArpRepr::EthernetIpv4 {
        operation: ArpOperation::Request,
        source_hardware_addr,
        source_protocol_addr,
        target_protocol_addr: GATEWAY,
        ..
    } = ArpRepr::parse(&ArpPacket::new_checked(eth.payload()).ok()?).ok()?
    else {
        return None;
    };
    // The answer, which goes back to the guest that asked.
    let arp = ArpRepr::EthernetIpv4 {
        operation: ArpOperation::Reply,
        source_hardware_addr: crate::GATEWAY_MAC,
        source_protocol_addr: GATEWAY,
        target_hardware_addr: source_hardware_addr,
        target_protocol_addr: source_protocol_addr,
    };
    let head = EthernetRepr {
        src_addr: crate::GATEWAY_MAC,
        dst_addr: source_hardware_addr,
        ethertype: EthernetProtocol::Arp,
    };
    let mut out = vec![0u8; head.buffer_len() + arp.buffer_len()];
    let mut f = EthernetFrame::new_unchecked(&mut out[..]);
    head.emit(&mut f);
    arp.emit(&mut ArpPacket::new_unchecked(f.payload_mut()));
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use smoltcp::phy::ChecksumCapabilities;
    use std::net::Ipv4Addr;

    /// Makes an Ethernet frame around `payload`.
    fn eth(ethertype: EthernetProtocol, payload: &[u8]) -> Vec<u8> {
        let repr = EthernetRepr {
            src_addr: EthernetAddress([2, 0, 0, 0, 0, 2]),
            dst_addr: crate::GATEWAY_MAC,
            ethertype,
        };
        let mut out = vec![0u8; repr.buffer_len() + payload.len()];
        let mut f = EthernetFrame::new_unchecked(&mut out[..]);
        repr.emit(&mut f);
        f.payload_mut().copy_from_slice(payload);
        out
    }

    /// Makes an IPv4 packet from the guest to `dst`, in an Ethernet frame.
    fn ipv4(proto: IpProtocol, dst: Ipv4Addr, payload: &[u8]) -> Vec<u8> {
        let repr = Ipv4Repr {
            src_addr: crate::GUEST,
            dst_addr: dst,
            next_header: proto,
            payload_len: payload.len(),
            hop_limit: 64,
        };
        let mut out = vec![0u8; repr.buffer_len() + payload.len()];
        let mut p = Ipv4Packet::new_unchecked(&mut out[..]);
        repr.emit(&mut p, &ChecksumCapabilities::default());
        p.payload_mut().copy_from_slice(payload);
        eth(EthernetProtocol::Ipv4, &out)
    }

    fn udp(src: u16, dst: u16) -> Vec<u8> {
        let mut u = vec![0u8; 8 + 4];
        u[..2].copy_from_slice(&src.to_be_bytes());
        u[2..4].copy_from_slice(&dst.to_be_bytes());
        u[4..6].copy_from_slice(&12u16.to_be_bytes());
        u
    }

    fn tcp(src: u16, dst: u16) -> Vec<u8> {
        let mut t = vec![0u8; 20];
        t[..2].copy_from_slice(&src.to_be_bytes());
        t[2..4].copy_from_slice(&dst.to_be_bytes());
        t[12] = 5 << 4;
        t[13] = 0x02; // SYN
        t
    }

    #[test]
    fn only_arp_dhcp_gateway_dns_and_tcp_are_carried() {
        let out = Ipv4Addr::new(9, 9, 9, 9);
        let cases = [
            (eth(EthernetProtocol::Arp, &[0u8; 28]), Class::Arp),
            (
                ipv4(IpProtocol::Udp, Ipv4Addr::BROADCAST, &udp(68, 67)),
                Class::Dhcp,
            ),
            (ipv4(IpProtocol::Udp, GATEWAY, &udp(5000, 53)), Class::Dns),
            (
                ipv4(IpProtocol::Tcp, out, &tcp(61900, 443)),
                Class::Tcp {
                    src_port: 61900,
                    dst_port: 443,
                },
            ),
            // DNS sent directly to another server is the classic leak, and is dropped.
            (ipv4(IpProtocol::Udp, out, &udp(5000, 53)), Class::Udp),
            (ipv4(IpProtocol::Udp, out, &udp(5000, 443)), Class::Udp),
            (
                ipv4(IpProtocol::Icmp, out, &[8, 0, 0, 0, 0, 0, 0, 0]),
                Class::Icmp,
            ),
            (eth(EthernetProtocol::Ipv6, &[0x60; 40]), Class::Ipv6),
            (ipv4(IpProtocol::Unknown(47), out, &[0u8; 8]), Class::Other),
            (vec![1, 2, 3], Class::Other),
        ];
        for (frame, want) in cases {
            let got = classify(&frame);
            assert_eq!(got, want);
            assert_eq!(
                got.carried(),
                matches!(
                    want,
                    Class::Arp | Class::Dhcp | Class::Dns | Class::Tcp { .. }
                )
            );
        }
    }

    #[test]
    fn fragments_are_never_carried() {
        let mut f = ipv4(IpProtocol::Udp, GATEWAY, &udp(5000, 53));
        // Set the "more fragments" bit in the IPv4 header, which follows the 14-byte Ethernet
        // header.
        f[14 + 6] |= 0x20;
        assert_eq!(classify(&f), Class::Other);
    }
}
