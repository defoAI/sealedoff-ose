// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs a template build: boots a builder VM, changes the template in it, and writes a new version.
//!
//! A build takes minutes, so it runs without the Space manager and without its lock. A [`BuildJob`]
//! owns everything it needs. The builder VM never sees the image it starts from as writable: its
//! changes go into a throwaway encrypted layer, and only a build that succeeds writes a new image.
//!
//! How it works:
//! 1. The start image is opened under a new layer and served as the builder's disk.
//! 2. The builder's agent adds, removes or updates packages, writes kits' files and fetches
//!    translations, and lists the apps the image then holds.
//! 3. A watcher thread ends the build when the disk is nearly full, when it is cancelled, or when
//!    it no longer moves.
//! 4. If anything changed, layer and image are written out together as the new version's image.
//!
//! Where it fits:
//! - `templates/prepare.rs` makes a [`BuildJob`]; `templates/commit.rs` records the [`Built`] it
//!   returns; the app runs it as a job (`crates/host/src/jobs.rs`).
//! - `templates/image.rs` writes the image, and `templates/reach.rs` limits what the builder
//!   reaches. `templates/catalog.rs` uses the helpers here for its own small VM.

use super::{flatten, give_internet, Change, REPOSITORIES};
use crate::error::say;
use crate::session::{Session, CONTROL_PORT};
use crate::{disk, file_rw, EngineError, RunFiles};
use sealedoff_hypervisor::{Device, Hypervisor, Vm, VmSpec, VmState};
use sealedoff_policy::Level;
use sealedoff_protocol::{HostMsg, InstalledApp, PackageChange, Stage};
use sealedoff_storage::{BaseImage, Layered, VolumeKey};
use std::fs::{self, File};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{
    AtomicBool,
    Ordering::{Relaxed, SeqCst},
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The most apps one image may list.
const MAX_APPS: usize = 2000;

/// The free room a build needs before it starts, for its layer and the new version it writes. It is
/// chosen with room to spare: a version of Browser only took 635 MB, and Everyday holds more.
pub const BUILD_NEEDS: u64 = 3 << 30;

/// A running build is stopped when less than this much room is free, because the guest's disk
/// writes would soon fail.
pub const BUILD_STOPS_BELOW: u64 = 256 << 20;

/// The builder VM's number of processors.
pub const BUILDER_CPUS: u32 = 4;

/// The builder VM's memory, in MB.
pub const BUILDER_MB: u64 = 3072;

/// After this much silence a builder counts as hung, and its build fails instead of waiting for
/// good. While it works, its agent says every 15 s that it is alive.
pub(crate) const SILENCE: Duration = Duration::from_secs(180);

/// How long a builder's agent has to write everything out and power off.
pub(crate) const POWER_OFF: Duration = Duration::from_secs(5);

/// How often the state of a running build is checked.
const LOOK_EVERY: Duration = Duration::from_millis(500);

/// The names of the steps of a build and of a catalog fetch, for which the screen has its words
/// (`step.<key>` in words/en.js).
pub(crate) mod step {
    pub(crate) const START: &str = "start";
    /// The package index is fetched.
    pub(crate) const INDEX: &str = "index";
    pub(crate) const PACKAGES: &str = "packages";
    pub(crate) const UPGRADE: &str = "upgrade";
    pub(crate) const LANGUAGES: &str = "languages";
    /// The agent looks up which apps the image holds.
    pub(crate) const APPS: &str = "apps";
    /// The new version is written.
    pub(crate) const SEAL: &str = "seal";
    /// The catalog's entries are fetched, then its icons.
    pub(crate) const LIST: &str = "list";
    pub(crate) const ICONS: &str = "icons";
}

/// Returns the steps a build will go through, for the screen: starting, the package index and the
/// packages when it installs, removes or updates, finding the apps it holds, and sealing a new
/// version.
pub(crate) fn build_steps(
    add: &[String],
    remove: &[String],
    upgrade: bool,
    languages: bool,
    always_write: bool,
) -> Arc<crate::monitor::Steps> {
    let changes = !add.is_empty() || !remove.is_empty();
    let steps = [
        (step::START, true),
        (step::INDEX, !add.is_empty() || upgrade),
        (step::PACKAGES, changes),
        (step::UPGRADE, upgrade),
        (step::LANGUAGES, languages),
        (step::APPS, true),
        (step::SEAL, changes || always_write),
    ];
    let keys: Vec<_> = steps.iter().filter(|s| s.1).map(|s| s.0).collect();
    crate::monitor::Steps::new(&keys)
}

/// Returns the error for a disk with only `free` bytes left.
fn disk_full(free: u64) -> EngineError {
    EngineError::DiskFull {
        free_mb: free >> 20,
        need_mb: BUILD_NEEDS >> 20,
    }
}

/// Opens the channel to a builder's agent. A read on it fails when the agent is silent for too
/// long.
pub(crate) fn agent_channel(vm: &mut dyn Vm) -> Result<UnixStream, EngineError> {
    let channel = UnixStream::from(vm.connect_fd(CONTROL_PORT)?);
    channel.set_read_timeout(Some(SILENCE))?;
    Ok(channel)
}

/// Checks whether a read failed because [`SILENCE`] ran out.
pub(crate) fn was_silent(e: &std::io::Error) -> bool {
    use std::io::ErrorKind::{TimedOut, WouldBlock};
    matches!(e.kind(), WouldBlock | TimedOut)
}

/// Asks a builder's agent to power off. A builder that no longer hears this is stopped by
/// [`end_builder`].
pub(crate) fn power_off(s: &mut Session) {
    let _ = s.send(&HostMsg::Shutdown);
}

/// Gives a builder `within` to power off by itself, then makes sure its VM is gone.
pub(crate) fn end_builder(mut vm: Box<dyn Vm>, within: Duration) {
    let until = Instant::now() + within;
    while vm.state() == VmState::Running && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(100));
    }
    // A failure doesn't matter: the VM may have ended already, and everything needed from it was
    // read.
    let _ = vm.stop();
}

