// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The network broker: the only way from a Space to the internet (requirements NW-1, NW-2, NW-3).
//!
//! A Space's network device is a stream of Ethernet frames that ends in the engine, not on the
//! Mac's network. The broker answers those frames with a TCP/IP stack of its own (smoltcp), and
//! makes the connections that the policy allows again from the Mac. A Space with no internet has no
//! network device at all.
//!
//! How it works:
//! 1. **DHCP**: the guest always gets 10.88.0.2/24. The broker is 10.88.0.1, its router and DNS
//!    server.
//! 2. **DNS**: the broker answers through a [`Resolver`]. Under an allowlist, names that are not on
//!    it do not exist.
//! 3. **TCP**: every connection of the guest ends in the broker, and a [`Connector`] makes it
//!    again. It never goes to the local network (whatever addresses that uses), loopback or
//!    link-local (NW-2). Under an allowlist it only goes to addresses that the broker's own DNS
//!    gave for allowed names.
//! 4. Everything else is dropped: ICMP, IPv6, and UDP except to a VPN's servers.
//!
//! The files beside this one:
//! - `broker/`: the broker itself, its connections and its loops.
//! - `dns/`: DNS messages, and the ways to look a name up.
//! - `addresses.rs`: which addresses a Space may never reach.
//! - `connect.rs`: making a connection from the Mac, and how many there may be.
//! - `counters.rs`: counts and lists for other threads to read.
//! - `datagrams.rs`: UDP to a VPN's servers.
//! - `device.rs`, `dhcp.rs`, `packets.rs`: frames for the stack, the DHCP answer, and frames that
//!   the broker handles itself.
//! - `filter.rs`: which kinds of frame the engine passes to a Space's appliances.
//! - `frames.rs`: Ethernet frames over a byte stream.
//! - `names.rs`: made-up addresses and the SOCKS proxy, for Tor.
//! - `seen.rs`: what a frame is about, for whoever only watches.
//! - `stand_ins.rs`: a VPN server on this Mac, for tests.
//!
//! Where it fits:
//! - The engine runs a broker for each Space (`crates/engine/src/net.rs`), for the last of a
//!   Space's appliances (`appliances/chain.rs`) and for the VMs that build templates
//!   (`templates/reach.rs`).
//! - The agent runs the same broker inside an appliance (`crates/guest-agent/src/appliance.rs`). In
//!   a Tor gateway its [`Connector`] uses Tor's SOCKS port.

mod addresses;
mod bell;
mod broker;
mod connect;
mod counters;
pub mod datagrams;
mod device;
mod dhcp;
pub mod dns;
pub mod filter;
pub mod frames;
pub mod names;
mod packets;
mod seen;
#[cfg(feature = "test-hooks")]
pub mod stand_ins;

/// The broker's DHCP answer, for links that have no broker and must answer the guest themselves.
pub use dhcp::answer as dhcp_answer;
pub use dns::{ResolvConfResolver, Resolver, SystemResolver};

pub use addresses::{
    is_benchmark_range, is_forbidden, is_near, is_near_this_mac, may_ask, this_mac_links, Link,
};
pub use bell::{Bell, Ringer};
pub use broker::{is_git, Broker, PolicySwitch, Recent, Serve, Stats, GIT_PORT, MAX_GIT};
pub(crate) use connect::FlowSlot;
pub use connect::{Connector, DirectConnector};
pub use counters::{
    clean_host_name, on_list, Counters, FlowView, KEEP_CLOSED, MAX_CLOSED, RECENT_REFUSED,
};
pub use seen::{seen, Seen};

use smoltcp::wire::EthernetAddress;
use std::net::{Ipv4Addr, SocketAddrV4};

/// The broker's address: the guest's router and DNS server.
pub const GATEWAY: Ipv4Addr = Ipv4Addr::new(10, 88, 0, 1);
pub const GUEST: Ipv4Addr = Ipv4Addr::new(10, 88, 0, 2);
/// The broker's MAC address, a locally administered one (0x73 0x6f is "so").
pub const GATEWAY_MAC: EthernetAddress = EthernetAddress([0x02, 0x73, 0x6f, 0x00, 0x00, 0x01]);

/// The most TCP connections one Space may have open at once.
///
/// Every connection uses a socket (and, while it is being made, a thread) in the engine, which
/// serves every Space. Without a limit one Space could use up the process's descriptors or threads,
/// and cut off the other Spaces' disks and networks. Beyond a limit the guest's SYN gets a reset,
/// as for a refused address. Nothing is remembered about it, so a later attempt may succeed.
pub const MAX_FLOWS: usize = 256;
/// The most connections of one Space that the Mac may still be making. Each uses a thread.
pub const MAX_CONNECTING: usize = 32;
/// The most connections open in all brokers of the process: 32 Spaces at their own limit. This is
/// within the engine's raised limit of open files (10240), with room for disks and channels.
pub const MAX_FLOWS_TOTAL: usize = 8192;

/// How long the guest may take to finish the handshake of a connection.
pub const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// The most frames from the guest that wait for the stack. Beyond this a frame is dropped (TCP
/// sends it again), so a guest that sends faster than the broker runs can't use up the engine's
/// memory.
pub const MAX_RX_QUEUE: usize = 1024;
/// How many frames are read from a VM before its broker runs again, so that a VM that sends without
/// pause can't keep its broker from running.
pub const MAX_FRAMES_PER_PASS: usize = 256;
/// The most names that are remembered for one address.
pub const MAX_NAMES_PER_ADDRESS: usize = 16;
/// The most addresses an allowlist remembers. When there is no room, the address whose last answer
/// is oldest is forgotten, so random subdomains of an allowed name can't use up memory.
pub const MAX_ALLOWED_ADDRESSES: usize = 4096;

/// How a VPN's server is reached: over UDP for WireGuard, and for OpenVPN as its file says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    Tcp,
    Udp,
}

/// What a guest may reach.
///
/// No policy allows an address that [`is_forbidden`] or [`is_near`] names, with two exceptions: a
/// made-up address that a resolver handed out for a name, and a fake address that a proxy app on
/// the Mac gave for one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Policy {
    /// Anywhere on the internet.
    Direct,
    /// Only these names and their subdomains, and only at the addresses DNS gave for them. The
    /// whole address is allowed then: every port, and every other website on the same server.
    Allowlist(Vec<String>),
    /// Any address on the internet, but no names are answered. A Tor gateway's own traffic uses
    /// this, since it needs no names.
    Addresses,
    /// Only these addresses and ports, each over its own transport, and no names. A VPN appliance
    /// uses it to reach its VPN's servers and nothing else.
    Endpoints(Vec<(SocketAddrV4, Transport)>),
}

/// For how many addresses a broker remembers the name its DNS gave them for. The app shows these
/// names, and blocked names are compared with them.
pub const MAX_REMEMBERED_NAMES: usize = 4096;
