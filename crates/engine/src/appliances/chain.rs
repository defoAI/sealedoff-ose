// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Starts and stops the appliances of a Space, and changes how a Space reaches the internet.
//!
//! An appliance is a small VM (a firewall, Pi-hole, Tor or a VPN) that a Space's traffic passes
//! through. Its root disk is new at every start. Its home disk is kept, under a key derived from the
//! Space's, unless the Space forgets.
//!
//! How it works:
//! 1. `start_chain` boots the VMs that the Space's record names, nearest the Space first. Only the
//!    last one may reach the internet.
//! 2. It hands them to the guard ([`super::guard`]), which connects them, checks them and opens the
//!    Space's gate.
//! 3. `set_internet` changes the record. `internet_follows` then disconnects a running Space, stops
//!    the old chain and starts the new one.
//! 4. If an appliance's template is still being built, the Space waits with its gate shut, and
//!    `start_waiting_chains` starts the chain when the build has finished.
//!
//! Where it fits:
//! - `start.rs` starts a chain with its Space, and `stop.rs` stops it.
//! - The app asks for `network_status` to show how a Space is connected.
//! - The network links themselves are in `net.rs`.

use super::guard::{guard, ApplianceRun, Chain, Wiring};
use super::*;
use crate::net::{self, NetHandle};
use crate::{disk, file_rw, monitor, Applied, SpaceManager, SpaceRecord};
use sealedoff_hypervisor::{Device, PlatformError, VmSpec, VsockConnect};
use sealedoff_storage::{Layered, StorageError, VolumeKey};
use std::fs;
use std::sync::{Arc, Mutex};

/// Derives an appliance's own disk key from its Space's key. The disk can therefore be opened only
/// while the Space is open, and no further key has to be stored. A plain hash is enough to derive
/// it: the Space's key is 64 random bytes of a fixed length, and neither key is ever shown.
fn appliance_key(space: &VolumeKey, vm: &str) -> VolumeKey {
    use sha2::{Digest, Sha512};
    let mut h = Sha512::new();
    h.update(b"sealedoff appliance home v1\0");
    h.update(space.expose());
    h.update(vm.as_bytes());
    VolumeKey::from_bytes(&zeroize::Zeroizing::new(h.finalize().into()))
}

impl SpaceManager {
    /// Returns the way out for a Space without appliances: a process of its own, which gets each name
    /// and connection from the engine under the Space's rules.
    pub(crate) fn shut_in(&self, r: &SpaceRecord) -> net::Upstream {
        net::Upstream::ShutIn(Box::new(crate::shut_in::ShutIn::new(
            crate::shut_in::Parts {
                host: self.net_host.clone(),
                names: Arc::new(sealedoff_netbroker::SystemResolver),
                reaches: Arc::new(sealedoff_netbroker::DirectConnector),
                rules: self.rules_of(r),
            },
        )))
    }

    /// Sets what starts the Spaces' network processes. Without it no Space is online.
    pub fn set_net_host(&mut self, host: Arc<dyn sealedoff_net_keeper::Host>) {
        self.net_host = Some(host);
    }

    /// Starts Space `id`'s network process again, or runs the checks of its appliances again.
    pub fn firewall_again(&self, id: &str) -> Result<(), EngineError> {
        self.record(id)?;
        if let Some(run) = self.running.get(id) {
            match (&run.chain, &run.net) {
                (Some(c), _) => c.recheck(),
                (None, Some(n)) => n.try_again(),
                _ => {}
            }
        }
        Ok(())
    }

    /// Checks that the template of every appliance in `kinds` is built on the current base. If one
    /// is not, the error is [`EngineError::NotReady`]; the app then builds it (`templates_to_build`
    /// lists it) and tries again.
    pub fn appliances_ready(&self, kinds: &[ApplianceKind]) -> Result<(), EngineError> {
        for k in kinds {
            // These need nothing but the base, which has no template to build.
            if matches!(k, ApplianceKind::Relay | ApplianceKind::Firewall) {
                continue;
            }
            let ready = self
                .templates
                .templates
                .get(k.template())
                .is_some_and(|t| !t.needs_build_now(&crate::hex(&self.base.sha256)));
            if !ready {
                return Err(EngineError::NotReady(k.key().into()));
            }
        }
        Ok(())
    }

