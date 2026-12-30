// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Limits what a builder VM reaches on the internet: the package repositories, and the hosts that
//! its kits and its translations name.
//!
//! A builder VM has no way out but its network link, and the broker at the other end of that link
//! connects only to the names on its list. In a development run a package cache on this Mac can
//! stand in for the repositories; a release build has no code for that.
//!
//! Where it fits:
//! - `build.rs` and `catalog.rs` call [`give_internet`] for their VMs. The broker is the crate
//!   `sealedoff_netbroker`.

use sealedoff_netbroker::{Broker, Policy};
use std::sync::Arc;

/// The hosts that every builder VM with a network may reach: the package repository and its
/// catalog. Kits, translations and the files that a stock template downloads may each add hosts by
/// name ([`super::BuildJob::reach`] lists them all); a builder reaches nothing else.
pub const REPOSITORIES: &[&str] = &["dl-cdn.alpinelinux.org", "appstream.alpinelinux.org"];

/// The hosts of Firefox's and Thunderbird's translations, which come from Mozilla because Alpine
/// has no packages for them. The second host keeps the versions that the first one no longer has.
pub(crate) const TRANSLATIONS: &[&str] = &["releases.mozilla.org", "archive.mozilla.org"];

/// Connects a builder VM to a broker that lets it reach `hosts` and nothing else (and, in a
/// development run, the package cache). Returns the broker's counters, or `None` when the VM has no
/// network device. The broker runs in a thread named after `name`.
pub(crate) fn give_internet(
    vm: &mut dyn sealedoff_hypervisor::Vm,
    hosts: Vec<String>,
    name: &str,
) -> std::io::Result<Option<Arc<sealedoff_netbroker::Counters>>> {
    let Some(link) = vm.take_network_link() else {
        return Ok(None);
    };
    let broker = builder_broker(hosts);
    let counters = broker.counters();
    let link = std::os::unix::net::UnixDatagram::from(link);
    std::thread::Builder::new()
        .name(format!("broker {name}"))
        .spawn(move || broker.run(link))?;
    Ok(Some(counters))
}

/// Returns the broker for a builder: a development run's if it has a package cache, the usual one
/// otherwise.
fn builder_broker(hosts: Vec<String>) -> Broker {
    #[cfg(any(test, feature = "dev-keys"))]
    if let Some(broker) = mirror::broker(&hosts) {
        return broker;
    }
    Broker::new(
        Policy::Allowlist(hosts),
        Box::new(sealedoff_netbroker::SystemResolver),
        Arc::new(sealedoff_netbroker::DirectConnector),
    )
}

#[cfg(any(test, feature = "dev-keys"))]
pub use mirror::use_dev_mirror;

/// The package cache of a development run. A release build is compiled without this module, so it
/// can't be pointed at another package source.
#[cfg(any(test, feature = "dev-keys"))]
mod mirror {
    use sealedoff_netbroker::{
        Broker, Connector, DirectConnector, Policy, Resolver, SystemResolver,
    };
    use sealedoff_protocol::DEV_MIRROR_NAME;
    use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
    use std::sync::Arc;

    /// The made-up address for the cache's name. It is in the broker's own range and is never
    /// routed.
    const DEV_MIRROR_ADDR: Ipv4Addr = Ipv4Addr::new(10, 255, 255, 253);

    /// The port the cache listens on, once it is set.
    static DEV_MIRROR: std::sync::OnceLock<u16> = std::sync::OnceLock::new();

    /// Makes builder VMs fetch Alpine's packages and catalog through the cache that listens on this
    /// Mac's loopback `port` (`scripts/dev-mirror.py`). What apk checks stays the same: every
    /// package against the signed index, and the index against Alpine's keys in the signed base.
    pub fn use_dev_mirror(port: u16) {
        // The port can be set only once; a second call changes nothing.
        let _ = DEV_MIRROR.set(port);
    }

    /// Resolves names as the Mac does, and the cache's name to its made-up address.
    struct MirrorResolver;

    impl Resolver for MirrorResolver {
        fn resolve_a(&self, name: &str) -> Vec<Ipv4Addr> {
            if name
                .trim_end_matches('.')
                .eq_ignore_ascii_case(DEV_MIRROR_NAME)
            {
                return vec![DEV_MIRROR_ADDR];
            }
            SystemResolver.resolve_a(name)
        }
        fn is_virtual(&self, addr: Ipv4Addr) -> bool {
            addr == DEV_MIRROR_ADDR
        }
    }

    /// Connects the cache's made-up address to the cache on this Mac's loopback, on port 80 only.
    /// Every other connection is made as usual.
    struct MirrorConnector(u16);

    impl MirrorConnector {
        /// Returns the address to connect to for `dst`.
        pub(crate) fn target(&self, dst: SocketAddrV4) -> std::io::Result<SocketAddrV4> {
            if *dst.ip() != DEV_MIRROR_ADDR {
                return Ok(dst);
            }
            if dst.port() != 80 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionRefused,
                    "the dev mirror answers on port 80 only",
                ));
            }
            Ok(SocketAddrV4::new(Ipv4Addr::LOCALHOST, self.0))
        }
    }

    impl Connector for MirrorConnector {
        fn connect(&self, dst: SocketAddrV4) -> std::io::Result<TcpStream> {
            DirectConnector.connect(self.target(dst)?)
        }
        fn connect_while(
            &self,
            dst: SocketAddrV4,
            wanted: &std::sync::atomic::AtomicBool,
        ) -> std::io::Result<TcpStream> {
            DirectConnector.connect_while(self.target(dst)?, wanted)
        }
    }

    /// Returns a broker for `hosts` and the cache, if this run has a cache.
    pub(super) fn broker(hosts: &[String]) -> Option<Broker> {
        let port = *DEV_MIRROR.get()?;
        let mut hosts = hosts.to_vec();
        hosts.push(DEV_MIRROR_NAME.to_string());
        Some(Broker::new(
            Policy::Allowlist(hosts),
            Box::new(MirrorResolver),
            Arc::new(MirrorConnector(port)),
        ))
    }
}
