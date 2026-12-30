// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! A DHCP server with one lease: the guest always gets the address [`GUEST`], with the broker as
//! its router and DNS server.
//!
//! It works on whole frames, without the TCP/IP stack, so that a link without a broker can answer
//! too.
//!
//! Where it fits:
//! - Called by `broker/mod.rs` for every frame, and by the engine (`crates/engine/src/net.rs`) for
//!   a Space whose frames go to appliances.

use crate::{GATEWAY, GATEWAY_MAC, GUEST};
use smoltcp::phy::ChecksumCapabilities;
use smoltcp::wire::*;

/// Returns the reply frame if `frame` is a DHCP DISCOVER or REQUEST, and `None` for every other
/// frame.
pub fn answer(frame: &[u8]) -> Option<Vec<u8>> {
    let eth = EthernetFrame::new_checked(frame).ok()?;
    if eth.ethertype() != EthernetProtocol::Ipv4 {
        return None;
    }
    let ip = Ipv4Packet::new_checked(eth.payload()).ok()?;
    if ip.next_header() != IpProtocol::Udp {
        return None;
    }
    let udp = UdpPacket::new_checked(ip.payload()).ok()?;
    if udp.dst_port() != 67 {
        return None;
    }
    let packet = DhcpPacket::new_checked(udp.payload()).ok()?;
    let req = DhcpRepr::parse(&packet).ok()?;
    // An offer for a question, and a confirmation for a request.
    let message_type = match req.message_type {
        DhcpMessageType::Discover => DhcpMessageType::Offer,
        DhcpMessageType::Request => DhcpMessageType::Ack,
        _ => return None,
    };
    let mut dns = heapless::Vec::new();
    let _ = dns.push(GATEWAY);
    let reply = DhcpRepr {
        message_type,
        transaction_id: req.transaction_id,
        secs: 0,
        client_hardware_address: req.client_hardware_address,
        client_ip: Ipv4Address::UNSPECIFIED,
        your_ip: GUEST,
        server_ip: GATEWAY,
        router: Some(GATEWAY),
        subnet_mask: Some(Ipv4Address::new(255, 255, 255, 0)),
        relay_agent_ip: Ipv4Address::UNSPECIFIED,
        broadcast: true,
        requested_ip: None,
        client_identifier: None,
        server_identifier: Some(GATEWAY),
        parameter_request_list: None,
        dns_servers: Some(dns),
        max_size: None,
        lease_duration: Some(24 * 3600),
        renew_duration: None,
        rebind_duration: None,
        additional_options: &[],
    };
    // Wrap the reply in UDP, IPv4 and Ethernet, as a broadcast.
    let dhcp_len = reply.buffer_len();
    let udp_repr = UdpRepr {
        src_port: 67,
        dst_port: 68,
    };
    let ip_repr = Ipv4Repr {
        src_addr: GATEWAY,
        dst_addr: Ipv4Address::BROADCAST,
        next_header: IpProtocol::Udp,
        payload_len: udp_repr.header_len() + dhcp_len,
        hop_limit: 64,
    };
    let eth_repr = EthernetRepr {
        src_addr: GATEWAY_MAC,
        dst_addr: EthernetAddress::BROADCAST,
        ethertype: EthernetProtocol::Ipv4,
    };
    let mut out = vec![0u8; eth_repr.buffer_len() + ip_repr.buffer_len() + ip_repr.payload_len];
    let caps = ChecksumCapabilities::default();
    let mut eth_out = EthernetFrame::new_unchecked(&mut out[..]);
    eth_repr.emit(&mut eth_out);
    let mut ip_out = Ipv4Packet::new_unchecked(eth_out.payload_mut());
    ip_repr.emit(&mut ip_out, &caps);
    let mut udp_out = UdpPacket::new_unchecked(ip_out.payload_mut());
    udp_repr.emit(
        &mut udp_out,
        &IpAddress::Ipv4(GATEWAY),
        &IpAddress::Ipv4(Ipv4Address::BROADCAST),
        dhcp_len,
        |payload| {
            let mut p = DhcpPacket::new_unchecked(payload);
            let _ = reply.emit(&mut p);
        },
        &caps,
    );
    Some(out)
}