/// What a build shares with the thread that watches it: whether the build has finished, and why the
/// watcher ended it, if it did.
#[derive(Default)]
struct Watcher {
    /// Set when the build is over, so that the thread ends.
    finished: Arc<AtomicBool>,
    /// The watcher's reason, if the watcher ended the build.
    ended: Arc<Mutex<Option<EngineError>>>,
}

/// A build that is ready to run, as [`crate::SpaceManager::prepare_build`] made it. It owns everything it
/// needs, so it runs without the manager.
pub struct BuildJob {
    /// The id of the template.
    pub(crate) template: String,
    /// What makes the builder VM.
    pub(crate) hypervisor: Arc<dyn Hypervisor>,
    /// The kernel and the initramfs that the builder VM boots, from the signed boot files.
    pub(crate) kernel: PathBuf,
    pub(crate) initramfs: PathBuf,
    /// The image the build starts from: the signed base or the current version.
    pub(crate) start: PathBuf,
    /// The start image's chunk table, from the check that `prepare_build` made. The build reads the
    /// image through it, so if the file is swapped meanwhile the build fails and no version is made
    /// of it.
    pub(crate) start_table: Arc<sealedoff_storage::ChunkTable>,
    /// The hash of that image.
    pub(crate) start_sha: String,
    /// The hash of the signed base, which the new version records.
    pub(crate) parent: String,
    /// The folder where the new image is written.
    pub(crate) images: PathBuf,
    /// The socket on which the build disk is served.
    pub(crate) nbd: PathBuf,
    /// What the VM is called in the logs.
    pub(crate) log_name: String,
    /// The packages to add and to remove, and whether to bring every other one up to date.
    pub(crate) add: Vec<String>,
    pub(crate) remove: Vec<String>,
    pub(crate) upgrade: bool,
    /// The packages the template is to hold when the build is done.
    pub(crate) recipe: Vec<String>,
    /// What the screen calls this change.
    pub(crate) change: Change,
    /// Write a new version even if no package changed (for a new base, or a kit's files). Otherwise
    /// an update writes one only when the builder says that a package changed (UP-17).
    pub(crate) always_write: bool,
    /// The apps that the user said may go with this update.
    pub(crate) without: Vec<String>,
    /// One digest over the kits' files and downloads, recorded with the version.
    pub(crate) kit_digest: Option<String>,
    /// Whether the build starts from the signed base instead of the current version.
    pub(crate) from_base: bool,
    /// The kits the new version holds. The next fields are these kits' files, written before the
    /// package manager runs, and the files of kits that were taken out, removed after it.
    pub(crate) kits: Vec<String>,
    pub(crate) kit_write: Vec<sealedoff_protocol::KitFile>,
    pub(crate) kit_remove: Vec<String>,
    /// The kits' downloads (the builder skips one it has already), and the folders of downloads
    /// that no kit holds any more.
    pub(crate) kit_fetch: Vec<sealedoff_protocol::KitFetch>,
    pub(crate) kit_unfetch: Vec<String>,
    /// The languages to translate the new version into; `None`: this build leaves the translations
    /// as they are. `for_languages`: the build is for nothing else. `languages_kept`: what the
    /// version holds if they are left as they are.
    pub(crate) languages: Option<Vec<String>>,
    pub(crate) for_languages: bool,
    pub(crate) languages_kept: Option<Vec<String>>,
    /// The host names the builder may reach besides Alpine's: those of this template's kits.
    pub(crate) hosts: Vec<String>,
    /// Lets the screen watch the build.
    pub(crate) monitor: Arc<crate::monitor::Monitor>,
    /// How far each step is, for the screen.
    pub(crate) steps: Arc<crate::monitor::Steps>,
    /// Lets the build be ended from outside.
    pub(crate) control: Arc<crate::jobs::Control>,
}

