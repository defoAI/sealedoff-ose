// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Boots the local VPN test server.
//!
//! The server is a VM that runs WireGuard and OpenVPN with a stand-in internet behind them, so that
//! a VPN chain can be tested without a VPN provider.
//!
//! Where it fits:
//! - Used only by `vpn-test` of the developer's command line (`crates/cli/src/vpn.rs`).
//! - `chain.rs` sends a VPN appliance's datagrams here when `set_vpn_test_map` was called.

use super::guard::{appliance_state, open_session};
use super::*;
use crate::{disk, file_rw, net, SpaceManager};
use sealedoff_hypervisor::{Device, PlatformError, Vm, VmSpec};
use sealedoff_protocol::{HostMsg, NetRules};
use sealedoff_storage::{Layered, VolumeKey};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

/// A VPN server in a VM of its own, with a stand-in internet behind it, reachable from this Mac
/// at `wireguard` and `openvpn` (UDP on 127.0.0.1). Stopped when dropped.
pub struct VpnTestServer {
    vm: Box<dyn Vm>,
    root: Option<crate::disk::DiskServer>,
    home: Option<crate::disk::DiskServer>,
    pub wireguard: std::net::SocketAddr,
    pub openvpn: std::net::SocketAddr,
    pub detail: String,
}

impl Drop for VpnTestServer {
    fn drop(&mut self) {
        let _ = self.vm.stop();
        for mut d in [self.root.take(), self.home.take()].into_iter().flatten() {
            d.stop();
        }
    }
}

impl SpaceManager {
    /// Sends a VPN appliance's datagrams for the addresses in `map` to the addresses on this Mac
    /// that they map to, where the local VPN test server listens. Only the developer CLI's
    /// `vpn-test` uses this.
    pub fn set_vpn_test_map(
        &mut self,
        map: std::collections::HashMap<std::net::SocketAddrV4, std::net::SocketAddr>,
    ) {
        self.vpn_test_map = Some(map);
    }

    /// Boots the local VPN test server from `bundle` (its WireGuard and OpenVPN servers' files).
    pub fn start_vpn_test_server(&mut self, bundle: String) -> Result<VpnTestServer, EngineError> {
        use sealedoff_protocol::{VpnKind, VpnSetup};
        self.require_terms()?;
        let name = "vpn-test-server";
        let root = Layered::create(
            self.template_base(VPN_TEST_TEMPLATE)?,
            file_rw(&self.root_path(name), true)?,
            &VolumeKey::generate()?,
        )?;
        let home = Layered::create(
            self.private_base()?,
            file_rw(&self.top_path(name), true)?,
            &VolumeKey::generate()?,
        )?;
        // Serve the two disks, and boot a VM from them.
        let root = disk::DiskServer::start(&self.nbd_path(name, "root"), root, None)?;
        let home = disk::DiskServer::start(&self.nbd_path(name, "home"), home, None)?;
        let spec = VmSpec {
            space: name.into(),
            settings: sealedoff_policy::Level::AskFirst.settings(),
            cpus: 1,
            memory_mb: APPLIANCE_MEMORY_MB,
            kernel: self.base.kernel.clone(),
            initramfs: self.base.initramfs.clone(),
            devices: vec![
                Device::Console,
                Device::Entropy,
                Device::Vsock,
                Device::Disk { nbd: root.url() },
                Device::Disk { nbd: home.url() },
                Device::BrokerNet,
            ],
            mac: None,
            machine: None,
            pause_dir: None,
        };
        let mut vm = self.hypervisor.create(&spec)?;
        let peer = disk::vm_peer(vm.as_ref());
        root.admit(peer);
        home.admit(peer);
        vm.start()?;
        let link = vm
            .take_network_link()
            .ok_or_else(|| PlatformError::Backend("the test server has no network".into()))?;
        // The test server's VM can reach nothing. Two UDP ports on this Mac are forwarded to it.
        let mut b = sealedoff_netbroker::Broker::new(
            Policy::Allowlist(Vec::new()),
            Box::new(sealedoff_netbroker::SystemResolver),
            Arc::new(sealedoff_netbroker::DirectConnector),
        );
        let wg = std::net::UdpSocket::bind("127.0.0.1:0")?;
        let ov = std::net::UdpSocket::bind("127.0.0.1:0")?;
        let (wga, ova) = (wg.local_addr()?, ov.local_addr()?);
        b.publish_udp(sealedoff_netbroker::stand_ins::Published::new(wg, 51820)?);
        b.publish_udp(sealedoff_netbroker::stand_ins::Published::new(ov, 1194)?);
        net::start(
            name,
            std::os::unix::net::UnixDatagram::from(link),
            net::Upstream::Broker(Box::new(b)),
            net::Gate::Open,
        )?;
        // Tell the agent to act as the test server, and wait until it is ready.
        let conn = vm.connector().ok_or_else(|| {
            PlatformError::Backend("this backend cannot reach the test server".into())
        })?;
        let stop = AtomicBool::new(false);
        let mut s =
            open_session(&conn, Duration::from_secs(90), &stop).map_err(EngineError::Protocol)?;
        let st = appliance_state(
            &mut s,
            &HostMsg::ApplianceStart {
                role: ApplianceRole::TestVpnServer,
                rules: NetRules::Direct,
                keeps: false,
                last: true,
                vpn: Some(VpnSetup {
                    kind: VpnKind::WireGuard,
                    config: bundle,
                    username: String::new(),
                    password: String::new(),
                }),
            },
        )
        .map_err(EngineError::Protocol)?;
        if !st.ready {
            return Err(EngineError::Vpn(format!(
                "the test server did not start: {}",
                st.detail
            )));
        }
        Ok(VpnTestServer {
            vm,
            root: Some(root),
            home: Some(home),
            wireguard: wga,
            openvpn: ova,
            detail: st.detail,
        })
    }
}
