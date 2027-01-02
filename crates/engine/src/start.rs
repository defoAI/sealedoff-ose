// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Starts and restarts Spaces.
//!
//! Starting a Space boots its virtual machine from its template and gives it its files. The order
//! matters: nothing of a Space is opened before the boot files check out, and the VM never holds a
//! key. The engine keeps the key and serves the disks already decrypted, to that one VM process
//! alone.
//!
//! How it works:
//! 1. The boot files and the template's image are checked.
//! 2. The Space's key is opened: by the user's Touch ID, a password, or a key the engine still
//!    holds.
//! 3. Two encrypted disks are opened and served: the root, which is new at every start, and the
//!    Space's home.
//! 4. The VM is made and started, and only its process may connect to the disks.
//! 5. Its network link goes to the broker or to its appliances, its sound to a player.
//! 6. The running Space is entered in the list of running Spaces.
//!
//! Where it fits:
//! - Called by the app (`crates/host/src/engine/lifecycle.rs`), by `keeprunning.rs`, and by
//!   `spacefile.rs` to move files.
//! - Opening the key is in `keybind.rs` and `opening.rs`; a Mac Space is started in `macs.rs`;
//!   stopping is in `stop.rs`.

use crate::error::said;
use crate::keybind::{OpenedKey, Secret};
use crate::templates::EMPTY_TEMPLATE;
use crate::{
    accounts, appliances, disk, file_rw, monitor, net, size, EngineError, RunFiles, Running,
    SpaceManager, SpaceRecord, Unlock,
};
use sealedoff_hypervisor::{Device, Vm, VmSpec};
use sealedoff_policy::Network;
use sealedoff_storage::{BaseImage, Layered, VolumeKey};
use std::fs::File;

/// The display memory of a Space. Each window takes two frames of it: 41.5 MB for a window of 1440
/// × 900 points on a Retina screen (2 × 2880 × 1800 pixels of 4 bytes), so there is room for 24 of
/// those. A window beyond that can't be shown. A page takes the Mac's memory only once it is drawn
/// into.
const DISPLAY_MEMORY: u64 = 1 << 30;

/// What a Space boots: one version of its template, with its image checked.
struct System {
    /// The template this is a version of.
    template: String,
    /// The checked image under the root disk.
    image: BaseImage<File>,
    /// The hash of the version, to notice later that the template has a newer one.
    version: Option<String>,
    /// The file that version is in, or `None` for the signed base.
    file: Option<String>,
    /// The ids of the apps in it.
    apps: Vec<String>,
    /// Whether its agent understands a message about the language.
    knows_languages: bool,
}

/// A Space's two disks while they are served. The fields are dropped in this order, so the files
/// are deleted once nothing serves them; the VM is made after this and is gone by then too. A file
/// that could not be deleted gives nothing away: its key was only in memory, and the next start
/// empties it.
struct Disks {
    /// The server of the root disk, and below that of the home.
    root: disk::DiskServer,
    home: disk::DiskServer,
    /// Makes both wait while the Mac is full.
    hold: std::sync::Arc<disk::Hold>,
    /// The home's key.
    key: VolumeKey,
    /// The key of the root disk. It is stored only inside a pause, sealed.
    root_key: VolumeKey,
    /// The files that exist only while the Space runs, deleted when this is dropped.
    files: RunFiles,
}

/// The VM of a Linux Space that was started or resumed, with its disks and what it was made with.
/// The fields are dropped in this order, so the VM goes before its disks.
pub(crate) struct Started {
    pub(crate) vm: Box<dyn Vm>,
    pub(crate) root: disk::DiskServer,
    pub(crate) home: disk::DiskServer,
    /// Makes both wait while the Mac is full.
    pub(crate) hold: std::sync::Arc<disk::Hold>,
    pub(crate) key: VolumeKey,
    pub(crate) root_key: VolumeKey,
    pub(crate) spec: VmSpec,
    pub(crate) size_mb: u64,
    pub(crate) booted: Option<String>,
    pub(crate) image: Option<String>,
    pub(crate) booted_apps: Vec<String>,
    /// Whether its agent understands what it is told of a language.
    pub(crate) knows_languages: bool,
    pub(crate) worker: sealedoff_hypervisor::NewWorker,
}

