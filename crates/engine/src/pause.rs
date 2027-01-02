// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Pauses a Space to the disk, and resumes it once.
//!
//! A pause keeps what the Space had in memory and the key of its throwaway root disk. Both go into
//! one encrypted volume that is made for this pause alone, and nothing is ever written plain. The
//! volume's secret comes from the Space's own key and from a salt in the sealed records. So the
//! volume opens only for someone who can open the Space, and an old copy of it that is put back is
//! refused.
//!
//! How it works:
//! 1. `pause_begin` stops the VM where it is, and makes a [`PauseJob`]. `resume_begin` checks the
//!    pause, and makes a [`ResumeJob`].
//! 2. The job's `run` moves gigabytes and takes seconds, so the caller runs it without the engine's
//!    lock.
//! 3. `pause_end` records the pause. `resume_end` deletes the record first and only then lets the
//!    Space run, so that a pause is used once. A Space that can't come back starts fresh from its
//!    saved files.
//! 4. A stop ends either of them at any moment (`end_pause`): what was half made is deleted, and
//!    the Space is stopped.
//!
//! Where it fits:
//! - Called through `crates/desktop-macos/src/pause.rs`, which closes the Space's windows and shows
//!   them again.
//! - `start.rs` comes here when a paused Space is started, and `stop.rs` when one is stopped.
//! - The encrypted volume is made by `crates/platform-macos/src/volumes.rs`, and the VM's memory is
//!   saved by `crates/hv-apple/src/apple.rs`.
//! - Pausing in memory only, for a Space that forgets, is in `stop.rs`.

use crate::error::{said, say};
use crate::keybind::OpenedKey;
use crate::start::Started;
use crate::stop::FEED_STOPPED;
use crate::{
    disk, file_rw, hex, remove_said, snapshots, EngineError, Running, SpaceManager, SpaceRecord,
    Unlock,
};
use hmac::{Hmac, Mac};
use sealedoff_hypervisor::{Freezer, Hypervisor, NewWorker, SealedVolumes, Vm, VmSpec};
use sealedoff_policy::Endpoint;
use sealedoff_storage::{BaseImage, Layered, VolumeKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// The activity feed's line for a Space that was paused.
pub const FEED_PAUSED: &str = "feed.open.paused";
/// The feed's line for a Space that came back as it was.
pub const FEED_RESUMED: &str = "feed.open.resumed";
/// The feed's line for a Space that could not come back and started fresh.
pub const FEED_FRESH: &str = "feed.open.startedFresh";

/// The sealed record that lists the paused Spaces.
const RECORD: &str = "paused.json";
/// The number of the set of devices that a Space's VM is made of. It is raised whenever they
/// change, because memory that was saved with other devices can't be restored.
const DEVICES: u32 = 1;
/// How much room a pause must leave free on the disk, in bytes. With less than this the Space could
/// not be resumed, because no Space starts then.
pub(crate) const SPARE: u64 = disk::FLOOR;
/// The room an encrypted volume needs for itself, beside what is in it.
const VOLUME_EXTRA: u64 = 256 << 20;
/// The file with the VM's memory, inside the volume.
const MEMORY: &str = "memory";
/// The file with [`Inside`], inside the volume.
const INSIDE: &str = "space.json";

/// A paused Space, as the sealed records keep it. It has nothing of what is open in the Space.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Paused {
    /// When it was paused, in seconds since 1970.
    pub at: u64,
    /// The salt that the volume's secret is made with.
    salt: [u8; 32],
    /// How much room the volume's file takes on the disk.
    pub bytes: u64,
    /// The hash of the volume's file.
    sha256: String,
    /// How the file of the home disk was left. If it has changed since, the saved memory no longer
    /// fits it.
    home: Mark,
    /// The same for the root disk.
    root: Mark,
    /// The value of [`DEVICES`] when it was paused.
    devices: u32,
    /// The version of the computer's own system when it was paused. Another version may refuse the
    /// saved memory.
    pub system: String,
    /// The version of its template that it runs on. It is kept until the pause is gone.
    pub(crate) booted: Option<String>,
    /// The image file of that version, or `None` for the signed base.
    pub(crate) image: Option<String>,
}

/// What tells whether a file was changed: its inode, its size, and when it was last written and
/// changed, in nanoseconds. The number of the disk is left out, because it can be another one after
/// a restart of the computer.
type Mark = (u64, u64, i64, i64);

/// Returns the [`Mark`] of the file at `path`.
fn mark(path: &Path) -> std::io::Result<Mark> {
    use std::os::unix::fs::MetadataExt;
    let m = fs::metadata(path)?;
    Ok((
        m.ino(),
        m.size(),
        m.mtime() * 1_000_000_000 + m.mtime_nsec(),
        m.ctime() * 1_000_000_000 + m.ctime_nsec(),
    ))
}

/// A key while it is written or read. It is wiped when it is dropped.
#[derive(Default, Serialize, Deserialize)]
#[serde(transparent)]
struct Secret(Vec<u8>);

impl Drop for Secret {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.0);
    }
}

/// What is sealed in the volume beside the VM's memory.
#[derive(Serialize, Deserialize)]
struct Inside {
    /// The key of the root disk.
    root_key: Secret,
    /// What the VM was made as. It has to be made the same way again.
    spec: VmSpec,
    /// The memory its programs are held to, in MiB.
    size_mb: u64,
    /// The apps in the version of its template that it runs on.
    booted_apps: Vec<String>,
    /// Whether its agent understands what it is told of a language.
    understood: bool,
    /// What the window host wants to know again about the windows. The engine does not read it.
    #[serde(default)]
    windows: serde_json::Value,
}

/// What is being done to a Space that is neither running nor stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Turn {
    Pausing,
    Resuming,
}

/// A pause or a resume that is under way, and the means to end it.
#[derive(Clone)]
pub(crate) struct Turning {
    /// Which of the two it is.
    pub(crate) what: Turn,
    /// Set when a stop has ended it.
    ended: Arc<AtomicBool>,
    /// What ends the VM at once, as soon as there is one.
    vm: Arc<Mutex<Option<Arc<dyn Freezer>>>>,
}

