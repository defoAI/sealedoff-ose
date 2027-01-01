// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Decides which addresses a Space may never reach (NW-2).
//!
//! These are the addresses that the internet does not route, this Mac's own, and those of the
//! networks the Mac is on. The first kind is fixed ([`is_forbidden`]). The others depend on the
//! Mac's interfaces at the moment ([`is_near`]), since some networks give their machines public
//! addresses.
//!
//! Where it fits:
//! - `broker/mod.rs` asks it before every connection, and `broker/lookups.rs` for every address in
//!   a DNS answer.

use std::net::Ipv4Addr;

/// Returns whether a Space may never reach `ip`, whatever its policy (NW-2).
pub fn is_forbidden(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
        || ip.is_unspecified()
        || (o[0] == 100 && (64..128).contains(&o[1])) // CGNAT, often the LAN side of a router.
        || o[0] >= 240
        // "This network" (0/8); IETF protocol assignments (192.0.0.0/24, which macOS's own CLAT
        // uses on IPv6-only networks); benchmarking (198.18.0.0/15, where proxy apps such as Surge
        // or ClashX answer on the Mac itself); old 6to4 relays (192.88.99.0/24).
        || o[0] == 0
        || (o[0] == 192 && o[1] == 0 && o[2] == 0)
        || is_benchmark_range(ip)
        || (o[0] == 192 && o[1] == 88 && o[2] == 99)
}

/// Returns whether `ip` is in 198.18.0.0/15, which is reserved for benchmarking.
///
/// Proxy apps on the Mac (Surge, ClashX, …) answer every name from this range in their "fake IP"
/// mode. The broker refuses these addresses, except one that the Mac's resolver gave for a name the
/// Space asked for: that is the user's own way to the internet, not a service on the Mac.
pub fn is_benchmark_range(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    o[0] == 198 && (o[1] == 18 || o[1] == 19)
}

/// An IPv4 address of one of the Mac's interfaces, and the network it is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Link {
    pub addr: Ipv4Addr,
    pub mask: Ipv4Addr,
    /// Whether other machines share this network. False for loopback, and for a point-to-point
    /// link, whose mask says nothing about which machines are near (the utun interface of a VPN app
    /// may span the whole internet).
    pub shared: bool,
}

/// Returns whether `ip` is one of the Mac's own addresses, or in a network that one of its
/// interfaces is on.
///
/// A Space must not reach the Mac's services through an address of the Mac that happens to be
/// public.
pub fn is_near(ip: Ipv4Addr, links: &[Link]) -> bool {
    links.iter().any(|l| {
        let mask = u32::from(l.mask);
        ip == l.addr
            // An empty mask would match the whole internet, so it is taken to name no network.
            || (l.shared && mask != 0 && u32::from(ip) & mask == u32::from(l.addr) & mask)
    })
}

/// Returns the answer of [`is_near`] for the interfaces this Mac has now.
pub fn is_near_this_mac(ip: Ipv4Addr) -> bool {
    is_near(ip, &this_mac_links())
}

/// Lists every IPv4 address of the Mac's interfaces. The list is read again when it is more than 5
/// seconds old, because networks change.
pub fn this_mac_links() -> Vec<Link> {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    /// The last list, and when it was read.
    static CACHE: Mutex<Option<(Instant, Vec<Link>)>> = Mutex::new(None);
    let mut c = CACHE.lock().unwrap();
    if let Some((at, list)) = c.as_ref() {
        if at.elapsed() < Duration::from_secs(5) {
            return list.clone();
        }
    }
    let mut list = Vec::new();
    // SAFETY: `getifaddrs` returned 0, so `ifs` is a list that ends in null, and it is freed once,
    // after the last entry was read. An address in it is IPv4 when its family says so.
    unsafe {
        let mut ifs: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifs) == 0 {
            let mut i = ifs;
            while !i.is_null() {
                let a = (*i).ifa_addr;
                if !a.is_null() && (*a).sa_family as i32 == libc::AF_INET {
                    let alone = (libc::IFF_LOOPBACK | libc::IFF_POINTOPOINT) as u32;
                    list.push(Link {
                        addr: ipv4_of(a),
                        mask: if (*i).ifa_netmask.is_null() {
                            Ipv4Addr::BROADCAST
                        } else {
                            ipv4_of((*i).ifa_netmask)
                        },
                        shared: (*i).ifa_flags & alone == 0,
                    });
                }
                i = (*i).ifa_next;
            }
            libc::freeifaddrs(ifs);
        }
    }
    *c = Some((Instant::now(), list.clone()));
    list
}

/// Returns the IPv4 address in `sa`. macOS may leave out the zero bytes at the end of a netmask
/// (`sa_len` says how long it is), so only the bytes that are there are read.
///
/// # Safety
///
/// `sa` must point at an IPv4 address or netmask from `getifaddrs`.
unsafe fn ipv4_of(sa: *const libc::sockaddr) -> Ipv4Addr {
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    let len = (*sa).sa_len as usize;
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let len = std::mem::size_of::<libc::sockaddr_in>();
    let at = std::mem::offset_of!(libc::sockaddr_in, sin_addr);
    let mut o = [0u8; 4];
    for (i, b) in o.iter_mut().enumerate().take(len.saturating_sub(at)) {
        *b = *(sa as *const u8).add(at + i);
    }
    Ipv4Addr::from(o)
}

/// Returns whether the Mac's resolver may be asked for `name` at all: not for a name of the local
/// network, and not for an address written as a name.
pub fn may_ask(name: &str) -> bool {
    !local_name(name) && !crate::dns::is_address(name)
}

/// Returns whether `name` asks the Mac's own network and not the internet: an mDNS name (`.local`),
/// or a single label, which the Mac's search domains would complete to a host of the local network.
fn local_name(name: &str) -> bool {
    let n = name.trim_end_matches('.').to_ascii_lowercase();
    !n.contains('.') || n.ends_with(".local")
}