impl SpaceManager {
    /// Starts Space `id`: opens its key (the KeyStore asks the user), opens its disks and boots the
    /// VM. A Space that forgets starts with a clean home under a key held only in memory (SP-3); a
    /// paused one resumes.
    pub fn start(&mut self, id: &str) -> Result<(), EngineError> {
        self.start_unlocked(id, Unlock::KeyStore)
    }

    /// Starts a Space without Touch ID: the master password opens the key that was wrapped for it
    /// (SE-2).
    pub fn start_with_master_password(
        &mut self,
        id: &str,
        password: &str,
    ) -> Result<(), EngineError> {
        self.start_unlocked(id, Unlock::Fallback(Secret::MasterPassword(password)))
    }

    /// Starts a Space with its own password. If it is right, a new Touch ID period begins.
    pub fn start_with_own(&mut self, id: &str, password: &str) -> Result<(), EngineError> {
        self.start_unlocked(id, Unlock::Own(password))
    }

    /// Starts a Space with the printed recovery key (SE-5), for example on a new Mac.
    pub fn start_with_recovery(
        &mut self,
        id: &str,
        recovery: &sealedoff_keyring::RecoveryKey,
    ) -> Result<(), EngineError> {
        self.start_unlocked(id, Unlock::Fallback(Secret::Recovery(recovery)))
    }

    /// Starts Space `id`, with its key opened as `how` says. Every other start goes through here.
    pub(crate) fn start_unlocked(&mut self, id: &str, how: Unlock<'_>) -> Result<(), EngineError> {
        // What happens inside a Space that forgets goes into no log.
        if self.spaces.get(id).is_some_and(|r| r.disposable) {
            sealedoff_devlog::private(id);
        }
        let mut timed = sealedoff_devlog::span("space", id, || "start".into());
        let out = self.start_timed(id, how, &mut timed);
        // The Space did not start, so its VPN file leaves memory. A throwaway keeps it: it was lent
        // the file before its start, and loses it when it is forgotten.
        if !self.running.contains_key(id) && !self.is_throwaway(id) {
            self.vpn_in_memory.remove(id);
        }
        timed.end(out.as_ref().err());
        out
    }

