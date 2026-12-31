// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Reads what a frame is about, for whoever watches a Space's link without taking part in it.
//!
//! Where it fits:
//! - `crates/engine/src/capture` looks at every frame of a Space with [`seen`]. What the broker
//!   itself does with a frame is decided elsewhere, in `broker/` and `filter.rs`.

use smoltcp::wire::*;
use std::net::SocketAddrV4;

/// A frame of a Space, as far as a watcher needs it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seen<'a> {
    Tcp {
        from: SocketAddrV4,
        to: SocketAddrV4,
        syn: bool,
        ack: bool,
        rst: bool,
        /// How many bytes of content it carries.
        len: usize,
        /// Where in the frame the content begins.
        head: usize,
    },
    Udp {
        from: SocketAddrV4,
        to: SocketAddrV4,
        payload: &'a [u8],
        /// Where in the frame the content begins.
        head: usize,
    },
}

/// Returns what `frame` is. `None` for anything but whole TCP and UDP packets over IPv4.
pub fn seen(frame: &[u8]) -> Option<Seen<'_>> {
    let eth = EthernetFrame::new_checked(frame).ok()?;
    if eth.ethertype() != EthernetProtocol::Ipv4 {
        return None;
    }
    let ip = Ipv4Packet::new_checked(eth.payload()).ok()?;
    if ip.more_frags() || ip.frag_offset() != 0 {
        return None;
    }
    let (src, dst) = (ip.src_addr(), ip.dst_addr());
    let before = EthernetFrame::<&[u8]>::header_len() + usize::from(ip.header_len());
    match ip.next_header() {
        IpProtocol::Tcp => {
            let t = TcpPacket::new_checked(ip.payload()).ok()?;
            Some(Seen::Tcp {
                from: SocketAddrV4::new(src, t.src_port()),
                to: SocketAddrV4::new(dst, t.dst_port()),
                syn: t.syn(),
                ack: t.ack(),
                rst: t.rst(),
                len: t.payload().len(),
                head: before + usize::from(t.header_len()),
            })
        }
        IpProtocol::Udp => {
            let u = UdpPacket::new_checked(ip.payload()).ok()?;
            let (from, to) = (u.src_port(), u.dst_port());
            Some(Seen::Udp {
                from: SocketAddrV4::new(src, from),
                to: SocketAddrV4::new(dst, to),
                payload: ip.payload().get(8..usize::from(u.len()))?,
                head: before + 8,
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rubbish_is_nothing() {
        for n in 0..80 {
            for b in [0u8, 0x45, 0xff] {
                let mut f = vec![b; n];
                if n > 14 {
                    f[12] = 8;
                    f[13] = 0;
                    f[14] = 0x45;
                }
                let _ = seen(&f);
            }
        }
        assert_eq!(seen(&[]), None);
    }
}
