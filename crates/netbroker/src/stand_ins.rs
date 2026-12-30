// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Stand-ins for a VPN's server, on this Mac.
//!
//! [`MappedUdp`] sends datagrams for a server's address to one on this Mac. [`Published`] works in
//! the other direction: datagrams that reach a UDP port on the Mac go to a port in a VM.
//!
//! Where it fits:
//! - For tests and the developer's CLI: it is built only with the feature `test-hooks`, which no
//!   release has.
//! - The test server itself is started by `crates/engine/src/appliances/test_server.rs`.

use crate::datagrams::{frame, Datagram, UdpConnector};
use crate::{GATEWAY, GUEST};
use smoltcp::wire::EthernetAddress;
use std::collections::HashMap;
use std::io;
use std::net::{SocketAddr, SocketAddrV4, UdpSocket};

/// Sends datagrams for each key to its value, a VPN test server on this Mac.
pub struct MappedUdp(pub HashMap<SocketAddrV4, SocketAddr>);

impl UdpConnector for MappedUdp {
    fn bind(&self, dst: SocketAddrV4) -> io::Result<UdpSocket> {
        let to = self.0.get(&dst).copied().unwrap_or(SocketAddr::V4(dst));
        let s = UdpSocket::bind("127.0.0.1:0")?;
        s.connect(to)?;
        s.set_nonblocking(true)?;
        Ok(s)
    }
}

/// The first of the gateway's ports that stand for the peers of a [`Published`] socket.
const FIRST_PEER_PORT: u16 = 40000;

/// A UDP port on the Mac that is published to a port in the VM. The VM sees each peer on the Mac as
/// the gateway, on a port of its own.
pub struct Published {
    sock: UdpSocket,
    /// The port in the VM.
    vm_port: u16,
    /// The gateway's port for each peer, and in `by_port` the reverse.
    by_peer: HashMap<SocketAddr, u16>,
    by_port: HashMap<u16, SocketAddr>,
    /// The port for the next new peer.
    next: u16,
    /// The VM's MAC address, known once it has sent something.
    mac: Option<EthernetAddress>,
}

impl Published {
    /// Publishes `sock` to the port `vm_port` in the VM.
    pub fn new(sock: UdpSocket, vm_port: u16) -> io::Result<Self> {
        sock.set_nonblocking(true)?;
        Ok(Self {
            sock,
            vm_port,
            by_peer: HashMap::new(),
            by_port: HashMap::new(),
            next: FIRST_PEER_PORT,
            mac: None,
        })
    }

    /// Sends a datagram from the VM to the peer its gateway port stands for. Returns false if it is
    /// not for a published port.
    pub fn from_vm(&mut self, d: &Datagram<'_>) -> bool {
        self.mac = Some(d.mac);
        if *d.dst.ip() != GATEWAY || d.src.port() != self.vm_port {
            return false;
        }
        if let Some(peer) = self.by_port.get(&d.dst.port()) {
            let _ = self.sock.send_to(d.payload, peer);
            return true;
        }
        false
    }

    /// Adds the datagrams from peers on the Mac to `out`, as frames for the VM.
    pub fn to_vm(&mut self, out: &mut Vec<Vec<u8>>) {
        let mut buf = [0u8; 65536];
        while let Ok((n, peer)) = self.sock.recv_from(&mut buf) {
            let port = match self.by_peer.get(&peer) {
                Some(p) => *p,
                None => {
                    let p = self.next;
                    self.next = p.checked_add(1).unwrap_or(FIRST_PEER_PORT);
                    self.by_peer.insert(peer, p);
                    // After all ports were used once, the earlier peer of this port loses it.
                    if let Some(old) = self.by_port.insert(p, peer) {
                        self.by_peer.remove(&old);
                    }
                    p
                }
            };
            // The VM's MAC address is not known before it has sent something; a broadcast reaches
            // it too.
            let mac = self.mac.unwrap_or(EthernetAddress::BROADCAST);
            out.push(frame(
                mac,
                SocketAddrV4::new(GATEWAY, port),
                SocketAddrV4::new(GUEST, self.vm_port),
                &buf[..n],
            ));
        }
    }

    /// Returns the address of the port on the Mac.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.sock.local_addr()
    }

    /// Returns the socket's file descriptor, for a run loop to wait on.
    #[cfg(unix)]
    pub fn fd(&self) -> i32 {
        use std::os::fd::AsRawFd;
        self.sock.as_raw_fd()
    }
}