    /// Does the work of [`Self::start_unlocked`], and notes in `timed` when each step was done.
    fn start_timed(
        &mut self,
        id: &str,
        how: Unlock<'_>,
        timed: &mut sealedoff_devlog::Span,
    ) -> Result<(), EngineError> {
        self.may_start(id)?;
        // The boot files come first: nothing of a Space is opened or served before its image checks
        // out.
        self.verify_boot_files()?;
        timed.step("boot files checked");
        let record = self.record_to_start(id)?;
        if self.running.contains_key(id) {
            return self.resume(id, &record, how);
        }
        self.fresh.remove(id);
        // A Space that was paused to the disk comes back as it was, once its key is opened.
        if self.paused.contains_key(id) {
            let opened = self.open_key(id, &record, how)?;
            timed.step("key unlocked");
            self.snapshot_before_assistant(&record);
            return self.resume_begin(id, &record, opened);
        }
        // A Mac Space boots from its own disk, with no template and no root disk made by SealedOff.
        if record.is_mac() {
            let opened = self.open_key(id, &record, how)?;
            timed.step("key unlocked");
            let key = VolumeKey::from_bytes(opened.key.expose());
            self.start_mac(id, &record, key)?;
            // The key is marked as working only after the disk opened with it. The Mac already
            // runs, so a mark that can't be saved now is saved at its next start.
            said(
                format_args!("{id}: its key's mark is not kept"),
                self.key_worked(id, &opened),
            );
            return Ok(());
        }
        // Check the template's image before the user is asked for anything.
        let system = self.system_to_boot(&record)?;
        timed.step("template's image ready");
        // A throwaway holds nothing of anyone's, so it has no stored key and nobody is asked.
        let opened = if record.throwaway {
            None
        } else {
            Some(self.open_key(id, &record, how)?)
        };
        timed.step("key unlocked");
        // A Space whose assistant may work without asking gets a snapshot as it starts, so that
        // everything the assistant does can be undone. This comes after its key is opened: if the
        // user cancels that, no assistant starts and no snapshot is needed.
        self.snapshot_before_assistant(&record);
        // Made before the VM, so that the disks still exist when a failure drops the VM.
        let disks = self.open_disks(id, &record, system.image, opened)?;
        timed.step("disks opened");
        // Describe the VM and make it.
        let spec = self.spec(&record, [disks.root.url(), disks.home.url()]);
        let worker = sealedoff_hypervisor::NewWorker::before();
        let mut vm = self.hypervisor.create(&spec)?;
        timed.step("VM made");
        // Only this VM's own process may open its disks.
        let peer = disk::vm_peer(vm.as_ref());
        disks.root.admit(peer);
        disks.home.admit(peer);
        vm.start()?;
        timed.step("VM booting");
        // A Space has now started on this version of the template, so *Undo* may go back to it.
        if !self.file_jobs.contains(id) {
            self.template_ran(&system.template);
        }
        let Disks {
            root,
            home,
            hold,
            key,
            root_key,
            files,
        } = disks;
        let (_, size_mb) = size::of(&record, self.host);
        self.settle_started(
            &record,
            Started {
                vm,
                root,
                home,
                hold,
                key,
                root_key,
                spec,
                size_mb,
                booted: system.version,
                image: system.file,
                booted_apps: system.apps,
                knows_languages: system.knows_languages,
                worker,
            },
        )?;
        timed.step("network given");
        // The Space runs now, so its files stay until it is locked.
        files.keep();
        self.started(id, &record);
        Ok(())
    }

    /// Gives a VM that runs its network and its sound, and enters it in the list of running Spaces.
    /// If it can't have its network, it is ended.
    pub(crate) fn settle_started(
        &mut self,
        record: &SpaceRecord,
        mut s: Started,
    ) -> Result<(), EngineError> {
        let id = record.id.as_str();
        // The network and the sound are links the VM already has; what is behind them is decided
        // here.
        let (net, chain) = self.give_network(record, s.vm.as_mut(), &s.key)?;
        let sound = self.start_sound(record, s.vm.as_mut());
        // The VM is made with the most memory the Space may have; its agent holds its programs to
        // its size.
        let held = size::Held::new(
            s.spec.cpus,
            s.size_mb,
            s.spec.memory_mb,
            self.start_memory(s.size_mb),
            record.size.memory_mb.is_none(),
        );
        // What was said of its memory in the last run is over.
        self.memory_trouble.remove(id);
        let worker = s.worker.found();
        // "What's running" shows this VM from now on.
        let watch = self.monitor.watch(
            format!("space:{id}"),
            monitor::Watch {
                kind: monitor::Kind::Space,
                subject: id.to_string(),
                pid: s.vm.pid(),
                worker,
                cpus: s.spec.cpus,
                memory_mb: s.size_mb,
                disks: vec![s.root.counters.clone(), s.home.counters.clone()],
                net: net.as_ref().map(|n| n.counters.clone()),
                steps: None,
            },
        );
        // Enter it in the list of running Spaces, with everything that has to end with it.
        let speaks = Some((self.speaks(record), s.knows_languages));
        self.running.insert(
            id.to_string(),
            Running {
                socket: s.spec.devices.contains(&Device::Usb),
                vm: s.vm,
                root: Some(s.root),
                private: s.home,
                hold: Some(s.hold),
                key: s.key,
                root_key: Some(s.root_key),
                spec: s.spec,
                size_mb: s.size_mb,
                worker,
                image: s.image,
                booted_apps: s.booted_apps,
                sound,
                mac_sound: None,
                booted: s.booted,
                net,
                chain,
                chain_error: None,
                mac: false,
                stop_asked: false,
                held: Some(held),
                speaks,
                clean: None,
                services: Vec::new(),
                as_root: false,
                _watch: watch,
            },
        );
        self.judge_space(id);
        Ok(())
    }

