// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The state of the engine while it runs, and how it is opened.
//!
//! [`SpaceManager`] holds everything about one state folder: the records of its Spaces and
//! templates, what is running, and the platform it runs on. What it *does* is in the modules beside
//! this one, each of which adds an `impl SpaceManager` for its subject. This file has only the
//! state, the opening, and small questions that everybody asks.
//!
//! How it works:
//! 1. [`SpaceManager::open`] makes the state folder private, builds an empty manager and calls
//!    `load` to read the records.
//! 2. A started Space becomes a [`Running`] entry in `running`. Dropping the entry closes the
//!    Space's disks and wipes its key.
//!
//! Where it fits:
//! - The app and the developer's command line open one manager, and the app keeps it in a mutex.
//!   `lib.rs` explains what may be done under that lock.
//! - `load.rs` reads the state folder, and `start.rs` and `stop.rs` fill and empty `running`.

use crate::error::said;
use crate::{
    accounts, appliances, crossings, devices, disk, keeprunning, language, macs, microphone,
    monitor, net, opening, pause, private_dir, raise_open_file_limit, ready, run_dir, sealed, size,
    sound, templates, terms, throwaways, updates, EngineError, Shut, SpaceRecord,
};
use sealedoff_hypervisor::{Hypervisor, KeyStore, Vm, VmSpec, VmState};
use sealedoff_policy::Endpoint;
use sealedoff_storage::VolumeKey;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The files that every Space boots from, with the hashes that their signed manifest names.
#[derive(Debug, Clone)]
pub struct BaseConfig {
    pub image: PathBuf,
    pub sha256: [u8; 32],
    pub kernel: PathBuf,
    pub initramfs: PathBuf,
    /// The empty file system over which every Space's home disk is laid, and its hash.
    pub private_image: PathBuf,
    pub private_sha256: [u8; 32],
    /// If this is set, the kernel and the initramfs must be listed in the `manifest.json` beside
    /// them, which this key must have signed, and their hashes must match. Otherwise no Space
    /// boots.
    pub trusted_image_key: Option<sealedoff_image::VerifyingKey>,
}

/// One running Space: its VM, its disks and its key. Dropping it closes the disks and wipes the
/// key.
pub(crate) struct Running {
    pub(crate) vm: Box<dyn Vm>,
    // The disks, and the keys inside them, live only in the engine. The VM reaches them through
    // these NBD servers and gets no key (VM-1). A Mac Space has no root disk; its one disk is
    // `private`.
    pub(crate) root: Option<disk::DiskServer>,
    pub(crate) private: disk::DiskServer,
    /// What makes its disks wait while the Mac is full. `None` for a Mac Space.
    pub(crate) hold: Option<std::sync::Arc<disk::Hold>>,
    /// The key of its home. For a Space that forgets, it is in no file, only here.
    pub(crate) key: VolumeKey,
    /// The root disk's key, or `None` for a Mac Space. It is stored only inside a pause, sealed.
    pub(crate) root_key: Option<VolumeKey>,
    /// What the VM was made as.
    pub(crate) spec: VmSpec,
    /// The memory its programs are held to, in MiB.
    pub(crate) size_mb: u64,
    /// The process that holds the VM's memory, if it was found.
    pub(crate) worker: Option<u32>,
    /// The image file of the template's version it booted, or `None` for the signed base.
    pub(crate) image: Option<String>,
    /// The apps in the version of its template this Space booted.
    pub(crate) booted_apps: Vec<String>,
    /// What plays its sound. `None` for a Mac Space or an airgapped one.
    pub(crate) sound: Option<sound::Sounding>,
    /// Whether a Mac Space started with a sound device. `None` for any other Space.
    pub(crate) mac_sound: Option<bool>,
    /// The version of its template that it booted. `None` for a Mac Space.
    pub(crate) booted: Option<String>,
    /// Its network link. `None` if it has no network device. Where its frames go can be changed
    /// while it runs.
    pub(crate) net: Option<net::NetHandle>,
    /// Its appliances and their guard, if it reaches the internet through any.
    pub(crate) chain: Option<appliances::Chain>,
    /// Why its appliances did not start. They are tried again when a template build has finished.
    pub(crate) chain_error: Option<String>,
    /// Whether it is a Mac Space, which is asked to shut down by itself before it is stopped.
    pub(crate) mac: bool,
    /// Whether it was asked to shut down already. When the Mac locks, all Mac Spaces are asked at
    /// once.
    pub(crate) stop_asked: bool,
    /// Whether its VM has a USB port for a device, because its settings allowed devices when it
    /// started.
    pub(crate) socket: bool,
    /// How its memory is shared out while it runs. `None` for a Mac Space, whose memory is fixed.
    pub(crate) held: Option<size::Held>,
    /// The language, region and time zone it started with, and whether its agent understands them.
    /// `None` for a Mac Space.
    pub(crate) speaks: Option<(language::Speaks, bool)>,
    /// Whether it switched itself off after its apps and services had ended, before it was stopped.
    /// `None` when it was not asked to.
    pub(crate) clean: Option<bool>,
    /// What it last said about its services. Empty until it has said something.
    pub(crate) services: Vec<sealedoff_protocol::ServiceInfo>,
    /// Whether its start-up script was handed to it. What the script left running is root until the
    /// Space stops, also when the script has been turned off since.
    pub(crate) as_root: bool,
    /// Lists it in the monitor until it is dropped.
    pub(crate) _watch: monitor::WatchGuard,
}

