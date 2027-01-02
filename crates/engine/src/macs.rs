// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Mac Spaces: a whole Mac in one window, as a macOS virtual machine.
//!
//! A Mac Space is like any other Space in what matters: its disk is encrypted by the engine and
//! served to one VM process (VM-1), and its network goes through the broker under its own settings.
//! It differs in what is inside. macOS is installed from Apple's restore image onto the Space's own
//! disk, there is no template, and no agent of SealedOff runs in it, so only keyboard, pointer and
//! sound pass between it and the Mac. Apple allows two such VMs at a time, installs included.
//!
//! How it works:
//! 1. `create_mac` makes the record, the key and an empty disk. The key stays in memory, so that
//!    the setup that follows needs no Touch ID.
//! 2. [`MacImages`] gets macOS: a download from Apple that goes on where it stopped and is kept for
//!    the next Mac Space. The image is hashed, and `accept_image` refuses a kept copy that has
//!    changed.
//! 3. `begin_mac_setup` starts the install in the Space's own VM, [`MacSetup::wait`] follows it,
//!    and `finish_mac_setup` puts the result in the record. The long steps run without the engine's
//!    lock.
//! 4. `start_mac` starts it. Its NVRAM, the file in which a Mac keeps its startup settings, lies
//!    unencrypted beside the disk. Its hash is therefore recorded at each stop and compared at the
//!    next start.
//! 5. At a stop, macOS is asked to shut down by itself first (`shut_down`).
//!
//! Where it fits:
//! - `start.rs` and `stop.rs` call `start_mac` and `shut_down` for a Space that is a Mac.
//! - The app runs the setup in `crates/host/src/engine/create.rs`. The VM itself is made in
//!   `crates/hv-apple`.

use crate::disk::DiskServer;
use crate::monitor::{self, Steps};
use crate::{accounts, appliances, file_rw, net, EngineError, SpaceManager, SpaceRecord};
use sealedoff_hypervisor::{
    Device, Hypervisor, MacGuest, MacIdentity, RestoreImage, VmState, WindowLook,
};
use sealedoff_storage::{BaseImage, Layered, VolumeKey, SECTOR};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The size of a Mac Space's disk as macOS sees it. The file has holes, so only what macOS writes
/// takes room on the Mac.
pub const DISK_BYTES: u64 = 128 << 30;

/// How much room must be free for a setup besides the download. An install writes about 26 GB; the
/// rest is a margin for the first updates.
pub const INSTALL_ROOM: u64 = 40 << 30;

/// How much room an install needs on the Mac's system volume, wherever the state folder is. Apple's
/// installation service first unpacks a part of about 6.5 GB into a temporary folder there, and
/// fails with "Failed to copy auth install options" if it does not fit. The rest is a margin.
pub const SYSTEM_ROOM: u64 = 8 << 30;

/// The name of the sealed record of the restore images that are kept on the Mac.
const KEPT_IMAGES: &str = "macos.json";

/// How long a Mac Space may take to shut down by itself before it is stopped.
pub const SHUTDOWN_WAIT: Duration = Duration::from_secs(45);

/// The steps of a setup, by the names that the app's strings know (`step.mac.<key>`). `check`
/// hashes the image, so that the same copy is recognised later.
pub const SETUP_STEPS: [&str; 3] = ["download", "check", "install"];

/// What can go wrong between Apple's restore image and a Mac Space that starts.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum MacError {
    /// The user stopped it, which is no failure.
    #[error("stopped")]
    Stopped,
    #[error("not an HTTPS address: {0}")]
    NotHttps(String),
    #[error("macOS did not download: {0}")]
    NotDownloaded(String),
    #[error("macOS downloaded {got} of {total} bytes")]
    Short { got: u64, total: u64 },
    #[error("the kept copy of macOS changed since it was downloaded")]
    CopyChanged,
    #[error("this copy of macOS is not the one that was downloaded")]
    NotTheCopy,
    #[error("the install stopped")]
    InstallStopped,
    #[error("the Mac was made without an identity")]
    NoIdentity,
    /// Setting it up again would erase what is in it.
    #[error("{0} is set up already")]
    SetUpAlready(String),
    #[error("{name} can have 1 to {cpus} CPUs and 4 to 256 GB of memory")]
    Size { name: String, cpus: u32 },
}

/// What the sealed record of a Space keeps about a Mac Space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacRecord {
    /// The size of its disk as macOS sees it.
    pub disk_bytes: u64,
    pub cpus: u32,
    pub memory_mb: u64,
    /// Apple's hardware model and machine identifier. `None` until it is set up.
    #[serde(default, with = "opt_identity")]
    pub identity: Option<MacIdentity>,
    /// The macOS it was set up with: version and build, e.g. `27.3 (26C62)`.
    #[serde(default)]
    pub macos: Option<String>,
    /// SHA-256 of its NVRAM file when it last stopped. A file that has changed since then is
    /// refused. `None` for a Mac that is set up means that the hash is not known, because the
    /// record wasn't trusted or the file couldn't be read. The next start then cannot check the
    /// file, and the feed says so.
    #[serde(default)]
    pub nvram_sha256: Option<String>,
    /// Whether it was running when the record was last saved. If this is still set at a start,
    /// SealedOff ended while the Mac ran, through a crash or a power cut. Its NVRAM was not
    /// recorded then and cannot be checked, and the feed says so. The record is sealed, so nobody
    /// can set this from outside.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub open: bool,
}

impl MacRecord {
    /// Returns whether macOS is installed.
    pub fn ready(&self) -> bool {
        self.identity.is_some()
    }
}

/// Reads and writes the identity in the record as hexadecimal text.
mod opt_identity {
    use sealedoff_hypervisor::MacIdentity;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    /// The identity as it stands in the record.
    #[derive(Serialize, Deserialize)]
    struct Hex {
        hardware_model: String,
        machine_id: String,
    }