    /// Boots the appliances of a Space and starts their guard. The Space's link is connected to the
    /// first one once the guard has connected the appliances with each other. `space` reaches the
    /// Space's own agent, for the checks that run inside the Space. If any appliance fails to
    /// start, those already started are stopped again.
    pub(crate) fn start_chain(
        &self,
        record: &SpaceRecord,
        kinds: &[ApplianceKind],
        space_net: &NetHandle,
        space: Option<Arc<dyn VsockConnect>>,
        key: &VolumeKey,
    ) -> Result<Chain, EngineError> {
        let id = &record.id;
        space_net.set_offline(record.settings().network == sealedoff_policy::Network::None);
        let keeps = !record.disposable;
        // Boot the VMs, nearest the Space first.
        let vpn = match kinds.contains(&ApplianceKind::Vpn) {
            true => Some(self.vpn_setup(id, key)?),
            false => None,
        };
        let mut runs: Vec<ApplianceRun> = Vec::new();
        let started = (|| {
            let mut wired = Vec::new();
            for (i, kind) in kinds.iter().enumerate() {
                let last = (i + 1 == kinds.len()).then(|| chain_last_hop_policy(kinds));
                let (run, connector, link) = self.boot_appliance(record, *kind, last, key)?;
                wired.push((*kind, connector, link));
                runs.push(run);
            }
            // Then start the guard, which connects them and runs the checks.
            let views = runs
                .iter()
                .zip(kinds)
                .map(|(run, kind)| ApplianceView {
                    kind: *kind,
                    vm: run.name.clone(),
                    keeps,
                })
                .collect();
            let status = NetStatus::fresh(NetState::Checking, kinds, views);
            let (_, _, last) = wired.last().expect("a chain has an appliance");
            let wiring = Wiring {
                space_name: record.name.clone(),
                space,
                space_net: space_net.clone(),
                last_counters: last.counters.clone(),
                appliances: wired,
                rules: self.rules_of(record),
                keeps,
                vpn,
                allowed: record.pihole_allowed.clone(),
            };
            let status = Arc::new(Mutex::new(status));
            Ok(guard(wiring, &mut runs, kinds.to_vec(), status)?)
        })();
        // If anything failed, stop what was started.
        if started.is_err() {
            for run in runs {
                run.stop();
            }
            self.remove_appliance_layers(id, !keeps, &[]);
        }
        started
    }