/// Everything about one state folder: its Spaces and templates, and which of them are running.
pub struct SpaceManager {
    /// The state folder.
    pub(crate) dir: PathBuf,
    pub(crate) base: BaseConfig,
    pub(crate) hypervisor: std::sync::Arc<dyn Hypervisor>,
    pub(crate) keys: Box<dyn KeyStore>,
    /// The record of every Space, by id, throwaways and set-ups included.
    pub(crate) spaces: BTreeMap<String, SpaceRecord>,
    pub(crate) templates: templates::State,
    /// For *Undo*: the place that a removed app had in its Space's lists `apps` and `added`, by
    /// Space and app. In memory only.
    pub(crate) taken_out: BTreeMap<(String, String), (usize, Option<usize>)>,
    /// The templates that are being built.
    pub(crate) building: std::collections::BTreeSet<String>,
    /// What is being copied now: the ids that are read or made, with the names that new Spaces will
    /// have.
    pub(crate) copying: BTreeMap<String, String>,
    /// How each Space last ended while SealedOff has been open: [`Running::clean`].
    pub(crate) ended_clean: BTreeMap<String, bool>,
    /// Spaces whose VM runs only to read or write the files of a Space file. They have no network.
    pub(crate) file_jobs: BTreeSet<String>,
    /// The version of SealedOff, if the app has set it.
    pub(crate) version: Option<sealedoff_spacefile::card::Version>,
    /// How far a running download of the app catalog has come.
    pub(crate) catalog_fetch: std::sync::Arc<std::sync::Mutex<templates::CatalogProgress>>,
    /// What every running VM uses: Spaces, builds and catalog downloads.
    pub(crate) monitor: std::sync::Arc<monitor::Monitor>,
    /// How much free room a build needs before it starts ([`templates::BUILD_NEEDS`]; 0 in tests).
    pub(crate) build_room: u64,
    /// Says how many bytes are free on the disk that holds a folder ([`crate::free_bytes`]).
    pub(crate) free_room: fn(&Path) -> Option<u64>,
    /// How many sectors a home may have on a Mac with so many bytes free ([`disk::home_sectors`]).
    pub(crate) home_size: fn(Option<u64>) -> u64,
    /// How much room a copy of a Space's data must leave free ([`ready::SPARE_ROOM`]).
    pub(crate) copy_room: u64,
    /// Every Space that has a VM now, by id.
    pub(crate) running: BTreeMap<String, Running>,
    /// The folder for sockets.
    pub(crate) run_dir: PathBuf,
    /// Whether each Space's VM and disk sockets belong to an account of its own, which is so only
    /// when the engine runs as root.
    pub(crate) accounts: bool,
    /// The keyring of the master password and the recovery key, if one is set up and trusted.
    pub(crate) keyring: Option<sealedoff_keyring::Keyring>,
    /// A keyring whose seal did not hold, or another computer's. It is used for one thing only: to
    /// be opened with the user's master password or recovery key.
    pub(crate) held: Option<sealedoff_keyring::Keyring>,
    /// Whether the state folder is another computer's, so that nothing in it may be used or
    /// changed.
    pub(crate) away: bool,
    /// The terms that the user agreed to while the folder was another computer's. They are recorded
    /// once this computer can seal them.
    pub(crate) agreed_away: Option<terms::Agreement>,
    /// Set while the key of the records is missing, so that nothing in the folder may be used or
    /// changed.
    pub(crate) shut: Option<Shut>,
    /// Whether an empty folder must not ask for Touch ID at once. The first run asks when the user
    /// presses the button for it.
    pub(crate) ask_later: bool,
    /// Whether a folder from another computer is treated as new, because it has no Space in it.
    pub(crate) as_new: bool,
    /// Every record that decides trust, sealed under one root.
    pub(crate) root: sealed::StateRoot,
    /// What was not trusted at start, until the app has told the user.
    pub(crate) distrusted: Vec<&'static str>,
    /// Records whose seal held but that this version can't read, until the app has told the user.
    pub(crate) unreadable: Vec<&'static str>,
    /// What the user chose about updates (UP-20).
    pub(crate) updates: updates::Kept,
    /// The latest copy, and the paste prompt on screen.
    pub(crate) clipboard: crossings::Clipboard,
    /// The *Always allow* rules (`rules.json`).
    pub(crate) rules: sealedoff_policy::Rules,
    /// The captures of Spaces, running or ended, by Space. They are in memory only.
    pub(crate) captures:
        BTreeMap<String, std::sync::Arc<std::sync::Mutex<crate::capture::Capture>>>,
    /// What is blocked for every Space (`firewall.json`).
    pub(crate) every: crate::firewall::Kept,
    /// Starts the process that carries a Space's network. Without it no Space is online.
    pub(crate) net_host: Option<std::sync::Arc<dyn sealedoff_net_keeper::Host>>,
    /// Spaces that forget and have ended, until the app takes them from here.
    pub(crate) ended: Vec<throwaways::EndedSpace>,
    /// Returns how much memory is free now. Tests set their own.
    pub(crate) free_memory: fn() -> Option<u64>,
    /// This computer's memory and processors. Tests set their own.
    pub(crate) host: size::Host,
    /// SealedOff's own language, and this computer's region and time zone.
    pub(crate) own_language: language::Own,
    /// What the user is told about the memory of each running Space.
    pub(crate) memory_trouble: BTreeMap<String, size::Trouble>,
    /// When a notification about a Space's memory was last shown.
    pub(crate) memory_told: BTreeMap<String, std::time::Instant>,
    /// The VPN files of running Spaces that forget and of throwaways. These copies are not written
    /// to disk.
    pub(crate) vpn_in_memory: std::collections::HashMap<String, sealedoff_protocol::VpnSetup>,
    /// The addresses of the local VPN test server, for the developer's command line only.
    #[cfg(feature = "dev-hooks")]
    pub(crate) vpn_test_map:
        Option<std::collections::HashMap<std::net::SocketAddrV4, std::net::SocketAddr>>,
    /// Identifies the time since the Mac was last started. A Touch ID period does not outlast it.
    pub(crate) boot: String,
    /// The work factor with which a Space's own password is sealed, and the least with which one is
    /// opened. Tests set a fast one.
    pub(crate) own_kdf: sealedoff_keyring::KdfParams,
    /// Seconds added to the clock for a password's periods and waits, for tests.
    pub(crate) own_skew: u64,
    /// Lets one thread at a time write to the Audit log.
    pub(crate) audit_lock: std::sync::Mutex<()>,
    /// The log's lines about Spaces that forget. They are kept in memory only, until the Space
    /// stops.
    pub(crate) forgetful: std::sync::Mutex<Vec<crossings::FeedEntry>>,
    /// Seconds added to the log's clock when it drops old lines, for tests.
    pub(crate) audit_skew: u64,
    /// Mac Spaces that are being made and set up.
    pub(crate) macs: macs::Macs,
    /// How often Spaces that keep running were restarted, and which of them stay stopped.
    pub(crate) kept: keeprunning::Tending,
    /// Set when the Mac is about to sleep, so that a Mac Space that is still shutting down is
    /// stopped in time.
    pub(crate) sleep: macs::SleepSignal,
    /// The terms that the app or the developer's command line handed over, once it has.
    pub(crate) terms: Option<terms::Terms>,
    /// This engine's version, if an app is to hand over terms. Until then nothing is used.
    pub(crate) terms_for: Option<String>,
    /// Devices plugged into the Mac, and which Space has which.
    pub(crate) devices: devices::Devices,
    /// What plays the sound of Spaces, and whether new Spaces start with sound.
    pub(crate) sound: sound::Sound,
    /// Which Space hears the microphone.
    pub(crate) listening: microphone::Listening,
    /// What makes the encrypted volumes of pauses. Without it nothing can be paused.
    pub(crate) volumes: Option<std::sync::Arc<dyn sealedoff_hypervisor::SealedVolumes>>,
    /// The Spaces that are paused to the disk.
    pub(crate) paused: BTreeMap<String, pause::Paused>,
    /// The Spaces that are being paused or resumed now.
    pub(crate) turning: BTreeMap<String, pause::Turning>,
    /// The resumes that have begun, and that the caller still has to run.
    pub(crate) resumes: BTreeMap<String, pause::ResumeJob>,
    /// Whether the caller runs a resume itself, without the engine's lock.
    pub(crate) in_steps: bool,
    /// The Spaces that had to start fresh, until the app has asked for them, with what the window
    /// host had kept.
    pub(crate) fresh: BTreeMap<String, serde_json::Value>,
    /// The version and the build of the computer's own system.
    pub(crate) system: String,
    /// How much room a pause must leave free on the disk, in bytes.
    pub(crate) pause_spare: u64,
}