/// A finished build and what it holds now, to be recorded by [`crate::SpaceManager::commit_build`].
pub struct Built {
    /// The id of the template.
    pub(crate) template: String,
    /// If the image changed: the new image's file name (in `templates/images/`), its hash, and its
    /// chunk table, made as it was written.
    pub(crate) image: Option<(String, String, Arc<sealedoff_storage::ChunkTable>)>,
    /// The hash of the image that the build started from, and that of the signed base.
    pub(crate) start_sha: String,
    pub(crate) parent: String,
    /// The apps the image holds.
    pub(crate) apps: Vec<InstalledApp>,
    /// The packages and the kits that the version was built with.
    pub(crate) recipe: Vec<String>,
    pub(crate) kits: Vec<String>,
    /// The languages they are translated into, besides English.
    pub(crate) languages: Option<Vec<String>>,
    /// Only translations were added, so the version that *Undo* goes back to stays the same.
    pub(crate) for_languages: bool,
    /// What the screen calls this change.
    pub(crate) change: Change,
    /// Whether the build was an update.
    pub(crate) upgrade: bool,
    /// The packages an update changed, by name (UP-17).
    pub(crate) changes: Vec<PackageChange>,
    /// Apps that may be removed by this change (UP-18).
    pub(crate) without: Vec<String>,
    /// One digest over the kits' files and downloads that the version was built with.
    pub(crate) kit_files: Option<String>,
    /// The version was built again from the signed base, so older versions kept for undoing are
    /// dropped with the old base.
    pub(crate) from_base: bool,
}

/// What a builder reports at its end: the apps its image holds, the languages they are translated
/// into, and what an update changed (`None`: no update ran).
pub(crate) struct Left {
    pub(crate) apps: Vec<InstalledApp>,
    pub(crate) languages: Option<Vec<String>>,
    pub(crate) updated: Option<Vec<PackageChange>>,
}

impl Built {
    /// Returns the apps the built image holds.
    pub fn apps(&self) -> &[InstalledApp] {
        &self.apps
    }

    /// Checks whether the build made a new version. An update that changed nothing makes none.
    pub fn wrote(&self) -> bool {
        self.image.is_some()
    }

    /// Returns the packages its update changed, by name.
    pub fn changes(&self) -> &[PackageChange] {
        &self.changes
    }

    /// Adds a package to the recipe, as a test's stand-in for a build that added one.
    #[cfg(test)]
    pub(crate) fn recipe_push(&mut self, package: &str) {
        if !self.recipe.iter().any(|p| p == package) {
            self.recipe.push(package.into());
        }
    }
}