    /// Writes the identity as hexadecimal text.
    pub fn serialize<S: Serializer>(v: &Option<MacIdentity>, s: S) -> Result<S::Ok, S::Error> {
        v.as_ref()
            .map(|i| Hex {
                hardware_model: crate::hex(&i.hardware_model),
                machine_id: crate::hex(&i.machine_id),
            })
            .serialize(s)
    }

    /// Reads the identity from hexadecimal text.
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<MacIdentity>, D::Error> {
        let Some(h) = Option::<Hex>::deserialize(d)? else {
            return Ok(None);
        };
        let un = |s: &str| {
            crate::sealed::unhex(s).ok_or_else(|| serde::de::Error::custom("not hexadecimal"))
        };
        Ok(Some(MacIdentity {
            hardware_model: un(&h.hardware_model)?,
            machine_id: un(&h.machine_id)?,
        }))
    }
}

/// A restore image that is kept on the Mac, with the hash it had when its download finished.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptImage {
    pub build: String,
    pub version: String,
    pub bytes: u64,
    pub sha256: String,
}

/// Gets macOS: asks Apple's catalog and downloads the image. It is a copy of what that needs, so it
/// works without the engine's lock.
#[derive(Clone)]
pub struct MacImages {
    /// The folder in which the images are kept.
    dir: PathBuf,
    hypervisor: Arc<dyn Hypervisor>,
    /// How much room an install needs besides the download ([`INSTALL_ROOM`]; 0 in tests).
    room: u64,
}

impl MacImages {
    /// Asks Apple's catalog, over the network, for the newest macOS that this Mac can run.
    pub fn latest(&self) -> Result<RestoreImage, EngineError> {
        Ok(self.hypervisor.mac_restore_image()?)
    }

    /// Returns where the restore image `build` is kept.
    pub fn path(&self, build: &str) -> PathBuf {
        let safe: String = build
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect();
        self.dir.join(format!("{safe}.ipsw"))
    }

    /// Downloads `image` from Apple, going on where an earlier download stopped. Calls
    /// `progress(done, total)` as it goes; a total of 0 means that it is not known. Ends early when
    /// `stop` is set. The file has its final name only once it is complete.
    pub fn fetch(
        &self,
        image: &RestoreImage,
        progress: &dyn Fn(u64, u64),
        stop: &AtomicBool,
    ) -> Result<PathBuf, EngineError> {
        fs::create_dir_all(&self.dir)?;
        let path = self.path(&image.build);
        if path.exists() {
            return Ok(path);
        }
        // Check that there is room for the rest of the download and for the install.
        let part = path.with_extension("ipsw.part");
        let total = remote_size(&image.url).unwrap_or(0);
        let had = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        let room = crate::free_bytes(&self.dir).unwrap_or(u64::MAX);
        let need = total.saturating_sub(had) + self.room;
        if room < need {
            return Err(EngineError::DiskFull {
                free_mb: room >> 20,
                need_mb: need >> 20,
            });
        }
        // Run curl. It resumes (`-C -`), fails on an HTTP error, and follows Apple's redirects, but
        // only over HTTPS.
        let mut cmd = curl();
        cmd.args([
            "--silent",
            "--show-error",
            "--fail",
            "--location",
            "-C",
            "-",
        ]);
        if image.url.starts_with("https://") {
            cmd.args(["--proto", "=https", "--proto-redir", "=https"]);
        } else if local_file(&image.url).is_none() {
            return Err(MacError::NotHttps(image.url.clone()).into());
        }
        let mut child = cmd
            .arg("-o")
            .arg(&part)
            .arg(&image.url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()?;
        // Report the size of the file until curl ends or the user stops it.
        let status = loop {
            if let Some(s) = child.try_wait()? {
                break s;
            }
            if stop.load(Ordering::SeqCst) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(MacError::Stopped.into());
            }
            progress(fs::metadata(&part).map(|m| m.len()).unwrap_or(0), total);
            std::thread::sleep(Duration::from_millis(500));
        };
        if !status.success() {
            let mut msg = String::new();
            if let Some(mut e) = child.stderr.take() {
                let _ = e.read_to_string(&mut msg);
            }
            return Err(MacError::NotDownloaded(msg.trim().into()).into());
        }
        // Check that everything has arrived, and give the file its final name.
        let got = fs::metadata(&part)?.len();
        if total != 0 && got != total {
            return Err(MacError::Short { got, total }.into());
        }
        progress(got, got.max(total));
        fs::rename(&part, &path)?;
        Ok(path)
    }

    /// Returns the SHA-256 of a kept image. Calls `progress(done, total)` as it is read.
    pub fn hash(path: &Path, progress: &dyn Fn(u64, u64)) -> Result<String, EngineError> {
        let total = fs::metadata(path)?.len();
        let mut f = File::open(path)?;
        let mut h = Sha256::new();
        let mut buf = vec![0u8; 8 << 20];
        let mut done = 0u64;
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
            done += n as u64;
            progress(done, total);
        }
        Ok(crate::hex(&h.finalize()))
    }
}

/// Returns a command for the Mac's own curl. It has no settings file and nothing from the
/// environment, which could name a proxy or another program called curl.
fn curl() -> std::process::Command {
    let mut c = std::process::Command::new("/usr/bin/curl");
    c.env_clear().arg("-q");
    c
}

/// Returns the path in an address of a file on this Mac. The tests' hypervisor gives such an
/// address instead of Apple's. A shipped build accepts none.
fn local_file(url: &str) -> Option<&str> {
    match cfg!(feature = "dev-hooks") {
        true => url.strip_prefix("file://"),
        false => None,
    }
}

