// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Recognises the few kinds of guest frame that the broker handles before its TCP/IP stack sees
//! them.
//!
//! Where it fits:
//! - Used by `Broker::push_frame` in `broker/mod.rs`. `filter.rs` sorts frames for the engine, not
//!   for the broker.

use crate::GUEST;
use smoltcp::wire::*;
use std::net::SocketAddrV4;

/// Returns the guest's source port and the destination, if `frame` is a TCP SYN.
pub(crate) fn tcp_syn(frame: &[u8]) -> Option<(u16, SocketAddrV4)> {
    let eth = EthernetFrame::new_checked(frame).ok()?;
    if eth.ethertype() != EthernetProtocol::Ipv4 {
        return None;
    }
    let ip = Ipv4Packet::new_checked(eth.payload()).ok()?;
    if ip.next_header() != IpProtocol::Tcp {
        return None;
    }
    let tcp = TcpPacket::new_checked(ip.payload()).ok()?;
    if !tcp.syn() || tcp.ack() {
        return None;
    }
    Some((
        tcp.src_port(),
        SocketAddrV4::new(ip.dst_addr(), tcp.dst_port()),
    ))
}

/// Returns whether `frame` is an IPv4 frame whose source is not the guest's address, or whose IPv4
/// packet is not complete.
pub(crate) fn ip_not_from_guest(frame: &[u8]) -> bool {
    let Ok(eth) = EthernetFrame::new_checked(frame) else {
        return false;
    };
    eth.ethertype() == EthernetProtocol::Ipv4
        && Ipv4Packet::new_checked(eth.payload()).map_or(true, |ip| ip.src_addr() != GUEST)
}

/// Returns whether `frame` is an ARP request for the guest's own address.
///
/// The guest announces its address with one, or checks that no other machine has it (macOS sends
/// one after every lease; Linux's DHCP client does not). The stack answers ARP for every address
/// (`set_any_ip`), so it would claim this one too, and macOS would then report an address conflict
/// and give up the network. No other machine has the address, so nobody must answer.
pub(crate) fn arp_for_guest(frame: &[u8]) -> bool {
    // 14 bytes of Ethernet and 28 of ARP for IPv4: the operation is at 20, the target address at
    // 38.
    frame.len() >= 42
        && frame[12..14] == [0x08, 0x06]
        && frame[20..22] == [0, 1]
        && frame[38..42] == GUEST.octets()
}