impl BuildJob {
    /// Returns the id of the template it builds.
    pub fn template(&self) -> &str {
        &self.template
    }

    /// Runs the build: boots the builder, makes the change, reads back what the image holds, and
    /// writes the new version. This takes minutes, so no lock may be held.
    pub fn run(self) -> Result<Built, EngineError> {
        fs::create_dir_all(&self.images)?;
        // The layer's file is deleted when this function ends, however it ends.
        let top_path = self.images.join(format!("build-{}.top", self.template));
        let _top = RunFiles::of([top_path.clone()]);
        let top = file_rw(&top_path, true)?;
        let base = BaseImage::open_with_table(File::open(&self.start)?, self.start_table.clone())?;
        // The layer gets a new key that is never stored, so nothing in it can be read after this
        // run.
        let layered = Layered::create(base, top, &VolumeKey::generate()?)?;
        let server = disk::DiskServer::start(&self.nbd, layered, None)?;
        // The VM works on the disk; when it is gone the disk comes back, to be written out.
        let mut watching = None;
        let result = self.in_vm(&server, &mut watching);
        let layered = server.finish();
        match (result, layered) {
            (Ok(r), Some(layered)) => self.write_version(r, layered),
            (Ok(_), None) => Err(EngineError::BuildDiskBusy),
            (Err(e), _) => Err(e),
        }
    }

    /// Returns the job's steps, as the screen sees them.
    pub fn steps(&self) -> Arc<crate::monitor::Steps> {
        self.steps.clone()
    }

    /// Lets `control` end this build while it runs.
    pub fn with_control(mut self, control: Arc<crate::jobs::Control>) -> Self {
        self.control = control;
        self
    }

    /// Returns what can end this build from outside.
    pub fn control(&self) -> Arc<crate::jobs::Control> {
        self.control.clone()
    }

    /// Checks whether its builder needs the internet.
    pub(crate) fn network(&self) -> bool {
        !self.add.is_empty() || self.upgrade || self.languages.is_some()
    }

    /// Returns the hosts its builder may reach: none at all when it has no network.
    pub fn reach(&self) -> Vec<String> {
        if self.network() {
            self.hosts()
        } else {
            Vec::new()
        }
    }

    /// Returns the hosts of Alpine's repositories and of this template's kits.
    fn hosts(&self) -> Vec<String> {
        REPOSITORIES
            .iter()
            .map(|s| s.to_string())
            .chain(self.hosts.iter().cloned())
            .collect()
    }

    /// Does everything that happens in the builder VM, from its start to its end. `watching` keeps
    /// the VM on the screen until the caller drops it.
    fn in_vm(
        &self,
        server: &disk::DiskServer,
        watching: &mut Option<crate::monitor::WatchGuard>,
    ) -> Result<Left, EngineError> {
        self.steps.begin(step::START);
        let mut devices = vec![
            Device::Console,
            Device::Entropy,
            Device::Vsock,
            Device::Disk { nbd: server.url() },
        ];
        if self.network() {
            devices.push(Device::BrokerNet);
        }
        // Describe the VM, with a network device only if this build needs one.
        let spec = VmSpec {
            space: self.log_name.clone(),
            settings: Level::AskFirst.settings(),
            cpus: BUILDER_CPUS,
            memory_mb: BUILDER_MB,
            kernel: self.kernel.clone(),
            initramfs: self.initramfs.clone(),
            devices,
            mac: None,
            machine: None,
            pause_dir: None,
        };
        let worker = sealedoff_hypervisor::NewWorker::before();
        let mut vm = self.hypervisor.create(&spec)?;
        // Only the builder VM's process may open the build disk.
        server.admit(disk::vm_peer(vm.as_ref()));
        vm.start()?;
        // The builder reaches Alpine's repositories, and the exact host of each second repository
        // this template's kits name; nothing else.
        let net = give_internet(vm.as_mut(), self.hosts(), &self.log_name)?;
        *watching = Some(self.monitor.watch(
            format!("build:{}", self.template),
            crate::monitor::Watch {
                kind: crate::monitor::Kind::Build,
                subject: self.template.clone(),
                pid: vm.pid(),
                worker: worker.found(),
                cpus: spec.cpus,
                memory_mb: spec.memory_mb,
                disks: vec![server.counters.clone()],
                net: net.clone(),
                steps: Some(self.steps.clone()),
            },
        ));
        // Talk to the agent while the watcher thread looks after the disk, the network and the
        // user's cancel.
        let watcher = Watcher::default();
        let out = agent_channel(vm.as_mut()).and_then(|channel| {
            self.watch(&watcher, channel.try_clone()?, server.counters.clone(), net);
            self.with_agent(Session::open(Box::new(channel), 1)?)
        });
        // The watcher stops. If the watcher ended the build, its reason counts, not the broken
        // channel.
        watcher.finished.store(true, SeqCst);
        let ended = watcher.ended.lock().unwrap().take();
        let was_stopped = matches!(ended, Some(EngineError::Stopped(_)));
        // A build that was ended from outside gets no time to power off.
        end_builder(
            vm,
            if was_stopped {
                Duration::ZERO
            } else {
                POWER_OFF
            },
        );
        out.map_err(|e| ended.unwrap_or_else(|| self.why_it_failed(e)))
    }