impl Turning {
    /// Returns one for `what`, with no VM yet.
    fn new(what: Turn) -> Self {
        Turning {
            what,
            ended: Default::default(),
            vm: Default::default(),
        }
    }
    /// Ends it, and the VM with it. This does not wait until it has ended.
    fn end(&self) {
        self.ended.store(true, Ordering::SeqCst);
        let vm = self.vm.lock().unwrap().clone();
        if let Some(vm) = vm {
            vm.end();
        }
    }
    /// Returns whether a stop has ended it.
    fn is_ended(&self) -> bool {
        self.ended.load(Ordering::SeqCst)
    }
    /// Returns an error if a stop has ended it.
    fn go_on(&self) -> Result<(), EngineError> {
        match self.is_ended() {
            true => Err(stopped()),
            false => Ok(()),
        }
    }
}

/// Returns the error for a pause or a resume that a stop has ended.
fn stopped() -> EngineError {
    EngineError::StoppedMeanwhile("it".into())
}

/// Why a Space can't be paused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum NoPause {
    /// It promises to keep nothing.
    Forgets,
    /// It is a Mac Space.
    Mac,
    /// This computer has no way to seal the pause.
    NotHere,
}

/// The encrypted volume of one pause.
struct Volume {
    /// What makes and opens it.
    host: Arc<dyn SealedVolumes>,
    /// The volume's file.
    file: PathBuf,
    /// The folder it is opened at, which exists only while it is open.
    at: PathBuf,
    /// The secret that opens it.
    secret: zeroize::Zeroizing<String>,
}

impl Volume {
    /// Opens the volume, runs `f` with the folder it is open at, and closes it again, also when `f`
    /// fails. With `new`, the volume is made first, with room for that many bytes.
    fn with<T>(
        &self,
        new: Option<u64>,
        f: impl FnOnce(&Path) -> Result<T, EngineError>,
    ) -> Result<T, EngineError> {
        use std::os::unix::fs::DirBuilderExt;
        fs::DirBuilder::new().mode(0o700).create(&self.at)?;
        let opened = match new {
            Some(bytes) => self.host.create(&self.file, bytes, &self.secret, &self.at),
            None => self.host.open(&self.file, &self.secret, &self.at),
        };
        let done = opened.map_err(EngineError::from).and_then(|()| f(&self.at));
        let closed = self.host.close(&self.at);
        let _ = fs::remove_dir(&self.at);
        let done = done?;
        closed?;
        Ok(done)
    }
}

/// Returns the secret of a volume, made from the Space's key, its id and the salt of this pause.
fn secret(key: &VolumeKey, id: &str, salt: &[u8; 32]) -> zeroize::Zeroizing<String> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key.expose()).expect("any length");
    mac.update(b"sealedoff.pause.v1\0");
    mac.update(id.as_bytes());
    mac.update(&[0]);
    mac.update(salt);
    zeroize::Zeroizing::new(hex(&mac.finalize().into_bytes()))
}

/// Returns a hash of what the file at `path` holds.
///
/// The hash covers each block that is not all zeros together with its place, and then the file's
/// size. Parts that nothing was written to are not read; in a Space that uses little of its memory
/// that is most of the file. How the disk stores the file makes no difference to the hash.
fn sha256_of(path: &Path) -> std::io::Result<String> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::FileExt;
    const BLOCK: u64 = 1 << 20;
    let f = File::open(path)?;
    let size = f.metadata()?.len();
    let mut h = Sha256::new();
    let mut b = vec![0u8; BLOCK as usize];
    let mut at = 0;
    while at < size {
        // Find the next place that holds data. If the disk can't tell, everything is read.
        // SAFETY: the descriptor is open for the whole call, and the other arguments are numbers.
        let next = unsafe { libc::lseek(f.as_raw_fd(), at as libc::off_t, libc::SEEK_DATA) };
        if next < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ENXIO) {
            break;
        }
        at = at.max(next.max(0) as u64 / BLOCK * BLOCK);
        let n = (size - at).min(BLOCK) as usize;
        f.read_exact_at(&mut b[..n], at)?;
        if b[..n].iter().any(|b| *b != 0) {
            h.update(at.to_le_bytes());
            h.update(&b[..n]);
        }
        at += BLOCK;
    }
    h.update(size.to_le_bytes());
    Ok(hex(&h.finalize()))
}

/// A pause that has begun: what [`PauseJob::run`] needs.
pub struct PauseJob {
    id: String,
    /// The Space's settings when the pause began.
    record: SpaceRecord,
    /// The error if the disk fills up meanwhile.
    full: EngineError,
    running: Box<Running>,
    freezer: Arc<dyn Freezer>,
    volume: Volume,
    salt: [u8; 32],
    inside: Inside,
    turning: Turning,
    top: PathBuf,
    root: PathBuf,
    system: String,
    booted: Option<String>,
    image: Option<String>,
}

/// How a pause went, for [`SpaceManager::pause_end`].
pub struct PauseDone {
    id: String,
    record: SpaceRecord,
    turning: Turning,
    /// The record of the pause. If it failed, the error, with the Space if its VM can still go on.
    how: Result<Paused, (Option<Box<Running>>, EngineError)>,
}