    /// Checks whether Space `id` may be started at all. A Space that runs already passed both
    /// checks when it started. Every other start must pass them, also when "Keep running" starts a
    /// Space again.
    fn may_start(&self, id: &str) -> Result<(), EngineError> {
        if self.running.contains_key(id) {
            return Ok(());
        }
        // Nothing starts before the terms are agreed to.
        self.require_terms()?;
        // Whoever starts it, a Space that an assistant made is first shown to the user, once.
        if self.not_shown_yet(id) {
            return Err(EngineError::NotShown(self.record(id)?.name.clone()));
        }
        // On a full Mac its first write would wait, and it would never come up.
        if self.mac_room().is_some_and(|room| room == 0) {
            let space = self.record(id)?.name.clone();
            return Err(EngineError::MacFull { space });
        }
        Ok(())
    }

    /// Returns Space `id`'s record as this start is to follow it.
    fn record_to_start(&self, id: &str) -> Result<SpaceRecord, EngineError> {
        let mut record = self.record(id)?.clone();
        // While a Space file's files go in or out, the Space has no network device at all.
        if self.file_jobs.contains(id) && !record.airgapped() {
            record.internet = appliances::Internet::Off;
        }
        if self.copying.contains_key(id) {
            return Err(EngineError::Copying(record.name));
        }
        self.settled(id)?;
        if self.file_jobs.contains(id) {
            self.not_paused(id)?;
        }
        Ok(record)
    }

    /// Starts a Space that already has its VM. A Space paused behind a lock (one that forgets) goes
    /// on once the user has proved themselves again; one that runs is left alone.
    fn resume(
        &mut self,
        id: &str,
        record: &SpaceRecord,
        how: Unlock<'_>,
    ) -> Result<(), EngineError> {
        if !self.is_paused(id) {
            return Ok(());
        }
        if !record.throwaway {
            self.prove_again(id, record, how)?;
        }
        if let Some(r) = self.running.get_mut(id) {
            r.vm.resume()?;
            if let Some(c) = r.chain.as_mut() {
                c.resume();
            }
        }
        Ok(())
    }

    /// Returns what Space `record` boots: the current version of its template, with its image
    /// checked.
    fn system_to_boot(&self, record: &SpaceRecord) -> Result<System, EngineError> {
        let template = record
            .template
            .clone()
            .ok_or_else(|| EngineError::Legacy(record.name.clone()))?;
        // To move a Space file's files, the root is the signed base itself: only its agent is
        // needed, and so a Space whose apps are not built yet can still be given its files. It is no
        // template's version, because one that no Space uses stays on an older base after an update.
        if self.file_jobs.contains(&record.id) {
            return Ok(System {
                image: self.base_image()?,
                version: Some(self.signed()),
                file: None,
                apps: Vec::new(),
                knows_languages: true,
                template: EMPTY_TEMPLATE.to_string(),
            });
        }
        let current = &self.template(&template)?.current;
        Ok(System {
            image: self.template_base(&template)?,
            version: self.template_version(&template),
            file: current.image.clone(),
            apps: self
                .template_apps(&template)
                .into_iter()
                .map(|a| a.id)
                .collect(),
            // The agent knows about languages if the image was built on this app's signed base, or
            // if the image holds translations, which only such an agent can have made.
            knows_languages: current.parent == self.signed() || current.languages.is_some(),
            template,
        })
    }