impl SpaceManager {
    /// Opens the state folder `dir`, or starts a new one, and reads its records. This may ask for
    /// Touch ID. A refusal is no error: the engine opens, but [`Self::is_shut`] is true until
    /// [`Self::ask`] succeeds.
    pub fn open(
        dir: &Path,
        base: BaseConfig,
        hypervisor: Box<dyn Hypervisor>,
        keys: Box<dyn KeyStore>,
    ) -> Result<Self, EngineError> {
        Self::open_as(dir, base, hypervisor, keys, false)
    }

    /// Does the same as [`Self::open`], but does not ask for Touch ID yet if the folder is empty.
    /// The first run asks with [`Self::ask`] when the user presses the button for it.
    pub fn open_asking_later(
        dir: &Path,
        base: BaseConfig,
        hypervisor: Box<dyn Hypervisor>,
        keys: Box<dyn KeyStore>,
    ) -> Result<Self, EngineError> {
        Self::open_as(dir, base, hypervisor, keys, true)
    }

    /// Does the work of [`Self::open`] and [`Self::open_asking_later`].
    fn open_as(
        dir: &Path,
        base: BaseConfig,
        hypervisor: Box<dyn Hypervisor>,
        keys: Box<dyn KeyStore>,
        ask_later: bool,
    ) -> Result<Self, EngineError> {
        // Only this user may read the state folder with its keys and disks, wherever it is. The
        // permissions of an existing folder are corrected.
        for d in [dir.to_path_buf(), dir.join("keys"), dir.join("volumes")] {
            private_dir(&d)?;
        }
        raise_open_file_limit();
        let run_dir = run_dir()?;
        // Begin with an empty manager, and let `load` fill it from the folder.
        let mut m = Self {
            root: sealed::StateRoot::open(dir, None),
            distrusted: Vec::new(),
            unreadable: Vec::new(),
            updates: Default::default(),
            held: None,
            away: false,
            agreed_away: None,
            shut: None,
            ask_later,
            as_new: false,
            run_dir,
            accounts: accounts::running_as_root(),
            keyring: None,
            clipboard: crossings::Clipboard::default(),
            captures: BTreeMap::new(),
            every: Default::default(),
            net_host: None,
            rules: Default::default(),
            dir: dir.to_path_buf(),
            base,
            hypervisor: std::sync::Arc::from(hypervisor),
            keys,
            spaces: BTreeMap::new(),
            templates: Default::default(),
            taken_out: BTreeMap::new(),
            building: Default::default(),
            copying: Default::default(),
            ended_clean: Default::default(),
            version: None,
            file_jobs: Default::default(),
            catalog_fetch: Default::default(),
            monitor: monitor::Monitor::new(),
            build_room: templates::BUILD_NEEDS,
            free_room: crate::free_bytes,
            home_size: disk::home_sectors,
            copy_room: ready::SPARE_ROOM,
            running: BTreeMap::new(),
            ended: Vec::new(),
            free_memory: sealedoff_hypervisor::usage::host_available,
            host: size::Host::this(),
            own_language: Default::default(),
            memory_trouble: BTreeMap::new(),
            memory_told: BTreeMap::new(),
            vpn_in_memory: Default::default(),
            #[cfg(feature = "dev-hooks")]
            vpn_test_map: None,
            boot: opening::boot_session(),
            own_kdf: sealedoff_keyring::KdfParams::own(),
            own_skew: 0,
            audit_lock: Default::default(),
            forgetful: Default::default(),
            audit_skew: 0,
            macs: Default::default(),
            sleep: Default::default(),
            kept: Default::default(),
            terms: None,
            terms_for: None,
            devices: Default::default(),
            sound: Default::default(),
            listening: Default::default(),
            volumes: None,
            paused: Default::default(),
            turning: Default::default(),
            resumes: Default::default(),
            in_steps: false,
            fresh: Default::default(),
            system: pause::system(),
            pause_spare: pause::SPARE,
        };
        m.load()?;
        Ok(m)
    }