impl PauseJob {
    /// Saves the VM's memory into the volume and ends the VM. It takes seconds, so the caller must
    /// not hold the engine's lock.
    pub fn run(self) -> PauseDone {
        let mut timed = sealedoff_devlog::span("space", &self.id, || "pause".into());
        let PauseJob {
            id,
            record,
            full,
            mut running,
            freezer,
            volume,
            salt,
            inside,
            turning,
            top,
            root,
            system,
            booted,
            image,
        } = self;
        let bytes =
            (inside.spec.memory_mb << 20) + inside.spec.memory_mb * (1 << 20) / 16 + VOLUME_EXTRA;
        // Make the volume, and write the memory and the keys into it.
        let written = volume.with(Some(bytes), |at| {
            timed.step("volume made");
            turning.go_on()?;
            freezer.save(&at.join(MEMORY))?;
            timed.step("memory written");
            let json = zeroize::Zeroizing::new(serde_json::to_vec(&inside)?);
            let mut f = File::create(at.join(INSIDE))?;
            std::io::Write::write_all(&mut f, &json)?;
            f.sync_all()?;
            // A write of the Space that waits for room would be lost with the VM.
            if running.hold.as_ref().is_some_and(|h| h.waits()) {
                return Err(full);
            }
            turning.go_on()
        });
        timed.step("volume closed");
        // It failed, or a stop ended it: the Space is handed back, and what was written is deleted.
        if let Err(e) = written {
            remove_said(&volume.file);
            timed.end(Some(&e));
            return PauseDone {
                id,
                record,
                turning,
                how: Err((Some(running), e)),
            };
        }
        // From here on everything is on the disk. The VM ends first and its disks after it, and
        // then it is noted how their files were left.
        let sealed = (|| {
            let hash = std::thread::spawn({
                let f = volume.file.clone();
                move || -> std::io::Result<String> {
                    File::open(&f)?.sync_all()?;
                    sha256_of(&f)
                }
            });
            // The memory is saved already, so a VM that does not stop can end when it is dropped.
            let _ = running.vm.stop();
            if let Some(c) = running.chain.take() {
                c.stop();
            }
            let Running {
                vm,
                root: root_disk,
                private,
                ..
            } = *running;
            drop(vm);
            for d in [root_disk, Some(private)].into_iter().flatten() {
                match d.finish() {
                    Some(mut l) => l.sync()?,
                    None => return Err(EngineError::DiskNotClosed(id.clone())),
                }
            }
            let sha256 = hash
                .join()
                .map_err(|_| std::io::Error::other("not read back"))??;
            use std::os::unix::fs::MetadataExt;
            Ok(Paused {
                at: crate::now(),
                salt,
                bytes: fs::metadata(&volume.file)?.blocks() * 512,
                sha256,
                home: mark(&top)?,
                root: mark(&root)?,
                devices: DEVICES,
                system,
                booted,
                image,
            })
        })();
        timed.step("VM ended, disks closed");
        timed.end(sealed.as_ref().err());
        PauseDone {
            id,
            record,
            turning,
            how: sealed.map_err(|e: EngineError| (None, e)),
        }
    }
}

/// A resume that has begun: what [`ResumeJob::run`] needs.
pub struct ResumeJob {
    id: String,
    record: SpaceRecord,
    paused: Paused,
    key: VolumeKey,
    volume: Volume,
    hypervisor: Arc<dyn Hypervisor>,
    turning: Turning,
    root_base: BaseImage<File>,
    private: Layered<File, File>,
    hold: Arc<disk::Hold>,
    root_path: PathBuf,
    nbd: [PathBuf; 2],
}

/// How a resume went, for [`SpaceManager::resume_end`].
pub struct ResumeDone {
    id: String,
    record: SpaceRecord,
    paused: Paused,
    key: VolumeKey,
    turning: Turning,
    how: Result<Box<Back>, EngineError>,
    /// What was open, also when only the memory could not be restored.
    windows: serde_json::Value,
}

/// A VM that has its memory back and does not run yet, with its disks.
struct Back {
    vm: Box<dyn Vm>,
    root: disk::DiskServer,
    private: disk::DiskServer,
    hold: Arc<disk::Hold>,
    inside: Inside,
    root_key: VolumeKey,
    worker: NewWorker,
}

impl ResumeJob {
    /// Makes a new VM and restores the saved memory into it. It takes seconds, so the caller must
    /// not hold the engine's lock.
    pub fn run(self) -> ResumeDone {
        let mut timed = sealedoff_devlog::span("space", &self.id, || "resume".into());
        let ResumeJob {
            id,
            record,
            paused,
            key,
            volume,
            hypervisor,
            turning,
            root_base,
            private,
            hold,
            root_path,
            nbd,
        } = self;
        let mut windows = serde_json::Value::Null;
        // The file is hashed while the volume opens. If it was changed since the pause, nothing of
        // it is used.
        let hash = std::thread::spawn({
            let f = volume.file.clone();
            move || sha256_of(&f)
        });
        let how = volume.with(None, |at| {
            timed.step("volume open");
            turning.go_on()?;
            // Read the keys, and open the disks with them. The VM gets the disks' new addresses.
            let raw = zeroize::Zeroizing::new(fs::read(at.join(INSIDE))?);
            let mut inside: Inside = serde_json::from_slice(&raw)?;
            windows = inside.windows.clone();
            let root_key = VolumeKey::from_slice(&std::mem::take(&mut inside.root_key).0)
                .ok_or(EngineError::KeyDamaged)?;
            let root = Layered::open(root_base, file_rw(&root_path, false)?, &root_key)?;
            let root = disk::DiskServer::start_held(&nbd[0], root, None, Some(hold.clone()))?;
            let private = disk::DiskServer::start_held(&nbd[1], private, None, Some(hold.clone()))?;
            let mut urls = [root.url(), private.url()].into_iter();
            for d in &mut inside.spec.devices {
                if let sealedoff_hypervisor::Device::Disk { nbd } = d {
                    *nbd = urls.next().unwrap_or_default();
                }
            }
            // Make the VM as it was made before, and let only its own process open the disks.
            let worker = NewWorker::before();
            let vm = hypervisor.create(&inside.spec)?;
            let peer = disk::vm_peer(vm.as_ref());
            root.admit(peer);
            private.admit(peer);
            let freezer = vm.freezer().ok_or(EngineError::NoPause(NoPause::NotHere))?;
            *turning.vm.lock().unwrap() = Some(freezer.clone());
            turning.go_on()?;
            timed.step("VM made");
            freezer.restore(&at.join(MEMORY))?;
            timed.step("memory back");
            Ok(Box::new(Back {
                vm,
                root,
                private,
                hold,
                inside,
                root_key,
                worker,
            }))
        });
        timed.step("volume closed");
        let same = matches!(hash.join(), Ok(Ok(h)) if h == paused.sha256);
        timed.step("checked");
        let how = match how {
            Ok(_) if !same => Err(EngineError::PauseChanged(record.name.clone())),
            Ok(_) if turning.is_ended() => Err(stopped()),
            how => how,
        };
        timed.end(how.as_ref().err());
        ResumeDone {
            id,
            record,
            paused,
            key,
            turning,
            how,
            windows: if same { windows } else { Default::default() },
        }
    }
}