    /// Opens Space `id`'s two disks and serves them. The root is a new layer over `image`, under a
    /// key that exists nowhere else. The home is the Space's own or, if the Space forgets, a new
    /// one at every start, under a key that is never wrapped or written.
    fn open_disks(
        &mut self,
        id: &str,
        record: &SpaceRecord,
        image: BaseImage<File>,
        opened: Option<OpenedKey>,
    ) -> Result<Disks, EngineError> {
        let top = self.top_path(id);
        let mut files = RunFiles::of([self.root_path(id)]);
        // The home: the kept one under the opened key, or a new one under a new key.
        let (home, key) = match opened {
            Some(opened) if !record.disposable && !record.throwaway => {
                let mut home =
                    Layered::open(self.private_base()?, file_rw(&top, false)?, &opened.key)?;
                self.grow_home(id, &mut home);
                self.key_worked(id, &opened)?;
                (home, opened.key)
            }
            opened => {
                // What was opened is the stored key, which does not encrypt this new home.
                if let Some(opened) = opened.filter(|o| o.stored) {
                    said(
                        format_args!("{id}: not yet covered by the master password"),
                        self.cover_with_fallback(id, &opened.key),
                    );
                    self.hold_vpn(id, &opened.key);
                }
                files.add(top.clone());
                let key = VolumeKey::generate()?;
                let mut home = Layered::create(self.private_base()?, file_rw(&top, true)?, &key)?;
                self.grow_home(id, &mut home);
                (home, key)
            }
        };
        // The root: always new, over the template's image.
        let root_key = VolumeKey::generate()?;
        let root = Layered::create(image, file_rw(&self.root_path(id), true)?, &root_key)?;
        // When the engine runs as root, each Space's sockets belong to that Space's own Mac
        // account.
        let owner = if self.accounts {
            Some(accounts::lookup(id).ok_or_else(|| EngineError::NoAccount(accounts::name(id)))?)
        } else {
            None
        };
        // Both wait together while the Mac is full.
        let hold = disk::Hold::new(&self.dir, self.free_room);
        let serve = |name: &str, d| {
            let held = Some(hold.clone());
            disk::DiskServer::start_held(&self.nbd_path(id, name), d, owner, held)
        };
        Ok(Disks {
            root: serve("root", root)?,
            home: serve("home", home)?,
            hold,
            key,
            root_key,
            files,
        })
    }

    /// Makes the home of Space `id` as large as the Mac's room allows. The agent then grows the file
    /// system in it, before any app runs. If this fails, the Space has the size it had.
    fn grow_home(&self, id: &str, home: &mut Layered<File, File>) {
        let sectors = (self.home_size)((self.free_room)(&self.dir));
        said(
            format_args!("{id}: its home does not grow"),
            home.grow(sectors, disk::HOME_ROOM).map(drop),
        );
    }

    /// Takes the VM's one network link, if it has one (NW-2). It goes to the broker under the
    /// Space's settings, or behind the Space's appliances, where nothing leaves until they are
    /// built, started and checked. If an appliance's template is still being built, the appliances
    /// start once it is ready.
    fn give_network(
        &self,
        record: &SpaceRecord,
        vm: &mut dyn Vm,
        key: &VolumeKey,
    ) -> Result<(Option<net::NetHandle>, Option<appliances::Chain>), EngineError> {
        let Some(link) = vm.take_network_link() else {
            return Ok((None, None));
        };
        let link = std::os::unix::net::UnixDatagram::from(link);
        let kinds = record.chain();
        if kinds.is_empty() {
            let handle = net::start(&record.id, link, self.shut_in(record), net::Gate::Open)?;
            return Ok((Some(handle), None));
        }
        let handle = net::start(&record.id, link, net::Upstream::Nothing, net::Gate::Probes)?;
        let chain = if self.appliances_ready(&kinds).is_ok() {
            Some(self.start_chain(record, &kinds, &handle, vm.connector(), key)?)
        } else {
            None
        };
        Ok((Some(handle), chain))
    }

    /// Does what follows once Space `id` runs. Any of this may fail without ending the Space.
    fn started(&mut self, id: &str, record: &SpaceRecord) {
        // A Space made before the master password was set up is now covered by that and by the
        // recovery key. If this fails, it is tried again at the Space's next start.
        said(
            format_args!("{}: not yet covered by the master password", record.id),
            self.cover_running(id),
        );
        self.note_space(id, "feed.open.started");
        // "Keep running" looks after the Space again, even if it had given up after too many
        // restarts.
        self.kept_started(id);
    }