    /// Returns the monitor of everything that runs. The caller samples it once a second and reads
    /// it without the engine's lock.
    pub fn monitor(&self) -> std::sync::Arc<monitor::Monitor> {
        self.monitor.clone()
    }

    /// Returns every Space, without the set-ups of templates ([`Self::set_ups`]).
    pub fn spaces(&self) -> impl Iterator<Item = &SpaceRecord> {
        // A Space from a Space file is left out as well until all of its files have arrived.
        self.spaces
            .values()
            .filter(|r| !r.setup && !r.origin.as_ref().is_some_and(|o| o.pending))
    }

    /// Opens a byte stream to a port of a running Space's guest. The agent listens at
    /// [`CONTROL_PORT`](crate::session::CONTROL_PORT).
    pub fn connect(
        &mut self,
        id: &str,
        port: u32,
    ) -> Result<Box<dyn sealedoff_hypervisor::Channel>, EngineError> {
        let r = self
            .running
            .get_mut(id)
            .ok_or_else(|| EngineError::NoSuchSpace(id.into()))?;
        Ok(r.vm.connect(port)?)
    }

    /// Returns a handle that opens such streams without the engine, so that the engine's lock is
    /// free while a slow guest takes its time. `None` if the Space is not running.
    pub fn connector(
        &self,
        id: &str,
    ) -> Option<std::sync::Arc<dyn sealedoff_hypervisor::VsockConnect>> {
        self.running.get(id)?.vm.connector()
    }