    /// Starts a thread that ends the build from outside when it can't go on.
    ///
    /// That is so when the disk is nearly full: the guest's writes would fail and its package
    /// manager hang, while its agent still says it is alive. It is also so when the build is
    /// cancelled, has no internet or makes no progress. Closing `channel` ends whatever waits on
    /// it.
    fn watch(
        &self,
        watcher: &Watcher,
        channel: UnixStream,
        disk: Arc<disk::DiskCounters>,
        net: Option<Arc<sealedoff_netbroker::Counters>>,
    ) {
        let (images, network) = (self.images.clone(), self.network());
        let (control, steps) = (self.control.clone(), self.steps.clone());
        let (finished, ended) = (watcher.finished.clone(), watcher.ended.clone());
        std::thread::spawn(move || {
            while !finished.load(SeqCst) {
                // Bytes read, written and received show whether the build still moves.
                let bytes = disk.read.load(Relaxed)
                    + disk.written.load(Relaxed)
                    + net
                        .as_ref()
                        .map_or(0, |n| n.down.load(Relaxed) + n.up.load(Relaxed));
                // A full disk comes first; the job's control decides about everything else.
                let why = match crate::free_bytes(&images) {
                    Some(free) if free < BUILD_STOPS_BELOW => Some(disk_full(free)),
                    _ => control
                        .look(&steps, bytes, network)
                        .map(EngineError::Stopped),
                };
                if let Some(why) = why {
                    *ended.lock().unwrap() = Some(why);
                    // A failure only means that the other side closed the channel already.
                    let _ = channel.shutdown(std::net::Shutdown::Both);
                    return;
                }
                std::thread::sleep(LOOK_EVERY);
            }
        });
    }

    /// Returns the reason to give for `e`, the error of a build that failed by itself.
    fn why_it_failed(&self, e: EngineError) -> EngineError {
        match (crate::free_bytes(&self.images), e) {
            (Some(free), _) if free < BUILD_STOPS_BELOW => disk_full(free),
            (_, EngineError::Io(io)) if was_silent(&io) => {
                EngineError::Stopped(crate::jobs::Stop::Stuck)
            }
            // It failed because there is no internet, so the job can go on when that is back.
            _ if self.network() && !self.control.online() => {
                EngineError::Stopped(crate::jobs::Stop::Offline)
            }
            (_, e) => e,
        }
    }