    /// Restarts a running Space: stops its VM and boots it again from a fresh root.
    ///
    /// Its home is kept, and the key it was running with is used again, so Touch ID is not asked a
    /// second time; the key never leaves the engine (VM-1). A Space that forgets starts clean, as
    /// after a stop and a start, but without the note that it forgot, since the user asked for the
    /// restart. If the Space is not running, or is paused behind a lock, this is an ordinary start,
    /// which asks.
    pub fn restart(&mut self, id: &str) -> Result<(), EngineError> {
        let record = self.record(id)?.clone();
        if record.throwaway {
            return Err(EngineError::Throwaway(record.name));
        }
        let key = match self.running_key(id) {
            Some(k) if !self.is_paused(id) => k,
            _ => return self.start(id),
        };
        if record.disposable {
            // The next run has a new key, so the VPN file is opened now with the old one: the
            // stored key is not asked for again.
            let vpn = record
                .vpn
                .as_ref()
                .and_then(|_| self.vpn_setup(id, &key).ok());
            self.forget(id, crate::throwaways::Ended::Forgotten)?;
            self.ended.retain(|e| e.id != id);
            if let Some(setup) = vpn {
                self.vpn_in_memory.insert(id.to_string(), setup);
            }
        } else {
            // No snapshot is taken: the user restarts to fix something, not to keep a copy.
            self.lock_with(id, None)?;
        }
        self.start_unlocked(id, Unlock::Held(key))
    }

    /// Starts a running Space's appliances again, because its VPN file changed. Nothing leaves the
    /// Space meanwhile.
    pub(crate) fn restart_chain(&mut self, id: &str) {
        let Some(r) = self.running.get_mut(id) else {
            return;
        };
        let old = r.chain.take();
        r.chain_error = None;
        if let Some(n) = &r.net {
            n.set_gate(net::Gate::Closed);
            n.set_upstream(net::Upstream::Nothing);
        }
        if let Some(c) = old {
            c.stop();
        }
        self.start_waiting_chains();
    }

    /// Returns what the VM for Space `r` is made of. `disks` are the addresses of its root and its
    /// home, which are secret and new at each start.
    fn spec(&self, r: &SpaceRecord, disks: [String; 2]) -> VmSpec {
        let (cpus, memory_mb) = size::of(r, self.host);
        // Every Space has these four: a console, randomness, the vsock its agent answers on, and a
        // way to give memory back.
        let mut devices = vec![
            Device::Console,
            Device::Entropy,
            Device::Vsock,
            Device::Balloon,
        ];
        // In the VM, vda is the root with the system, and vdb is the Space's home.
        for nbd in disks {
            devices.push(Device::Disk { nbd });
        }
        // With "No internet", or airgapped, a Space has no network device at all.
        if r.settings().network != Network::None
            && !matches!(
                r.internet,
                appliances::Internet::Off | appliances::Internet::Airgapped
            )
        {
            devices.push(Device::BrokerNet);
        }
        // The window host draws from the display memory, and sends the keys and clicks.
        devices.push(Device::SharedMemory {
            bytes: DISPLAY_MEMORY,
        });
        devices.push(Device::Input);
        // Every Space but an airgapped one has a sound card; whether it is heard is decided on the
        // Mac.
        if !r.settings().no_card {
            devices.push(Device::Audio);
        }
        // The one socket for a handed-over device exists only if the user allows devices for this
        // Space.
        if r.settings().devices.any() {
            devices.push(Device::Usb);
        }
        VmSpec {
            space: r.id.clone(),
            settings: r.settings(),
            cpus,
            memory_mb: size::most(memory_mb, self.host),
            kernel: self.base.kernel.clone(),
            initramfs: self.base.initramfs.clone(),
            devices,
            mac: None,
            machine: None,
            pause_dir: matches!(self.no_pause(&r.id), Ok(None)).then(|| self.pause_mount(&r.id)),
        }
    }
}