    /// Opens a stream like [`Self::connect`] and returns it as a file descriptor, which can be
    /// split into a reader and a writer.
    pub fn connect_fd(&mut self, id: &str, port: u32) -> Result<std::os::fd::OwnedFd, EngineError> {
        let r = self
            .running
            .get_mut(id)
            .ok_or_else(|| EngineError::NoSuchSpace(id.into()))?;
        Ok(r.vm.connect_fd(port)?)
    }

    /// Returns the record of Space `id`, if there is one.
    pub fn space(&self, id: &str) -> Option<&SpaceRecord> {
        self.spaces.get(id)
    }

    /// Returns the display memory of a running Space, which the window host draws.
    pub fn display(&self, id: &str) -> Option<&sealedoff_hypervisor::process::DisplayMemory> {
        self.running.get(id).and_then(|r| r.vm.display())
    }

    /// Returns whether the VM of Space `id` is running, paused or stopped.
    pub fn state(&self, id: &str) -> VmState {
        self.running
            .get(id)
            .map(|r| r.vm.state())
            .unwrap_or(VmState::Stopped)
    }

    /// Returns how many bytes the home disk of Space `id` takes on the Mac.
    pub fn volume_bytes(&self, id: &str) -> u64 {
        crate::bytes_on_disk(&self.top_path(id))
    }