    /// Boots one appliance of the Space `record`. Returns the running VM, how to reach its agent,
    /// and its network link. `last` is given for the last appliance of a chain only, and is the
    /// policy under which it reaches the Mac's broker. Any other appliance reaches nothing until
    /// the guard has joined it to the next one.
    fn boot_appliance(
        &self,
        record: &SpaceRecord,
        kind: ApplianceKind,
        last: Option<Policy>,
        key: &VolumeKey,
    ) -> Result<(ApplianceRun, Arc<dyn VsockConnect>, NetHandle), EngineError> {
        let id = &record.id;
        let name = vm_name(id, kind);
        // Serve the two disks: a new root over the template's image, and the appliance's home.
        let owner = match self.accounts {
            true => Some(
                crate::accounts::lookup(id)
                    .ok_or_else(|| EngineError::NoAccount(crate::accounts::name(id)))?,
            ),
            false => None,
        };
        let root = Layered::create(
            self.template_base(kind.template())?,
            file_rw(&self.root_path(&name), true)?,
            &VolumeKey::generate()?,
        )?;
        let home = self.appliance_home(&name, (!record.disposable).then_some(key))?;
        let root = disk::DiskServer::start(&self.nbd_path(&name, "root"), root, owner)?;
        let home = disk::DiskServer::start(&self.nbd_path(&name, "home"), home, owner)?;
        let spec = VmSpec {
            space: name.clone(),
            settings: sealedoff_policy::Level::AskFirst.settings(),
            cpus: APPLIANCE_CPUS,
            memory_mb: APPLIANCE_MEMORY_MB,
            kernel: self.base.kernel.clone(),
            initramfs: self.base.initramfs.clone(),
            devices: vec![
                Device::Console,
                Device::Entropy,
                Device::Vsock,
                Device::Balloon,
                Device::Disk { nbd: root.url() },
                Device::Disk { nbd: home.url() },
                Device::BrokerNet,
            ],
            mac: None,
            machine: None,
            pause_dir: None,
        };
        let worker = sealedoff_hypervisor::NewWorker::before();
        // Start the VM, and admit its process to the disks.
        let mut vm = self.hypervisor.create(&spec)?;
        // Only this appliance's VM may open its disks.
        let peer = disk::vm_peer(vm.as_ref());
        root.admit(peer);
        home.admit(peer);
        vm.start()?;
        let connector = vm.connector().ok_or_else(|| {
            PlatformError::Backend("this backend cannot reach an appliance".into())
        })?;
        let link = vm
            .take_network_link()
            .ok_or_else(|| PlatformError::Backend("an appliance has no network".into()))?;
        // Connect its network link: the last appliance to the Mac's broker, any other to nothing
        // for now.
        let up = match last {
            Some(policy) => {
                #[cfg_attr(
                    not(feature = "dev-hooks"),
                    expect(unused_mut, reason = "the test server's way out is set below")
                )]
                let mut b = sealedoff_netbroker::Broker::new(
                    policy,
                    Box::new(sealedoff_netbroker::SystemResolver),
                    Arc::new(sealedoff_netbroker::DirectConnector),
                );
                // Set by the developer CLI's `vpn-test` alone.
                #[cfg(feature = "dev-hooks")]
                if let Some(map) = &self.vpn_test_map {
                    b.set_udp_connector(Arc::new(sealedoff_netbroker::stand_ins::MappedUdp(
                        map.clone(),
                    )));
                }
                net::Upstream::Broker(Box::new(b))
            }
            None => net::Upstream::Nothing,
        };
        let link = net::start(&name, link.into(), up, net::Gate::Open)?;
        // Show the VM on the page that lists what is running.
        let watch = self.monitor.watch(
            format!("appliance:{name}"),
            monitor::Watch {
                kind: monitor::Kind::Appliance,
                subject: id.clone(),
                pid: vm.pid(),
                worker: worker.found(),
                cpus: spec.cpus,
                memory_mb: spec.memory_mb,
                disks: vec![root.counters.clone(), home.counters.clone()],
                net: Some(link.counters.clone()),
                steps: None,
            },
        );
        let run = ApplianceRun {
            name,
            vm,
            root,
            home,
            watch,
        };
        Ok((run, connector, link))
    }

    /// Opens the home disk of appliance `name`. With the Space's key in `space`, the disk is kept
    /// and holds what the appliance wrote before, such as Tor's entry guards. For a Space that
    /// forgets, `space` is `None`: the disk starts empty, under a key that is never stored.
    fn appliance_home(
        &self,
        name: &str,
        space: Option<&VolumeKey>,
    ) -> Result<Layered<fs::File, fs::File>, EngineError> {
        let top = self.top_path(name);
        let Some(space) = space else {
            let key = VolumeKey::generate()?;
            return Ok(Layered::create(
                self.private_base()?,
                file_rw(&top, true)?,
                &key,
            )?);
        };
        let key = appliance_key(space, name);
        if top.exists() {
            match Layered::open(self.private_base()?, file_rw(&top, false)?, &key) {
                Ok(disk) => return Ok(disk),
                // The file could not be read, but its contents may be intact, so it is not
                // overwritten.
                Err(e @ StorageError::Io(_)) => return Err(e.into()),
                // The Space's key changed (a restore, a new recovery key), or a write was cut
                // short. The appliance can make the contents again, and without a new disk the
                // Space would stay offline.
                Err(e) => sealedoff_devlog::event!(Warn, "net", name, "its disk begins again: {e}"),
            }
        }
        Ok(Layered::create(
            self.private_base()?,
            file_rw(&top, true)?,
            &key,
        )?)
    }

    /// Stops the chain of Space `id` and deletes its appliances' root disks. With `forget`, their
    /// home disks are deleted too.
    pub(crate) fn stop_chain(&self, id: &str, chain: Option<Chain>, forget: bool) {
        if let Some(c) = chain {
            c.stop();
        }
        self.remove_appliance_layers(id, forget, &[]);
    }

    /// Delete the root layers of Space `id`'s appliances (`volumes/<id>.<kind>.root`). With `tops`,
    /// their home disks (`.top`) are deleted too, except those of the kinds in `keep`.
    pub(crate) fn remove_appliance_layers(&self, id: &str, tops: bool, keep: &[ApplianceKind]) {
        let Ok(dir) = fs::read_dir(self.dir.join("volumes")) else {
            return;
        };
        for e in dir.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            for kind in ApplianceKind::ALL {
                let vm = vm_name(id, kind);
                let root = name == format!("{vm}.root");
                let top = name == format!("{vm}.top") && tops && !keep.contains(&kind);
                if root || top {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
    }

    /// Returns how Space `id` reaches the internet now, for the screen.
    pub fn network_status(&self, id: &str) -> NetStatus {
        let Some(r) = self.spaces.get(id) else {
            return NetStatus::plain(NetState::Normal);
        };
        // A Space whose settings give it no internet reaches nothing, whichever way its record says
        // it would connect, so its status is "off".
        if !r.airgapped() && r.settings().network == sealedoff_policy::Network::None {
            return NetStatus::plain(NetState::Off);
        }
        // A running chain knows its own status.
        let running = self.running.get(id);
        if let Some(c) = running.and_then(|x| x.chain.as_ref()) {
            return c.status.lock().unwrap().clone();
        }
        // Otherwise the status follows from the record, and from the error if the chain did not
        // start.
        let error = running.and_then(|x| x.chain_error.clone());
        let kinds = &r.chain()[..];
        match &r.internet {
            Internet::Off => NetStatus::plain(NetState::Off),
            Internet::Airgapped => NetStatus::plain(NetState::Airgapped),
            // A process on the Mac carries its network. While that is started again, it is offline.
            Internet::Normal if kinds.is_empty() => {
                use crate::shut_in::State;
                let net = running.and_then(|x| x.net.as_ref());
                NetStatus::plain(match net.map(|n| n.shut_in()) {
                    None | Some(State::Runs) => NetState::Normal,
                    Some(State::Starting) => NetState::Checking,
                    Some(State::Failed) => NetState::Failed,
                })
            }
            Internet::Normal | Internet::Through(_) => {
                let views = kinds
                    .iter()
                    .map(|k| ApplianceView {
                        kind: *k,
                        vm: vm_name(id, *k),
                        keeps: !r.disposable,
                    })
                    .collect();
                let preparing = self.appliances_ready(kinds).is_err();
                let mut s = NetStatus::fresh(
                    if preparing {
                        NetState::Preparing
                    } else {
                        NetState::Checking
                    },
                    kinds,
                    views,
                );
                // The chain has not started yet (the Space is stopped, or a template is being
                // built), so nothing has been checked and the gate is shut.
                s.gate = "closed";
                if let Some(e) = error {
                    s.state = NetState::Failed;
                    if let Some(x) = s.steps.first_mut() {
                        x.state = CheckState::Failed;
                        x.detail = e;
                    }
                    for x in s.steps.iter_mut().skip(1) {
                        x.state = CheckState::NotRun;
                    }
                }
                s
            }
        }
    }

    /// Runs the network checks of Space `id` again (*Test again* in the app). If its appliances did
    /// not start, try to start them again.
    pub fn recheck_network(&mut self, id: &str) -> Result<(), EngineError> {
        self.record(id)?;
        if let Some(r) = self.running.get_mut(id) {
            match &r.chain {
                Some(c) => c.recheck(),
                None => {
                    r.chain_error = None;
                    self.start_waiting_chains();
                }
            }
        }
        Ok(())
    }

    /// Changes how Space `id` reaches the internet. A running Space changes at once, except that
    /// one started without a network device ("No internet", or the preset for no internet) gets the
    /// device at its next start. If the record cannot be saved, the error is returned and the old
    /// way stays, but turning the internet off still holds until SealedOff ends.
    pub fn set_internet(&mut self, id: &str, internet: Internet) -> Result<Applied, EngineError> {
        internet.check()?;
        let record = self.record(id)?.clone();
        // Airgapped is chosen when a Space is made, and is for good.
        if record.internet == Internet::Airgapped {
            return Err(EngineError::Airgapped(record.name));
        }
        if internet == Internet::Airgapped {
            return Err(EngineError::AirgappedAtCreation);
        }
        // A Mac Space has no agent that could run the checks from inside it.
        if record.is_mac() && !internet.appliances().is_empty() {
            return Err(EngineError::MacNoAppliances(record.name));
        }
        if internet.appliances().contains(&ApplianceKind::Vpn)
            && record.vpn.is_none()
            && !self.vpn_in_memory.contains_key(id)
        {
            return Err(EngineError::Vpn(CHOOSE_VPN.into()));
        }
        if record.internet == internet {
            return Ok(Applied::Now);
        }
        // Save the change, and bring a running Space into line with it.
        let r = self.spaces.get_mut(id).expect("checked above");
        r.internet = internet;
        let saved = self.save_change(id, record.clone());
        // When saving failed, the record is as before, unless the internet was turned off:
        // `save_change` keeps a stricter setting in memory, and that one must take effect.
        let applied = match self.record(id)?.internet == record.internet {
            true => Applied::Now,
            false => self.internet_follows(id),
        };
        saved.map(|()| applied)
    }

    /// Bring Space `id` into line with its record after its way to the internet changed there. A
    /// running Space changes over at once.
    pub(crate) fn internet_follows(&mut self, id: &str) -> Applied {
        let record = self.spaces[id].clone();
        let internet = record.internet.clone();
        // The home disk of an appliance the Space no longer uses is deleted now. An appliance it
        // still uses keeps its disk, whatever its place in the chain.
        let chain = record.chain();
        if !self.running.contains_key(id) {
            self.remove_appliance_layers(id, true, &chain);
        }
        let Some(running) = self.running.get_mut(id) else {
            return Applied::Now;
        };
        let Some(link) = running.net.clone() else {
            return if internet == Internet::Off {
                Applied::Now
            } else {
                Applied::NetworkDeviceOnNextStart
            };
        };
        // Disconnect the Space's link first, so that nothing leaves while the way out changes.
        link.set_upstream(net::Upstream::Nothing);
        let old = running.chain.take();
        running.chain_error = None;
        if let Some(c) = old {
            c.stop();
        }
        // Delete the disks of the appliances that are no longer used, then connect the Space the
        // new way.
        let keep: &[ApplianceKind] = if record.disposable { &[] } else { &chain };
        self.remove_appliance_layers(id, true, keep);
        match &internet {
            Internet::Off | Internet::Airgapped => {}
            Internet::Normal if chain.is_empty() => {
                link.set_gate(net::Gate::Open);
                link.set_upstream(self.shut_in(&record));
            }
            Internet::Normal | Internet::Through(_) => {
                link.set_gate(net::Gate::Closed);
                self.start_waiting_chains();
            }
        }
        Applied::Now
    }

    /// Starts the appliances of every running Space that waits for them (their templates were being
    /// built). Called when a template build has finished and when a Space's way to the internet
    /// changes.
    pub fn start_waiting_chains(&mut self) {
        let waiting: Vec<String> = self
            .running
            .iter()
            .filter(|(_, r)| r.chain.is_none() && r.chain_error.is_none() && r.net.is_some())
            .map(|(id, _)| id.clone())
            .collect();
        for id in waiting {
            let Some(record) = self.spaces.get(&id).cloned() else {
                continue;
            };
            // Leave out a Space whose templates are still being built.
            let kinds = record.chain();
            if kinds.is_empty() || self.appliances_ready(&kinds).is_err() {
                continue;
            }
            let r = self.running.get(&id).expect("listed above");
            let (link, connector) = (r.net.clone().expect("listed above"), r.vm.connector());
            let key = VolumeKey::from_bytes(r.key.expose());
            link.set_gate(net::Gate::Probes);
            let started = self.start_chain(&record, &kinds, &link, connector, &key);
            let r = self.running.get_mut(&id).expect("listed above");
            match started {
                Ok(c) => r.chain = Some(c),
                Err(e) => {
                    link.set_gate(net::Gate::Closed);
                    // The reason goes to the screen only, not to this log line: it may name a VPN's
                    // server.
                    crate::error::say(format_args!("{id}: its appliances did not start"));
                    r.chain_error = Some(e.to_string());
                }
            }
        }
    }
}