/// How a Space came to run again.
#[derive(Debug, Clone, PartialEq)]
pub enum Resumed {
    /// It is as it was left. This is what the window host had kept about its windows.
    AsItWas(serde_json::Value),
    /// It could not come back, and was started from its saved files. This is what the window host
    /// had kept about its windows.
    Fresh(serde_json::Value),
}

impl SpaceManager {
    /// Sets what makes and opens the encrypted volume of a pause. Without it no Space can be
    /// paused.
    pub fn set_sealed_volumes(&mut self, host: Arc<dyn SealedVolumes>) {
        self.volumes = Some(host);
        self.sweep_pauses();
    }

    /// Makes a start of a paused Space only begin the resume. The caller then takes the job with
    /// [`Self::take_resume`] and runs it without the engine's lock.
    pub fn resume_in_steps(&mut self) {
        self.in_steps = true;
    }

    /// Reads the list of paused Spaces when the engine opens. A list that was not sealed by this
    /// engine is ignored, so nothing is resumed from it.
    pub(crate) fn load_paused(&mut self) {
        self.paused = match self.root.read(RECORD) {
            crate::sealed::Record::Trusted(b) => serde_json::from_slice(&b).unwrap_or_default(),
            _ => Default::default(),
        };
        self.paused.retain(|id, _| self.spaces.contains_key(id));
        self.sweep_pauses();
    }

    /// Writes the list of paused Spaces, sealed. An empty list is deleted.
    fn save_paused(&self) -> Result<(), EngineError> {
        if self.paused.is_empty() {
            return Ok(self.root.remove(RECORD)?);
        }
        Ok(self
            .root
            .write(RECORD, &serde_json::to_vec_pretty(&self.paused)?)?)
    }