    /// Has the builder's agent make the change, step by step in the order the steps need, and
    /// returns what the image holds afterwards.
    fn with_agent(&self, mut s: Session) -> Result<Left, EngineError> {
        self.steps.finish(step::START);
        // The agent's progress moves the steps on the screen.
        let steps = self.steps.clone();
        s.on_progress(move |stage, done, total| match stage {
            Stage::Index if done < total => steps.begin(step::INDEX),
            Stage::Index => steps.finish(step::INDEX),
            Stage::Packages => steps.progress(step::PACKAGES, done, total),
            Stage::Upgrade => steps.progress(step::UPGRADE, done, total),
            Stage::Languages => steps.progress(step::LANGUAGES, done, total),
        });
        // The kits' files come first: they hold a kit's repository, key and settings, which apk
        // needs before it can add the kit's packages.
        if !self.kit_write.is_empty() {
            s.kit_files(&self.kit_write, &[])?;
        }
        if !self.add.is_empty() || !self.remove.is_empty() {
            s.system_change(&self.add, &self.remove)?;
            self.steps.finish(step::PACKAGES);
        }
        // The kits' downloads come next, made with the curl that their packages brought. Downloads
        // of kits that were taken out are removed.
        if !self.kit_fetch.is_empty() || !self.kit_unfetch.is_empty() {
            s.kit_fetch(&self.kit_fetch, &self.kit_unfetch)?;
        }
        // The files of a kit that was taken out are removed only after its packages.
        if !self.kit_remove.is_empty() {
            s.kit_files(&[], &self.kit_remove)?;
        }
        // An update brings every package up to date.
        let mut updated = None;
        if self.upgrade {
            updated = Some(s.system_upgrade()?);
            self.steps.finish(step::UPGRADE);
        }
        // Translations come last, because they must match the versions the apps have now.
        let mut languages = self.languages_kept.clone();
        if let Some(want) = &self.languages {
            self.steps.begin(step::LANGUAGES);
            languages = match s.translations(want) {
                Ok(()) => Some(want.clone()),
                // A failed translation does not hold up the new versions of the apps.
                Err(EngineError::Build(why)) if !self.for_languages => {
                    say(format_args!("{}: {why}", self.log_name));
                    None
                }
                Err(e) => return Err(e),
            };
            self.steps.finish(step::LANGUAGES);
        }
        // What the image holds now is what the Spaces on this template can turn on.
        self.steps.begin(step::APPS);
        let apps = s.list_apps(MAX_APPS)?;
        self.steps.finish(step::APPS);
        power_off(&mut s);
        Ok(Left {
            apps,
            languages,
            updated,
        })
    }

    /// Writes the new version's image, if the build changed anything, and returns what is to be
    /// recorded. `layered` is the start image with the builder's changes over it.
    fn write_version(
        &self,
        left: Left,
        mut layered: Layered<File, File>,
    ) -> Result<Built, EngineError> {
        let Left {
            apps,
            languages,
            updated,
        } = left;
        // An update that changed nothing writes no version.
        let changes = updated.unwrap_or_default();
        let changed = self.writes(&changes, &languages);
        // Layer and start image are written out as one new image, unless the user cancels
        // meanwhile.
        let image = if changed {
            self.steps.begin(step::SEAL);
            let steps = self.steps.clone();
            let image = flatten(
                &mut layered,
                &self.images,
                &self.template,
                &mut |done, total| {
                    steps.progress(step::SEAL, done, total);
                    !self.control.cancelled()
                },
            )?;
            self.steps.finish(step::SEAL);
            Some(image)
        } else {
            // There is nothing to seal, so the step is shown as finished rather than waiting.
            self.steps.finish(step::SEAL);
            None
        };
        // What `commit_build` needs to record.
        Ok(Built {
            template: self.template.clone(),
            image,
            start_sha: self.start_sha.clone(),
            parent: self.parent.clone(),
            apps,
            recipe: self.recipe.clone(),
            kits: self.kits.clone(),
            languages,
            for_languages: self.for_languages,
            change: self.change,
            upgrade: self.upgrade,
            changes,
            without: self.without.clone(),
            kit_files: self.kit_digest.clone(),
            from_base: self.from_base,
        })
    }

    /// Checks whether this build makes a new version: packages were added or removed, the build
    /// always writes one, or its update changed a package or a translation (UP-17).
    pub(crate) fn writes(
        &self,
        changes: &[PackageChange],
        languages: &Option<Vec<String>>,
    ) -> bool {
        !self.add.is_empty()
            || !self.remove.is_empty()
            || self.always_write
            || self.upgrade && (!changes.is_empty() || *languages != self.languages_kept)
    }
}