/// Returns the size in bytes of what `url` names, from a HEAD request, or `None` if the server does
/// not tell.
fn remote_size(url: &str) -> Option<u64> {
    if let Some(local) = local_file(url) {
        return fs::metadata(local).ok().map(|m| m.len());
    }
    let out = curl()
        .args([
            "--silent",
            "--fail",
            "--location",
            "--head",
            "--proto",
            "=https",
        ])
        .arg(url)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    // Take the length from the last response, after any redirects.
    text.lines().rev().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim()
            .eq_ignore_ascii_case("content-length")
            .then(|| v.trim().parse::<u64>().ok())
            .flatten()
    })
}

/// An install that is running. The caller holds it without the engine's lock.
pub struct MacSetup {
    pub id: String,
    vm: Box<dyn sealedoff_hypervisor::Vm>,
    /// Serves the Space's disk to the install.
    disk: DiskServer,
    /// Who Apple says this Mac is, for its record.
    identity: MacIdentity,
    /// The version and build that is being installed.
    macos: String,
    steps: Arc<Steps>,
    /// Lists the install in the monitor until this is dropped.
    _watch: monitor::WatchGuard,
}

impl MacSetup {
    /// Waits for the install to finish, and moves its step on. `stop` ends it early.
    pub fn wait(&mut self, stop: &AtomicBool) -> Result<(), EngineError> {
        loop {
            if stop.load(Ordering::SeqCst) {
                return Err(MacError::Stopped.into());
            }
            let p = self.vm.install_progress()?;
            self.steps
                .progress("install", (p.fraction * 1000.0) as u64, 1000);
            if p.done {
                return Ok(());
            }
            if self.vm.state() == VmState::Failed {
                return Err(MacError::InstallStopped.into());
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }
}

/// What the screen shows of a Mac Space that is being set up.
#[derive(Debug, Clone, Default)]
pub struct SettingUp {
    pub steps: Option<Arc<Steps>>,
    /// Why the last setup failed, in the engine's words.
    pub failed: Option<String>,
    /// If it failed because the disk was too full, how much room it needed, in MB.
    pub need_mb: Option<u64>,
}

/// The engine's state of Mac Spaces that are being made and set up.
pub(crate) struct Macs {
    /// The keys of new Mac Spaces, kept in memory until they are set up.
    pub(crate) keys: HashMap<String, VolumeKey>,
    /// The steps of each setup that is running.
    pub(crate) steps: BTreeMap<String, Arc<Steps>>,
    /// Why the last setup of a Space failed, and how many MB it needed if the disk was too full.
    pub(crate) failed: BTreeMap<String, (String, Option<u64>)>,
    /// The Spaces whose install is running. They count towards the limit of two Macs.
    pub(crate) setups: BTreeSet<String>,
    /// [`INSTALL_ROOM`] and [`SYSTEM_ROOM`]; 0 in tests.
    room: u64,
    system_room: u64,
    /// [`SHUTDOWN_WAIT`]; shorter in tests.
    pub(crate) shutdown_wait: Duration,
}

impl Default for Macs {
    fn default() -> Self {
        Macs {
            keys: Default::default(),
            steps: Default::default(),
            failed: Default::default(),
            setups: Default::default(),
            room: INSTALL_ROOM,
            system_room: SYSTEM_ROOM,
            shutdown_wait: SHUTDOWN_WAIT,
        }
    }
}

/// Fails if Mac Space `r` is set up: a second setup would erase it.
fn not_set_up(r: &SpaceRecord) -> Result<(), EngineError> {
    match r.mac.as_ref().is_some_and(MacRecord::ready) {
        true => Err(MacError::SetUpAlready(r.name.clone()).into()),
        false => Ok(()),
    }
}

impl SpaceManager {
    /// Returns what is needed to get macOS without the engine's lock.
    pub fn mac_images(&self) -> MacImages {
        MacImages {
            dir: self.dir().join("macos"),
            hypervisor: self.hypervisor.clone(),
            room: self.macs.room,
        }
    }

    /// Sets how much room an install needs besides its download, and on the system volume. 0 turns
    /// the check off.
    #[cfg(feature = "dev-hooks")]
    pub fn set_mac_room(&mut self, bytes: u64, system: u64) {
        self.macs.room = bytes;
        self.macs.system_room = system;
    }

    /// Sets how long a Mac Space may take to shut down by itself before it is stopped.
    #[cfg(feature = "dev-hooks")]
    pub fn set_mac_shutdown_wait(&mut self, wait: Duration) {
        self.macs.shutdown_wait = wait;
    }

    /// Returns whether this computer can run Mac Spaces.
    pub fn macs_supported(&self) -> bool {
        self.hypervisor.capabilities().mac_guests.is_some()
    }

    /// Makes a new Mac Space: its record and its empty encrypted disk. It does not start until
    /// macOS is installed. Its key stays in memory for that, so making one does not ask for Touch
    /// ID.
    pub fn create_mac(
        &mut self,
        name: Option<&str>,
        color: Option<crate::look::Color>,
        symbol: Option<crate::look::Symbol>,
    ) -> Result<SpaceRecord, EngineError> {
        self.create_mac_sized(name, color, symbol, None)
    }

    /// Makes a new Mac Space with the processors and memory (MB) chosen in *New Space*, or with the
    /// usual ones. Fails, and makes nothing, if this Mac can't give that much.
    pub fn create_mac_sized(
        &mut self,
        name: Option<&str>,
        color: Option<crate::look::Color>,
        symbol: Option<crate::look::Symbol>,
        size: Option<(u32, u64)>,
    ) -> Result<SpaceRecord, EngineError> {
        self.require_terms()?;
        if !self.macs_supported() {
            return Err(EngineError::NoMacs);
        }
        let kind = crate::kinds::Kind::Mac;
        let t = kind.defaults();
        let (cpus, memory_mb) =
            size.unwrap_or((crate::kinds::MAC_CPUS, crate::kinds::MAC_MEMORY_MB));
        if size.is_some() {
            mac_size_fits(
                &name.map_or_else(|| kind.its_name(), Into::into),
                cpus,
                memory_mb,
            )?;
        }
        // Make the disk and the key, then the record.
        let (id, name) = self.new_space_id(name, kind)?;
        let color = color.unwrap_or_else(|| self.suggested_color(kind));
        let key = VolumeKey::generate()?;
        new_disk(&self.top_path(&id), &key, DISK_BYTES)?;
        let key_mark = self.store_key(&id, &key)?;
        let record = SpaceRecord {
            key_mark,
            mac: Some(MacRecord {
                disk_bytes: DISK_BYTES,
                cpus,
                memory_mb,
                identity: None,
                macos: None,
                nvram_sha256: None,
                open: false,
            }),
            ..SpaceRecord::new(
                id.clone(),
                name,
                kind,
                t.level,
                color,
                symbol.unwrap_or(t.symbol),
            )
        };
        self.add_space(record.clone())?;
        self.macs.keys.insert(id, key);
        Ok(record)
    }

    /// Returns how the setup of Mac Space `id` is going, and why its last one failed.
    pub fn mac_setting_up(&self, id: &str) -> SettingUp {
        SettingUp {
            steps: self.macs.steps.get(id).cloned(),
            failed: self.macs.failed.get(id).map(|(why, _)| why.clone()),
            need_mb: self.macs.failed.get(id).and_then(|(_, need)| *need),
        }
    }

    /// Begins a setup of Mac Space `id` for the screen, and returns its steps for the caller to
    /// move on. Fails if a setup is running already.
    pub fn mac_setup_steps(&mut self, id: &str) -> Result<Arc<Steps>, EngineError> {
        self.require_terms()?;
        let r = self.record(id)?;
        if r.mac.is_none() {
            return Err(EngineError::NotAMac(r.name.clone()));
        }
        not_set_up(r)?;
        if self.macs.steps.contains_key(id) {
            return Err(EngineError::Building(r.name.clone()));
        }
        let steps = Steps::new(&SETUP_STEPS);
        self.macs.steps.insert(id.to_string(), steps.clone());
        self.macs.failed.remove(id);
        Ok(steps)
    }

    /// Returns the kept image for `build` if the file at `path` has not changed since it was
    /// hashed.
    pub fn kept_image_trusted(&self, build: &str, path: &Path) -> Option<KeptImage> {
        let kept = self.kept_images();
        let k = kept.into_iter().find(|k| k.build == build)?;
        let print = crate::fingerprint(path).ok()?;
        self.verified()
            .matches_file(path, print, &k.sha256)
            .then_some(k)
    }

    /// Checks at start that this version can read the list of kept images. If not, the old list is
    /// set aside and an empty one is written.
    pub(crate) fn check_kept_images(&mut self) {
        use crate::sealed::Choices;
        let read: Choices<Vec<KeptImage>> =
            self.read_choices(KEPT_IMAGES, "feed.safety.unreadable.macos");
        if matches!(read, Choices::Unreadable) {
            self.write_back("list of macOS images", |m| {
                Ok(m.root.write(KEPT_IMAGES, b"[]")?)
            });
        }
    }

    /// Returns the restore images that are kept on the Mac. If the record can't be trusted there
    /// are none, and an image that exists is hashed again and accepted as a new one.
    pub fn kept_images(&self) -> Vec<KeptImage> {
        match self.root.read(KEPT_IMAGES) {
            crate::sealed::Record::Trusted(b) => serde_json::from_slice(&b).unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// Accepts `image` at `path`, which was just hashed to `sha256`. Fails if a copy of the same
    /// build was kept before with another hash, because it has then changed on this Mac. This does
    /// not show who made the image: a file that somebody else put there first is accepted too.
    /// Apple's own installer checks that an image is Apple's, and refuses any other.
    pub fn accept_image(
        &self,
        image: &RestoreImage,
        path: &Path,
        sha256: &str,
    ) -> Result<(), EngineError> {
        match self
            .kept_images()
            .into_iter()
            .find(|k| k.build == image.build)
        {
            Some(k) if k.sha256 != sha256 => Err(MacError::CopyChanged.into()),
            _ => self.trust_image(image, path, sha256),
        }
    }

    /// Records `image` at `path` with the hash `sha256`. From now on a copy with another hash is
    /// refused.
    pub fn trust_image(
        &self,
        image: &RestoreImage,
        path: &Path,
        sha256: &str,
    ) -> Result<(), EngineError> {
        let mut kept = self.kept_images();
        kept.retain(|k| k.build != image.build);
        kept.push(KeptImage {
            build: image.build.clone(),
            version: image.version.clone(),
            bytes: fs::metadata(path)?.len(),
            sha256: sha256.into(),
        });
        self.root
            .write(KEPT_IMAGES, &serde_json::to_vec_pretty(&kept)?)?;
        let mut verified = self.verified();
        verified.record(path, crate::fingerprint(path)?, sha256, "");
        self.save_verified(&verified)
    }

    /// Starts to install macOS from the image at `image_path` in Mac Space `id`. The image must
    /// have been accepted before. The key is the one kept since the Space was made, or it is
    /// unwrapped now with Touch ID.
    pub fn begin_mac_setup(
        &mut self,
        id: &str,
        image: &RestoreImage,
        image_path: &Path,
    ) -> Result<MacSetup, EngineError> {
        self.require_terms()?;
        let record = self.record(id)?.clone();
        let mac = record
            .mac
            .clone()
            .ok_or_else(|| EngineError::NotAMac(record.name.clone()))?;
        // The disk is made anew below, so this holds whoever asks.
        not_set_up(&record)?;
        if self.running.contains_key(id) {
            return Err(EngineError::Running(record.name));
        }
        if self.kept_image_trusted(&image.build, image_path).is_none() {
            return Err(MacError::NotTheCopy.into());
        }
        self.check_mac_room(id)?;
        let room = crate::free_bytes(&std::env::temp_dir()).unwrap_or(u64::MAX);
        if room < self.macs.system_room {
            return Err(EngineError::DiskFull {
                free_mb: room >> 20,
                need_mb: self.macs.system_room >> 20,
            });
        }
        // Take the key from memory, or ask for Touch ID.
        let key = match self.macs.keys.remove(id) {
            Some(k) => k,
            None => {
                let raw = self.keys_unwrap(id, &crate::touch("touch.setUp", &record.name))?;
                VolumeKey::from_slice(&raw).ok_or(EngineError::KeyDamaged)?
            }
        };
        // Begin with an empty disk, so that nothing is left of an earlier install that failed.
        let disk = new_disk(&self.top_path(id), &key, mac.disk_bytes)?;
        let owner = self.owner(id)?;
        let disk = DiskServer::start(&self.nbd_path(id, "home"), disk, owner)?;
        let spec = self.mac_spec(
            &record,
            &mac,
            disk.url(),
            None,
            Some(fs::canonicalize(image_path)?),
        );
        let (mut vm, identity, worker) = self.boot_mac(&spec, &disk)?;
        let Some(identity) = identity else {
            let _ = vm.stop();
            return Err(MacError::NoIdentity.into());
        };
        // Show the install among what is running, and count it towards the limit.
        let steps = self
            .macs
            .steps
            .get(id)
            .cloned()
            .unwrap_or_else(|| Steps::new(&SETUP_STEPS));
        steps.begin("install");
        let watch = self.monitor.watch(
            format!("space:{id}"),
            monitor::Watch {
                pid: vm.pid(),
                worker: worker.found(),
                steps: Some(steps.clone()),
                ..mac_watched(id, &spec, &disk)
            },
        );
        self.macs.setups.insert(id.to_string());
        Ok(MacSetup {
            id: id.to_string(),
            vm,
            disk,
            identity,
            macos: format!("{} ({})", image.version, image.build),
            steps,
            _watch: watch,
        })
    }

    /// Boots the VM described by `spec` with `disk`, which only that VM's process may open. Returns
    /// the VM, the identity that Apple gave it, and how to find the process that runs it. If this
    /// fails, only `disk` is left, whose server ends when the caller drops it.
    fn boot_mac(
        &self,
        spec: &sealedoff_hypervisor::VmSpec,
        disk: &DiskServer,
    ) -> Result<BootedMac, EngineError> {
        let worker = sealedoff_hypervisor::NewWorker::before();
        let mut vm = self.hypervisor.create(spec)?;
        disk.admit(crate::disk::vm_peer(vm.as_ref()));
        let identity = vm.mac_identity();
        vm.start()?;
        Ok((vm, identity, worker))
    }

    /// Ends the setup with `result`. After a success the Space can be started. After a failure it
    /// can be set up again, with a new disk.
    pub fn finish_mac_setup(
        &mut self,
        mut setup: MacSetup,
        result: Result<(), EngineError>,
    ) -> Result<(), EngineError> {
        let id = setup.id.clone();
        self.macs.setups.remove(&id);
        let _ = setup.vm.stop();
        setup.disk.stop();
        drop(setup.vm);
        if let Err(e) = result {
            self.mac_setup_failed(&id, &e);
            return Err(e);
        }
        let nvram = sha256_file(&self.nvram_path(&id)).ok();
        let r = self
            .spaces
            .get_mut(&id)
            .ok_or_else(|| EngineError::NoSuchSpace(id.clone()))?;
        if let Some(m) = r.mac.as_mut() {
            m.identity = Some(setup.identity.clone());
            m.macos = Some(setup.macos.clone());
            m.nvram_sha256 = nvram;
        }
        self.save()?;
        self.macs.steps.remove(&id);
        self.note_of_space("feed.mac.ready", &id);
        Ok(())
    }

    /// Records why a setup failed, for the screen. Also for one that ended before the install
    /// began, because the download failed or was stopped.
    pub fn mac_setup_failed(&mut self, id: &str, why: &EngineError) {
        self.macs.steps.remove(id);
        let need = match why {
            EngineError::DiskFull { need_mb, .. } => Some(*need_mb),
            _ => None,
        };
        self.macs
            .failed
            .insert(id.to_string(), (why.to_string(), need));
    }

    /// Sets up Mac Space `id` from start to end while it holds the engine. For the developer's
    /// command line and tests; the app does the same steps without the lock. `steps` come from
    /// [`Self::mac_setup_steps`], and `stop` ends it early.
    pub fn set_up_mac(
        &mut self,
        id: &str,
        steps: Arc<Steps>,
        stop: &AtomicBool,
    ) -> Result<(), EngineError> {
        // Get macOS, and check the image if it is not known yet.
        let images = self.mac_images();
        let got = (|| {
            let image = images.latest()?;
            let path = images.fetch(&image, &|d, t| steps.progress("download", d, t), stop)?;
            if self.kept_image_trusted(&image.build, &path).is_none() {
                let sha = MacImages::hash(&path, &|d, t| steps.progress("check", d, t))?;
                self.accept_image(&image, &path, &sha)?;
            }
            Ok((image, path))
        })();
        let (image, path) = match got {
            Ok(x) => x,
            Err(e) => {
                self.mac_setup_failed(id, &e);
                return Err(e);
            }
        };
        // Install it.
        let mut setup = match self.begin_mac_setup(id, &image, &path) {
            Ok(s) => s,
            Err(e) => {
                self.mac_setup_failed(id, &e);
                return Err(e);
            }
        };
        let r = setup.wait(stop);
        self.finish_mac_setup(setup, r)
    }

    /// Checks that one more Mac may run. Apple allows two at a time, and those being installed
    /// count.
    pub(crate) fn check_mac_room(&self, id: &str) -> Result<(), EngineError> {
        let max = self
            .hypervisor
            .capabilities()
            .mac_guests
            .ok_or(EngineError::NoMacs)? as usize;
        let using: Vec<String> = self
            .running_macs()
            .into_iter()
            .chain(self.macs.setups.iter().cloned())
            .filter(|x| x != id)
            .collect();
        if using.len() >= max {
            let names = using
                .iter()
                .filter_map(|x| self.spaces.get(x).map(|r| r.name.clone()))
                .collect();
            return Err(EngineError::TwoMacs(names));
        }
        Ok(())
    }

    /// Returns the Mac Spaces that are running.
    pub fn running_macs(&self) -> Vec<String> {
        self.running
            .iter()
            .filter(|(_, r)| r.mac)
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Returns how many Macs may run at once on this computer, or `None` if it can't run any.
    pub fn mac_limit(&self) -> Option<u32> {
        self.hypervisor.capabilities().mac_guests
    }

    /// Shows the window of running Mac Space `id`, or brings it to the front, with the frame
    /// `look`.
    pub fn show_mac(&mut self, id: &str, look: &WindowLook) -> Result<(), EngineError> {
        let name = self.record(id)?.name.clone();
        let r = self
            .running
            .get_mut(id)
            .ok_or(EngineError::NotRunning(name))?;
        Ok(r.vm.show(look)?)
    }

    /// Changes the processors and memory of a stopped Mac Space (under *Advanced*).
    pub fn set_mac_size(&mut self, id: &str, cpus: u32, memory_mb: u64) -> Result<(), EngineError> {
        let name = self.record(id)?.name.clone();
        if self.running.contains_key(id) {
            return Err(EngineError::Running(name));
        }
        mac_size_fits(&name, cpus, memory_mb)?;
        let r = self.spaces.get_mut(id).expect("recorded");
        let before = r.clone();
        let m = r.mac.as_mut().ok_or(EngineError::NotAMac(name))?;
        m.cpus = cpus;
        m.memory_mb = memory_mb;
        self.save_change(id, before)
    }

    /// Starts Mac Space `id` with its key. Its window appears when [`Self::show_mac`] is called. If
    /// this fails, the Space is not running.
    pub(crate) fn start_mac(
        &mut self,
        id: &str,
        record: &SpaceRecord,
        key: VolumeKey,
    ) -> Result<(), EngineError> {
        let mac = record.mac.clone().expect("a Mac");
        let Some(identity) = mac.identity.clone() else {
            return Err(EngineError::MacNotSetUp(record.name.clone()));
        };
        self.check_mac_room(id)?;
        // Check the NVRAM and open the disk.
        let unchecked = self.nvram_as_left(id, record, &mac)?;
        let disk = Layered::open(
            BaseImage::zeros(mac.disk_bytes / SECTOR as u64),
            file_rw(&self.top_path(id), false)?,
            &key,
        )?;
        // The record must say that the Mac runs before it does, so that the next start knows if
        // SealedOff ended without stopping it. If this can't be written, the Mac is not started:
        // its changed NVRAM would later look like a change from outside, and the Space could not be
        // opened any more.
        self.mac_is_open(id, true)?;
        match self.boot_from(id, record, &mac, identity, disk, key) {
            Ok(r) => self.running.insert(id.to_string(), r),
            Err(e) => {
                crate::error::said(
                    format_args!("{id}: that it did not start is not recorded"),
                    self.mac_is_open(id, mac.open),
                );
                return Err(e);
            }
        };
        crate::error::said(
            format_args!("{id}: not yet covered by the master password"),
            self.cover_running(id),
        );
        self.note_of_space("feed.open.started", id);
        if unchecked {
            self.note_of_space("feed.mac.unchecked", id);
        }
        Ok(())
    }

    /// Records whether Mac Space `id` is running. If this can't be written, the record stays as it
    /// was.
    fn mac_is_open(&mut self, id: &str, open: bool) -> Result<(), EngineError> {
        let before = self.record(id)?.clone();
        match self.spaces.get_mut(id).and_then(|r| r.mac.as_mut()) {
            Some(m) if m.open != open => m.open = open,
            _ => return Ok(()),
        }
        self.save_change(id, before)
    }

    /// Checks that the NVRAM of Mac Space `id` is as it was left. Fails if it was changed while the
    /// Space was stopped. Returns whether it could not be checked, so that the user is told.
    fn nvram_as_left(
        &self,
        id: &str,
        record: &SpaceRecord,
        mac: &MacRecord,
    ) -> Result<bool, EngineError> {
        // The hash is not known if SealedOff ended while the Mac ran, or if the record wasn't
        // trusted. The Space opens all the same, because the user could otherwise not open it
        // again, and the feed says so.
        let known = mac.nvram_sha256.as_ref().filter(|_| !mac.open);
        let unchecked = known.is_none();
        if let Some(want) = known {
            if sha256_file(&self.nvram_path(id)).ok().as_deref() != Some(want.as_str()) {
                return Err(EngineError::MacChanged(record.name.clone()));
            }
        }
        Ok(unchecked)
    }

    /// Serves the disk of Mac Space `id` and boots its VM. If this fails, nothing is left running.
    fn boot_from(
        &self,
        id: &str,
        record: &SpaceRecord,
        mac: &MacRecord,
        identity: MacIdentity,
        disk: Layered<File, File>,
        key: VolumeKey,
    ) -> Result<crate::Running, EngineError> {
        let owner = self.owner(id)?;
        let disk = DiskServer::start(&self.nbd_path(id, "home"), disk, owner)?;
        let spec = self.mac_spec(record, mac, disk.url(), Some(identity), None);
        let (mut vm, _, worker) = self.boot_mac(&spec, &disk)?;
        // Its one network link goes to the broker under its own settings (NW-2). Tor and a VPN are
        // not possible, because their checks need an agent inside the Space.
        let network = match vm.take_network_link() {
            Some(link) => Some(net::start(
                id,
                std::os::unix::net::UnixDatagram::from(link),
                self.shut_in(record),
                net::Gate::Open,
            )?),
            None => None,
        };
        let watch = self.monitor.watch(
            format!("space:{id}"),
            monitor::Watch {
                pid: vm.pid(),
                worker: worker.found(),
                net: network.as_ref().map(|n| n.counters.clone()),
                ..mac_watched(id, &spec, &disk)
            },
        );
        Ok(crate::Running {
            vm,
            root: None,
            private: disk,
            hold: None,
            key,
            root_key: None,
            size_mb: spec.memory_mb,
            spec,
            worker: None,
            image: None,
            booted_apps: Vec::new(),
            sound: None,
            mac_sound: Some(record.settings().sound),
            booted: None,
            net: network,
            chain: None,
            chain_error: None,
            mac: true,
            stop_asked: false,
            held: None,
            speaks: None,
            clean: None,
            services: Vec::new(),
            as_root: false,
            socket: false,
            _watch: watch,
        })
    }

    /// Asks every Mac in `ids` that is running to shut down by itself. When the Mac locks, all are
    /// asked at once, so that their waiting times overlap.
    pub(crate) fn ask_macs_to_shut_down(&mut self, ids: &[String]) {
        for (id, r) in self
            .running
            .iter_mut()
            .filter(|(id, r)| r.mac && ids.contains(id))
        {
            match r.vm.request_stop() {
                Ok(()) => r.stop_asked = true,
                Err(e) => {
                    sealedoff_devlog::event!(Warn, "space", id, "not asked to shut down: {e}")
                }
            }
        }
    }

    /// Records the hash of the NVRAM of Mac Space `id`, which has just stopped, so that the next
    /// start can check it.
    pub(crate) fn record_nvram(&mut self, id: &str) {
        let sha = sha256_file(&self.nvram_path(id)).ok();
        if let Some(m) = self.spaces.get_mut(id).and_then(|r| r.mac.as_mut()) {
            if m.nvram_sha256 != sha || m.open {
                m.nvram_sha256 = sha;
                m.open = false;
                if let Err(e) = self.save() {
                    crate::error::say(format_args!(
                        "{id}: its NVRAM was not recorded: {}",
                        e.for_log()
                    ));
                }
            }
        }
    }

    /// Returns the path of a Mac Space's NVRAM file.
    pub(crate) fn nvram_path(&self, id: &str) -> PathBuf {
        nvram_in(self.dir(), id)
    }

    /// Describes the VM of Mac Space `r` (VM-2): its disk, the network its settings allow, display,
    /// keyboard and trackpad, and sound if it is allowed. It has no console and no vsock device,
    /// because nothing inside would answer.
    fn mac_spec(
        &self,
        r: &SpaceRecord,
        mac: &MacRecord,
        disk: String,
        identity: Option<MacIdentity>,
        install_from: Option<PathBuf>,
    ) -> sealedoff_hypervisor::VmSpec {
        let mut devices = vec![Device::Disk { nbd: disk }];
        let online = r.settings().network != sealedoff_policy::Network::None
            && r.internet == appliances::Internet::Normal
            && install_from.is_none();
        // An install needs Apple's servers, but Apple's framework reaches them itself and not
        // through the guest.
        if online {
            devices.push(Device::BrokerNet);
        }
        // During an install there is nothing to see or hear yet.
        if install_from.is_none() {
            devices.push(Device::Display);
            devices.push(Device::Input);
            if r.settings().sound {
                devices.push(Device::Audio);
            }
        }
        let dir = fs::canonicalize(self.dir()).unwrap_or_else(|_| self.dir().to_path_buf());
        sealedoff_hypervisor::VmSpec {
            space: r.id.clone(),
            settings: r.settings(),
            cpus: mac.cpus,
            memory_mb: mac.memory_mb,
            kernel: PathBuf::new(),
            initramfs: PathBuf::new(),
            devices,
            mac: Some(MacGuest {
                aux_storage: nvram_in(&dir, &r.id),
                identity,
                install_from,
            }),
            machine: None,
            pause_dir: None,
        }
    }

    /// Returns the account that a Space's disk sockets belong to, if each Space has an account of
    /// its own.
    pub(crate) fn owner(&self, id: &str) -> Result<Option<(u32, u32)>, EngineError> {
        if self.accounts {
            Ok(Some(accounts::lookup(id).ok_or_else(|| {
                EngineError::NoAccount(accounts::name(id))
            })?))
        } else {
            Ok(None)
        }
    }
}

/// How long a Mac Space may still take to shut down once the Mac is about to sleep. macOS waits 20
/// seconds for the app, and stopping the VM and sealing need the rest.
pub const SLEEP_GRACE: Duration = Duration::from_secs(14);

/// Tells a Mac Space that is shutting down that the Mac is about to sleep. The app's lock guard
/// sets it as soon as macOS announces the sleep. The wait for the shutdown reads it and ends in
/// time.
#[derive(Clone, Default)]
pub struct SleepSignal(std::sync::Arc<std::sync::Mutex<Option<Instant>>>);

impl SleepSignal {
    /// Records that macOS is about to sleep.
    pub fn announce(&self) {
        self.0.lock().unwrap().get_or_insert_with(Instant::now);
    }

    /// Does the same as [`Self::announce`], as if it had happened at `at`.
    #[cfg(feature = "dev-hooks")]
    pub fn announce_at(&self, at: Instant) {
        *self.0.lock().unwrap() = Some(at);
    }

    /// Clears the signal, once the sleep has been answered or the Mac has woken.
    pub fn clear(&self) {
        *self.0.lock().unwrap() = None;
    }

    /// Returns when a shutdown that would have until `until` must end instead.
    pub fn deadline(&self, until: Instant) -> Instant {
        match *self.0.lock().unwrap() {
            Some(at) => until.min(at + SLEEP_GRACE),
            None => until,
        }
    }
}

/// Stops a Mac Space cleanly: asks macOS to shut down, unless that was done already, and waits up
/// to `wait` ([`SHUTDOWN_WAIT`]), or less if `sleep` says that the Mac is about to sleep. Then the
/// VM is stopped, whatever it is doing. Returns whether macOS shut down by itself.
pub(crate) fn shut_down(
    vm: &mut Box<dyn sealedoff_hypervisor::Vm>,
    asked: bool,
    wait: Duration,
    sleep: &SleepSignal,
) -> bool {
    if !asked {
        if let Err(e) = vm.request_stop() {
            sealedoff_devlog::event!(Warn, "space", "-", "a Mac was not asked to shut down: {e}");
        }
    }
    let until = Instant::now() + wait;
    while Instant::now() < sleep.deadline(until) {
        if matches!(vm.state(), VmState::Stopped | VmState::Failed) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    false
}

/// The memory that a Mac Space may have, in MB: 4 to 256 GB.
const MEMORY_MB: std::ops::RangeInclusive<u64> = 4096..=262_144;

/// Checks that a Mac Space may have `cpus` processors, no more than this Mac has, and `memory_mb`
/// of memory.
fn mac_size_fits(name: &str, cpus: u32, memory_mb: u64) -> Result<(), EngineError> {
    let host_cpus = sealedoff_hypervisor::usage::cores().max(1);
    if cpus == 0 || cpus > host_cpus || !MEMORY_MB.contains(&memory_mb) {
        return Err(MacError::Size {
            name: name.into(),
            cpus: host_cpus,
        }
        .into());
    }
    Ok(())
}

/// Makes an empty disk of `bytes` under `key` at `path`. It replaces a file that exists there.
fn new_disk(path: &Path, key: &VolumeKey, bytes: u64) -> Result<Layered<File, File>, EngineError> {
    Ok(Layered::create(
        BaseImage::zeros(bytes / SECTOR as u64),
        file_rw(path, true)?,
        key,
    )?)
}

/// What [`SpaceManager::boot_mac`] returns: the VM, the identity that Apple gave it, and how to
/// find the process that runs it.
type BootedMac = (
    Box<dyn sealedoff_hypervisor::Vm>,
    Option<MacIdentity>,
    sealedoff_hypervisor::NewWorker,
);

/// Returns what the monitor shows of Mac Space `id`, without its processes, network and steps.
fn mac_watched(id: &str, spec: &sealedoff_hypervisor::VmSpec, disk: &DiskServer) -> monitor::Watch {
    monitor::Watch {
        kind: monitor::Kind::Space,
        subject: id.to_string(),
        pid: None,
        worker: None,
        cpus: spec.cpus,
        memory_mb: spec.memory_mb,
        disks: vec![disk.counters.clone()],
        net: None,
        steps: None,
    }
}

/// Returns where the state folder `dir` keeps the NVRAM of Mac Space `id`.
fn nvram_in(dir: &Path, id: &str) -> PathBuf {
    dir.join("volumes").join(format!("{id}.nvram"))
}

/// Returns the SHA-256 of a small file, in hexadecimal.
fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    std::io::copy(&mut f, &mut h)?;
    Ok(crate::hex(&h.finalize()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::can_write;
    use sealedoff_hypervisor::fake::FakeHypervisor;

    fn open(dir: &Path, hv: FakeHypervisor) -> SpaceManager {
        let keys = crate::devkeys::DevKeyStore::open(dir).unwrap();
        let mut m = crate::testkit::open(dir, Box::new(hv), Box::new(keys));
        m.set_mac_room(0, 0);
        m.set_mac_shutdown_wait(Duration::from_millis(300));
        m
    }

    /// The record says that a Mac is open before it runs. If that can't be written, the Mac does
    /// not start.
    #[test]
    fn a_mac_whose_opening_cannot_be_recorded_does_not_run() {
        let dir = tempfile::tempdir().unwrap();
        let hv = FakeHypervisor::default();
        let specs = hv.specs.clone();
        let mut m = open(dir.path(), hv);
        m.create_mac(Some("Studio"), None, None).unwrap();
        let steps = m.mac_setup_steps("studio").unwrap();
        m.set_up_mac("studio", steps, &Default::default()).unwrap();
        let made = specs.lock().unwrap().len();
        can_write(dir.path(), "spaces.json", false);
        assert!(m.start("studio").is_err());
        assert!(!m.is_running("studio"));
        assert_eq!(specs.lock().unwrap().len(), made, "no VM was made");
        can_write(dir.path(), "spaces.json", true);
        // The Mac was stopped all along, so its NVRAM is still checked.
        assert!(!m.space("studio").unwrap().mac.as_ref().unwrap().open);
        m.start("studio").unwrap();
        assert!(!m.activity(0).iter().any(|e| e.key == "feed.mac.unchecked"));
        m.lock("studio").unwrap();
        // If the Mac can't boot after that was recorded, it is stopped, and its record says so.
        m.accounts = true;
        assert!(m.start("studio").is_err() && !m.is_running("studio"));
        m.accounts = false;
        assert!(!m.space("studio").unwrap().mac.as_ref().unwrap().open);
        drop(m);
        let m = open(dir.path(), FakeHypervisor::default());
        assert!(!m.space("studio").unwrap().mac.as_ref().unwrap().open);
    }
}