    /// Returns how many bytes Spaces may still write on this Mac before they have to wait, or `None` if
    /// that can't be told. A Space can't know it: its own disk promises more than the Mac may have.
    pub fn mac_room(&self) -> Option<u64> {
        (self.free_room)(&self.dir).map(|free| free.saturating_sub(disk::FLOOR))
    }

    /// Sets where the Mac's free room is read from. For tests.
    #[cfg(any(test, feature = "dev-keys"))]
    pub fn set_free_room(&mut self, f: fn(&Path) -> Option<u64>) {
        self.free_room = f;
    }

    /// Returns what makes the disks of the running Space `id` wait. For tests.
    #[cfg(any(test, feature = "dev-keys"))]
    pub fn hold_of(&self, id: &str) -> Option<std::sync::Arc<disk::Hold>> {
        self.running.get(id)?.hold.clone()
    }

    /// Sets how large a home may be. For tests, which also need one as an older version made it.
    #[cfg(any(test, feature = "dev-keys"))]
    pub fn set_home_size(&mut self, f: fn(Option<u64>) -> u64) {
        self.home_size = f;
    }

    /// Sets how much free room a build needs before it starts. For tests.
    #[cfg(any(test, feature = "dev-keys"))]
    pub fn set_build_room(&mut self, bytes: u64) {
        self.build_room = bytes;
    }

    /// Sets how much room on the disk a pause must leave free. For tests, where a full disk is
    /// tried with 0.
    #[cfg(any(test, feature = "dev-keys"))]
    pub fn set_pause_spare(&mut self, bytes: u64) {
        self.pause_spare = bytes;
    }

    /// Sets where the amount of free memory is read from. For tests.
    #[cfg(any(test, feature = "dev-keys"))]
    pub fn set_free_memory(&mut self, f: fn() -> Option<u64>) {
        self.free_memory = f;
    }

    /// Returns the state folder.
    pub(crate) fn dir(&self) -> &Path {
        &self.dir
    }

    /// Returns whether Space `id` has a VM now, even a paused one.
    pub fn is_running(&self, id: &str) -> bool {
        self.running.contains_key(id)
    }

    /// Returns the Spaces that have a VM now, paused ones and throwaways included.
    pub fn running_ids(&self) -> Vec<String> {
        self.running.keys().cloned().collect()
    }

    /// Returns the records to change them. The caller must save them.
    pub(crate) fn spaces_mut(&mut self) -> &mut BTreeMap<String, SpaceRecord> {
        &mut self.spaces
    }

    /// Notes a line about Space `id` in the Audit log. What it reports has happened already, so a
    /// line that can't be written is only printed.
    pub(crate) fn note_space(&self, id: &str, key: &str) {
        let me = Endpoint::Space(id.into());
        said(
            format_args!("{id}: not in the log"),
            self.note(key, me.clone(), me, None, None),
        );
    }

    /// Returns the record of Space `id`. Fails if there is no such Space.
    pub(crate) fn record(&self, id: &str) -> Result<&SpaceRecord, EngineError> {
        self.spaces
            .get(id)
            .ok_or_else(|| EngineError::NoSuchSpace(id.into()))
    }

    /// Returns the path of a disk's socket. The path of a Unix socket may have only about 104
    /// bytes, so sockets are in a short folder of the user's own. Their names begin with a tag of
    /// the state folder, so that two engines do not collide.
    pub(crate) fn nbd_path(&self, id: &str, which: &str) -> PathBuf {
        self.run_dir
            .join(format!("{}-{id}.{which}.nbd", self.socket_tag()))
    }

    /// Returns the first bytes of a hash of the state folder's path, in hexadecimal.
    pub(crate) fn socket_tag(&self) -> String {
        use sha2::{Digest, Sha256};
        crate::hex(&Sha256::digest(self.dir.to_string_lossy().as_bytes())[..6])
    }

    /// Returns the path of the home disk of Space `id`.
    pub(crate) fn top_path(&self, id: &str) -> PathBuf {
        self.dir.join("volumes").join(format!("{id}.top"))
    }

    /// Returns the path of the layer over the template that is the root disk of Space `id`. The
    /// file exists only while the Space runs.
    pub(crate) fn root_path(&self, id: &str) -> PathBuf {
        self.dir.join("volumes").join(format!("{id}.root"))
    }
}