    /// Cleans up what a crash or a power cut left behind: volumes that are still open are closed,
    /// and files that belong to no pause are deleted.
    fn sweep_pauses(&self) {
        let ours = format!("{}-", self.socket_tag());
        if let (Some(host), Ok(dir)) = (&self.volumes, fs::read_dir(&self.run_dir)) {
            for e in dir.flatten() {
                let n = e.file_name().to_string_lossy().into_owned();
                if n.starts_with(&ours) && n.ends_with(".pause") {
                    let _ = host.close(&e.path());
                    let _ = fs::remove_dir(e.path());
                }
            }
        }
        for e in fs::read_dir(self.dir.join("volumes"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let n = e.file_name().to_string_lossy().into_owned();
            let Some(id) = n.strip_suffix(".pause.dmg").or(n.strip_suffix(".root")) else {
                continue;
            };
            // Keep the files of a Space that is paused, running, or on its way to either.
            let used = self.paused.contains_key(id)
                || self.running.contains_key(id)
                || self.turning.contains_key(id);
            // A `.root` file may also belong to an appliance or a builder, whose name is not that
            // of a Space.
            if !used && (n.ends_with(".pause.dmg") || self.spaces.contains_key(id)) {
                remove_said(&e.path());
            }
        }
    }

    /// Returns the file of Space `id`'s volume.
    fn pause_path(&self, id: &str) -> PathBuf {
        self.dir.join("volumes").join(format!("{id}.pause.dmg"))
    }

    /// Returns the folder that Space `id`'s volume is opened at.
    pub(crate) fn pause_mount(&self, id: &str) -> PathBuf {
        self.run_dir
            .join(format!("{}-{id}.pause", self.socket_tag()))
    }

    /// Returns why Space `id` can't be paused, or `None` if it can.
    pub fn no_pause(&self, id: &str) -> Result<Option<NoPause>, EngineError> {
        let r = self.record(id)?;
        Ok(if r.disposable || r.throwaway {
            Some(NoPause::Forgets)
        } else if r.is_mac() {
            Some(NoPause::Mac)
        } else if self.volumes.is_none() || self.accounts {
            Some(NoPause::NotHere)
        } else {
            None
        })
    }

    /// Returns the record of Space `id`'s pause, or `None` if it is not paused to the disk.
    pub fn paused(&self, id: &str) -> Option<&Paused> {
        self.paused.get(id)
    }

    /// Returns the ids of the paused Spaces.
    pub fn paused_ids(&self) -> Vec<String> {
        self.paused.keys().cloned().collect()
    }

    /// Returns whether Space `id` was paused under another version of the computer's system or with
    /// other devices. It may have to start fresh then.
    pub fn pause_is_doubtful(&self, id: &str) -> bool {
        self.paused
            .get(id)
            .is_some_and(|p| p.system != self.system || p.devices != DEVICES)
    }

    /// Returns whether Space `id` is being paused or resumed now, and which.
    pub fn turning(&self, id: &str) -> Option<Turn> {
        self.turning.get(id).map(|t| t.what)
    }

    /// Returns the ids of the Spaces that are being paused or resumed.
    pub fn turning_ids(&self) -> Vec<String> {
        self.turning.keys().cloned().collect()
    }

    /// Returns how many bytes a pause of Space `id` may need, which is what its VM holds in memory
    /// now, and how many are free on the disk.
    pub fn pause_room(&self, id: &str) -> Result<(u64, u64), EngineError> {
        let r = self
            .running
            .get(id)
            .ok_or_else(|| EngineError::NotRunning(id.into()))?;
        let most = r.spec.memory_mb << 20;
        let holds = r
            .worker
            .and_then(sealedoff_hypervisor::process_usage)
            .map_or(most, |u| u.resident.min(most));
        let free = (self.free_room)(&self.dir).unwrap_or(u64::MAX);
        Ok((holds + VOLUME_EXTRA, free))
    }

    /// Checks whether Space `id` can be paused now, and changes nothing.
    pub fn pause_check(&self, id: &str) -> Result<(), EngineError> {
        let record = self.record(id)?;
        if let Some(why) = self.no_pause(id)? {
            return Err(EngineError::NoPause(why));
        }
        self.settled(id)?;
        if !self.is_running(id) || self.file_jobs.contains(id) {
            return Err(EngineError::NotRunning(record.name.clone()));
        }
        let (need, free) = self.pause_room(id)?;
        if free < need + self.pause_spare || self.waits_for_room(id) {
            return Err(EngineError::NoRoomToPause {
                name: record.name.clone(),
                need: need + self.pause_spare,
                free,
            });
        }
        Ok(())
    }

    /// Returns whether Space `id` is paused, and not stopped, when the Mac locks. This is asked
    /// only about a Space that asks before it opens; one on Locked down is stopped.
    pub fn pauses_with_mac(&self, id: &str) -> bool {
        self.record(id).is_ok_and(|r| {
            r.level() != Some(sealedoff_policy::Level::LockedDown)
                && self.no_pause(id).is_ok_and(|n| n.is_none())
        })
    }

    /// Returns the ids of all Spaces that are not stopped: running, paused, or on their way to
    /// either.
    pub fn not_stopped(&self) -> Vec<String> {
        self.running
            .keys()
            .chain(self.turning.keys())
            .chain(self.paused.keys())
            .cloned()
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    /// Returns what ends Space `id`'s VM at once, for a stop that takes too long. It is used
    /// without the engine's lock. A pause or a resume under way counts as ended from now on.
    pub fn ender(&self, id: &str) -> Option<Arc<dyn Freezer>> {
        match self.turning.get(id) {
            Some(t) => {
                t.ended.store(true, Ordering::SeqCst);
                t.vm.lock().unwrap().clone()
            }
            None => self.running.get(id)?.vm.freezer(),
        }
    }

    /// Begins to pause Space `id`: its device and the microphone are taken back, and its VM stops
    /// where it is.
    ///
    /// The Space's agent must have written its files out before. `windows` is what the window host
    /// gets back at the resume.
    pub fn pause_begin(
        &mut self,
        id: &str,
        windows: serde_json::Value,
    ) -> Result<PauseJob, EngineError> {
        self.pause_check(id)?;
        let record = self.record(id)?.clone();
        let host = self
            .volumes
            .clone()
            .ok_or(EngineError::NoPause(NoPause::NotHere))?;
        let running = self
            .running
            .get(id)
            .ok_or_else(|| EngineError::NotRunning(record.name.clone()))?;
        let (Some(freezer), Some(machine), Some(root_key)) = (
            running.vm.freezer(),
            running.vm.machine(),
            running.root_key.as_ref(),
        ) else {
            return Err(EngineError::NoPause(NoPause::NotHere));
        };
        // Collect what has to be sealed with the memory.
        let mut spec = running.spec.clone();
        spec.machine = Some(machine);
        let inside = Inside {
            root_key: Secret(root_key.expose().to_vec()),
            spec,
            size_mb: running.size_mb,
            booted_apps: running.booted_apps.clone(),
            understood: running.speaks.as_ref().is_some_and(|s| s.1),
            windows,
        };
        let (need, free) = self.pause_room(id)?;
        // Every pause has a new salt, and with it a new secret.
        let mut salt = [0u8; 32];
        getrandom::fill(&mut salt).map_err(EngineError::Random)?;
        let volume = Volume {
            host,
            file: self.pause_path(id),
            at: self.pause_mount(id),
            secret: secret(&running.key, id, &salt),
        };
        // The Space gives back what it was handed, and its VM stops where it is.
        let (booted, image) = (running.booted.clone(), running.image.clone());
        self.listening_ends_for(id);
        self.device_back(id, crate::devices::Left::SpaceStopped);
        remove_said(&volume.file);
        let mut running = self.running.remove(id).expect("found above");
        if let Err(e) = running.vm.pause() {
            self.running.insert(id.into(), running);
            return Err(e.into());
        }
        if let Some(c) = running.chain.as_mut() {
            c.pause();
        }
        running.sound = None;
        // From now on a stop finds the pause here, and can end it.
        let turning = Turning::new(Turn::Pausing);
        *turning.vm.lock().unwrap() = Some(freezer.clone());
        self.turning.insert(id.into(), turning.clone());
        Ok(PauseJob {
            id: id.into(),
            full: EngineError::NoRoomToPause {
                name: record.name.clone(),
                need: need + self.pause_spare,
                free,
            },
            record,
            running: Box::new(running),
            freezer,
            volume,
            salt,
            inside,
            turning,
            top: self.top_path(id),
            root: self.root_path(id),
            system: self.system.clone(),
            booted,
            image,
        })
    }

    /// Records the pause. If it could not be made, the Space runs on as it was.
    ///
    /// If a stop came in the meantime, the Space is stopped instead, and nothing of the pause is
    /// kept.
    pub fn pause_end(&mut self, done: PauseDone) -> Result<(), EngineError> {
        let PauseDone {
            id,
            record: before,
            turning,
            how,
        } = done;
        self.turning.remove(&id);
        if turning.is_ended() {
            if let Err((Some(mut r), _)) = how {
                let _ = r.vm.stop();
                self.stop_chain(&id, r.chain.take(), false);
            }
            return self.ended_meanwhile(&id);
        }
        match how {
            Ok(p) => {
                self.end_capture(&id, crate::capture::Ended::SpaceStopped);
                self.remove_appliance_layers(&id, false, &[]);
                self.clipboard.forget(&Endpoint::Space(id.clone()));
                self.paused.insert(id.clone(), p);
                if let Err(e) = self.save_paused() {
                    // A pause that is not in the records can't be resumed, so the Space is stopped
                    // and the error is returned.
                    self.paused.remove(&id);
                    let _ = self.ended_meanwhile(&id);
                    return Err(e);
                }
                self.note_space(&id, FEED_PAUSED);
                if let Err(e) = self.take_snapshot(&id, snapshots::Reason::Lock) {
                    say(format_args!("{id}: no snapshot: {}", e.for_log()));
                }
                Ok(())
            }
            Err((Some(mut r), e)) => {
                // The VM is still there, so it goes on, with its network and its sound.
                if let Err(gone) = r.vm.resume() {
                    let _ = r.vm.stop();
                    self.stop_chain(&id, r.chain.take(), false);
                    let _ = self.ended_meanwhile(&id);
                    say(format_args!(
                        "{id}: did not go on after its pause failed: {gone}"
                    ));
                    return Err(e);
                }
                if let Some(c) = r.chain.as_mut() {
                    c.resume();
                }
                if let Ok(record) = self.record(&id).cloned() {
                    r.sound = self.start_sound(&record, r.vm.as_mut());
                }
                self.running.insert(id.clone(), *r);
                self.catch_up(&id, &before);
                Err(e)
            }
            Err((None, e)) => {
                let _ = self.ended_meanwhile(&id);
                Err(e)
            }
        }
    }

    /// Brings Space `id`, which runs on after its pause failed, into line with its settings. While it
    /// was being paused it was not in the list of running Spaces, so a change of them passed it by.
    fn catch_up(&mut self, id: &str, before: &SpaceRecord) {
        let Some(now) = self.spaces.get(id).cloned() else {
            return;
        };
        let same = before.internet == now.internet
            && before.chain() == now.chain()
            && before.pihole_allowed == now.pihole_allowed
            && before.vpn == now.vpn;
        if !same {
            self.internet_follows(id);
        }
        // The way out is the same, but what the firewall lets through may have changed, also for
        // every Space.
        self.apply_network(&now, false);
    }

    /// Cleans up after Space `id` was stopped while it was being paused or resumed, as after any
    /// stop.
    fn ended_meanwhile(&mut self, id: &str) -> Result<(), EngineError> {
        self.end_capture(id, crate::capture::Ended::SpaceStopped);
        self.clipboard.forget(&Endpoint::Space(id.into()));
        self.remove_appliance_layers(id, false, &[]);
        self.pause_gone(id)?;
        remove_said(&self.root_path(id));
        self.note_space(id, FEED_STOPPED);
        if let Err(e) = self.take_snapshot(id, snapshots::Reason::Lock) {
            say(format_args!("{id}: no snapshot: {}", e.for_log()));
        }
        Ok(())
    }

    /// Removes the pause of Space `id`. The record is deleted from the disk first and the file
    /// after it, so that the pause can't be used again whatever happens in between.
    fn pause_gone(&mut self, id: &str) -> Result<(), EngineError> {
        if let Some(p) = self.paused.remove(id) {
            if let Err(e) = self.save_paused() {
                self.paused.insert(id.into(), p);
                return Err(e);
            }
            self.collect_images();
        }
        remove_said(&self.pause_path(id));
        Ok(())
    }

    /// Stops Space `id` if it is paused, or is being paused or resumed. No VM is started for it.
    /// Returns whether it was any of these.
    pub(crate) fn end_pause(&mut self, id: &str, line: &str) -> Result<bool, EngineError> {
        if let Some(t) = self.turning.get(id) {
            t.end();
            return Ok(true);
        }
        if !self.paused.contains_key(id) {
            return Ok(false);
        }
        self.pause_gone(id)?;
        remove_said(&self.root_path(id));
        self.note_space(id, line);
        Ok(true)
    }

    /// Refuses what can't be done to a Space while it is being paused or resumed.
    pub fn settled(&self, id: &str) -> Result<(), EngineError> {
        match self.turning.contains_key(id) {
            true => Err(EngineError::Turning(self.record(id)?.name.clone())),
            false => Ok(()),
        }
    }

    /// Refuses what would change the home of a paused Space, or the image it runs on.
    pub(crate) fn not_paused(&self, id: &str) -> Result<(), EngineError> {
        self.settled(id)?;
        match self.paused.contains_key(id) {
            true => Err(EngineError::Paused(self.record(id)?.name.clone())),
            false => Ok(()),
        }
    }

    /// Pauses Space `id` in one call, for the development CLI and the tests. The app does it in
    /// steps.
    pub fn pause(&mut self, id: &str) -> Result<(), EngineError> {
        let done = self.pause_begin(id, serde_json::Value::Null)?.run();
        self.pause_end(done)
    }

    /// Returns an error while the Mac is locked: macOS then refuses to restore a VM's memory.
    fn while_unlocked(&self, record: &SpaceRecord) -> Result<(), EngineError> {
        match self.volumes.as_ref().is_some_and(|v| v.locked()) {
            true => Err(EngineError::MacLocked(record.name.clone())),
            false => Ok(()),
        }
    }

    /// Begins to resume Space `id`, whose key was opened with `opened`.
    ///
    /// If the pause can't be used, the Space starts fresh. Otherwise the job waits for
    /// [`Self::take_resume`], or is run at once if the caller did not ask for steps.
    pub(crate) fn resume_begin(
        &mut self,
        id: &str,
        record: &SpaceRecord,
        opened: OpenedKey,
    ) -> Result<(), EngineError> {
        let p = self.paused.get(id).cloned().expect("paused");
        self.while_unlocked(record)?;
        let key = &opened.key;
        let made = (|| {
            let host = self
                .volumes
                .clone()
                .ok_or(EngineError::NoPause(NoPause::NotHere))?;
            // The memory fits only the same devices and disks that nothing has written to since.
            let changed = || EngineError::PauseChanged(record.name.clone());
            if p.devices != DEVICES
                || mark(&self.top_path(id))? != p.home
                || mark(&self.root_path(id))? != p.root
            {
                return Err(changed());
            }
            let booted = p.booted.as_deref().ok_or_else(changed)?;
            Ok(ResumeJob {
                id: id.into(),
                record: record.clone(),
                paused: p.clone(),
                volume: Volume {
                    host,
                    file: self.pause_path(id),
                    at: self.pause_mount(id),
                    secret: secret(key, id, &p.salt),
                },
                hypervisor: self.hypervisor.clone(),
                turning: Turning::new(Turn::Resuming),
                root_base: self.booted_base(booted, p.image.as_deref())?,
                private: Layered::open(
                    self.private_base()?,
                    file_rw(&self.top_path(id), false)?,
                    key,
                )?,
                // The home keeps the size it was paused with. It grows at its next fresh start.
                hold: disk::Hold::new(&self.dir, self.free_room),
                root_path: self.root_path(id),
                nbd: [self.nbd_path(id, "root"), self.nbd_path(id, "home")],
                key: VolumeKey::from_bytes(key.expose()),
            })
        })();
        match made {
            Ok(job) => {
                // The home opened with this key, so the key is marked as working. A mark that can't
                // be saved now is saved at the next start.
                said(
                    format_args!("{id}: its key's mark is not kept"),
                    self.key_worked(id, &opened),
                );
                self.turning.insert(id.into(), job.turning.clone());
                self.resumes.insert(id.into(), job);
            }
            Err(e) => {
                say(format_args!(
                    "{}: its pause can't be used: {}",
                    record.id,
                    e.for_log()
                ));
                self.start_fresh(id, opened.key, serde_json::Value::Null)?;
                return Ok(());
            }
        }
        if self.in_steps {
            return Ok(());
        }
        let job = self.take_resume(id).expect("just made");
        let done = job.run();
        self.resume_end(done).map(|_| ())
    }

    /// Takes the job that a start of the paused Space `id` has made. The caller runs it without the
    /// engine's lock.
    pub fn take_resume(&mut self, id: &str) -> Option<ResumeJob> {
        self.resumes.remove(id)
    }

    /// Removes the pause for good, and then lets the Space run. A Space that could not come back
    /// starts fresh from its saved files.
    pub fn resume_end(&mut self, done: ResumeDone) -> Result<Resumed, EngineError> {
        let ResumeDone {
            id,
            record,
            paused,
            key,
            turning,
            how,
            windows,
        } = done;
        self.turning.remove(&id);
        // Its settings may have been changed while its memory was being restored.
        let record = self.record(&id).cloned().unwrap_or(record);
        if turning.is_ended() {
            drop(how);
            self.ended_meanwhile(&id)?;
            return Err(EngineError::StoppedMeanwhile(record.name));
        }
        let back = match how {
            Ok(b) => *b,
            Err(e) => {
                // The Mac was locked in the meantime. Nothing ran and nothing was written, so the
                // pause stays as it is.
                self.while_unlocked(&record)?;
                say(format_args!(
                    "{}: did not come back: {}",
                    record.id,
                    e.for_log()
                ));
                self.start_fresh(&id, key, windows.clone())?;
                return Ok(Resumed::Fresh(windows));
            }
        };
        self.pause_gone(&id)?;
        let Back {
            mut vm,
            root,
            private,
            hold,
            inside,
            root_key,
            worker,
        } = back;
        if let Err(e) = vm.resume() {
            say(format_args!("{}: did not go on: {e}", record.id));
            drop((vm, root, private));
            self.start_fresh(&id, key, windows.clone())?;
            return Ok(Resumed::Fresh(windows));
        }
        self.settle_started(
            &record,
            Started {
                vm,
                root,
                home: private,
                hold,
                key,
                root_key,
                spec: inside.spec,
                size_mb: inside.size_mb,
                booted: paused.booted,
                image: paused.image,
                booted_apps: inside.booted_apps,
                knows_languages: inside.understood,
                worker,
            },
        )?;
        self.note_space(&id, FEED_RESUMED);
        Ok(Resumed::AsItWas(windows))
    }

    /// Removes the pause of Space `id` and starts the Space from its saved files. `windows` is
    /// remembered for [`Self::take_fresh`].
    fn start_fresh(
        &mut self,
        id: &str,
        key: VolumeKey,
        windows: serde_json::Value,
    ) -> Result<(), EngineError> {
        self.pause_gone(id)?;
        remove_said(&self.root_path(id));
        self.start_unlocked(id, Unlock::Held(key))?;
        self.fresh.insert(id.into(), windows);
        self.note_space(id, FEED_FRESH);
        Ok(())
    }

    /// Returns what the window host had kept, if Space `id` had to start fresh since this was last
    /// asked.
    pub fn take_fresh(&mut self, id: &str) -> Option<serde_json::Value> {
        self.fresh.remove(id)
    }

    /// Returns the images that paused and running Spaces use. They are kept until those Spaces are
    /// stopped.
    pub(crate) fn paused_images(&self) -> impl Iterator<Item = String> + '_ {
        let turning = self.running.values().filter_map(|r| r.image.clone());
        self.paused
            .values()
            .filter_map(|p| p.image.clone())
            .chain(turning)
    }
}

/// Returns the version and the build of the computer's own system.
#[cfg(target_os = "macos")]
pub(crate) fn system() -> String {
    let ask = |what: &std::ffi::CStr| {
        let mut b = [0u8; 64];
        let mut n = b.len();
        // SAFETY: the name is a C string, and `b` is given with its own length. Nothing is set.
        let ok = unsafe {
            libc::sysctlbyname(
                what.as_ptr(),
                b.as_mut_ptr().cast(),
                &mut n,
                std::ptr::null_mut(),
                0,
            )
        } == 0;
        let s = String::from_utf8_lossy(&b[..n.min(b.len())]).into_owned();
        ok.then(|| s.trim_end_matches('\0').to_string())
    };
    [c"kern.osproductversion", c"kern.osversion"]
        .into_iter()
        .filter_map(ask)
        .collect::<Vec<_>>()
        .join(" ")
}
/// Returns nothing on other systems, where no version is known.
#[cfg(not(target_os = "macos"))]
pub(crate) fn system() -> String {
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::FileExt;

    /// Volumes that are plain folders beside their file. Nothing is encrypted here.
    #[derive(Default)]
    struct Folders {
        /// Whether no volume can be made.
        full: AtomicBool,
        /// Where the files of the volume are while it is closed.
        inside: Mutex<PathBuf>,
    }

    fn move_all(from: &Path, to: &Path) {
        for e in fs::read_dir(from).unwrap().flatten() {
            fs::rename(e.path(), to.join(e.file_name())).unwrap();
        }
    }

    impl SealedVolumes for Folders {
        fn locked(&self) -> bool {
            false
        }
        fn create(
            &self,
            file: &Path,
            _: u64,
            _: &str,
            _: &Path,
        ) -> Result<(), sealedoff_hypervisor::PlatformError> {
            if self.full.load(Ordering::SeqCst) {
                return Err(sealedoff_hypervisor::PlatformError::Backend("full".into()));
            }
            fs::write(file, b"").unwrap();
            let inside = file.with_extension("inside");
            let _ = fs::create_dir(&inside);
            *self.inside.lock().unwrap() = inside;
            Ok(())
        }
        fn open(
            &self,
            file: &Path,
            _: &str,
            at: &Path,
        ) -> Result<(), sealedoff_hypervisor::PlatformError> {
            move_all(&file.with_extension("inside"), at);
            Ok(())
        }
        fn close(&self, at: &Path) -> Result<(), sealedoff_hypervisor::PlatformError> {
            if !self.full.load(Ordering::SeqCst) {
                move_all(at, &self.inside.lock().unwrap());
            }
            Ok(())
        }
    }

    /// Returns an engine whose Space Work runs with a network link and is being captured.
    fn linked(dir: &Path) -> (SpaceManager, Arc<Folders>) {
        let hv = sealedoff_hypervisor::fake::FakeHypervisor::default();
        *hv.links.lock().unwrap() = true;
        let keys = crate::devkeys::DevKeyStore::open(dir).unwrap();
        let mut m = crate::testkit::open(dir, Box::new(hv), Box::new(keys));
        let volumes = Arc::new(Folders::default());
        m.set_pause_spare(0);
        m.set_sealed_volumes(volumes.clone());
        m.create(crate::kinds::Kind::Work, None).unwrap();
        m.start("work").unwrap();
        m.start_capture("work", 60, false).unwrap();
        (m, volumes)
    }

    /// A pause ends a capture of the Space, and a pause that fails does not.
    #[test]
    fn a_capture_ends_with_the_pause() {
        let dir = tempfile::tempdir().unwrap();
        let (mut m, volumes) = linked(dir.path());
        volumes.full.store(true, Ordering::SeqCst);
        assert!(m.pause("work").is_err());
        assert!(m.is_running("work") && m.captured("work"), "it goes on");
        volumes.full.store(false, Ordering::SeqCst);
        m.pause("work").unwrap();
        assert!(!m.captured("work"));
        let ended = m.capture("work", 1).unwrap().ended;
        assert_eq!(ended, Some(crate::capture::Ended::SpaceStopped));
    }

    /// A stronger wall that a Space was given while it was being paused or resumed stands as soon as
    /// the Space runs.
    #[test]
    fn a_wall_given_meanwhile_stands() {
        let dir = tempfile::tempdir().unwrap();
        let (mut m, volumes) = linked(dir.path());
        let chained = |m: &SpaceManager| m.running["work"].chain.is_some();
        assert!(!chained(&m));
        // The pause fails.
        volumes.full.store(true, Ordering::SeqCst);
        let job = m.pause_begin("work", serde_json::Value::Null).unwrap();
        m.set_wall("work", true).unwrap();
        assert!(m.pause_end(job.run()).is_err());
        assert!(chained(&m), "after a pause that failed");
        // The pause holds, and the wall comes while the Space is being resumed.
        volumes.full.store(false, Ordering::SeqCst);
        m.set_wall("work", false).unwrap();
        assert!(!chained(&m));
        m.pause("work").unwrap();
        m.resume_in_steps();
        m.start("work").unwrap();
        let job = m.take_resume("work").unwrap();
        m.set_wall("work", true).unwrap();
        let back = m.resume_end(job.run()).unwrap();
        assert!(matches!(back, Resumed::AsItWas(_)));
        assert!(chained(&m), "after a resume");
        m.lock("work").unwrap();
    }

    /// What was blocked for every Space while one was being paused, was paused or was being resumed
    /// is blocked in it as soon as it runs.
    #[test]
    fn a_block_made_meanwhile_holds() {
        let dir = tempfile::tempdir().unwrap();
        let (mut m, volumes) = linked(dir.path());
        let block = |m: &mut SpaceManager, name: &str| {
            let mut every = m.every().every.clone();
            every.block.push(name.into());
            let plan = crate::firewall::Plan {
                every: Some(every),
                ..Default::default()
            };
            m.change_rules(None, plan).unwrap();
        };
        let held = |m: &SpaceManager| {
            let net = m.running["work"].net.as_ref().unwrap();
            let watch = net.watch.lock().unwrap();
            watch.rules() == Some(&m.rules_of(&m.spaces["work"]))
        };
        volumes.full.store(true, Ordering::SeqCst);
        let job = m.pause_begin("work", serde_json::Value::Null).unwrap();
        block(&mut m, "one.example");
        assert!(m.pause_end(job.run()).is_err());
        assert!(held(&m), "after a pause that failed");
        volumes.full.store(false, Ordering::SeqCst);
        m.pause("work").unwrap();
        block(&mut m, "two.example");
        m.resume_in_steps();
        m.start("work").unwrap();
        let job = m.take_resume("work").unwrap();
        block(&mut m, "three.example");
        m.resume_end(job.run()).unwrap();
        assert!(held(&m), "after a resume");
        m.lock("work").unwrap();
    }

    /// The hash depends on what the file holds and where, and not on how the disk stores it.
    #[test]
    fn a_files_hash_is_of_what_it_holds_and_where() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, whole: bool, at: u64, size: u64| {
            let p = dir.path().join(name);
            let f = File::create(&p).unwrap();
            if whole {
                f.write_all_at(&vec![0u8; size as usize], 0).unwrap();
            }
            f.set_len(size).unwrap();
            f.write_all_at(b"memory", at).unwrap();
            sha256_of(&p).unwrap()
        };
        let one = file("a", false, 5 << 20, 9 << 20);
        assert_eq!(one, file("b", true, 5 << 20, 9 << 20), "holes or zeros");
        assert_ne!(one, file("c", false, 6 << 20, 9 << 20), "elsewhere");
        assert_ne!(
            one,
            file("d", false, (5 << 20) + 1, 9 << 20),
            "elsewhere in a block"
        );
        assert_ne!(
            one,
            file("e", false, 5 << 20, (9 << 20) + 1),
            "another size"
        );
    }
}
