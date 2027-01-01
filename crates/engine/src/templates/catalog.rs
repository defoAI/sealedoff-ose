// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Fetches the list of apps that can be installed, with their icons.
//!
//! The list is the catalog of Alpine's repository. It is fetched in a small VM of its own, which
//! can run beside template builds and is then thrown away. Entries and icons come from a guest, so
//! each is checked before it is kept.
//!
//! How it works:
//! 1. [`SpaceManager::prepare_catalog_fetch`] makes a [`CatalogJob`], unless a fetch is running.
//! 2. [`CatalogJob::run`] boots the VM and receives the entries, then the icons. The screen sees
//!    them arrive.
//! 3. [`SpaceManager::commit_catalog`] stores a complete catalog. A failed fetch leaves the last
//!    one in place.
//!
//! Where it fits:
//! - The app fetches the catalog (`crates/host/src/engine/templates.rs`) and shows it when the
//!   user adds apps.
//! - The VM is handled with the helpers in `templates/build.rs`, and what it reaches is limited by
//!   `templates/reach.rs`.

use super::build::{agent_channel, end_builder, power_off, step, was_silent, SILENCE};
use super::{give_internet, BASE, REPOSITORIES};
use crate::session::Session;
use crate::{disk, file_rw, kits, EngineError, RunFiles, SpaceManager};
use sealedoff_hypervisor::{Device, Hypervisor, VmSpec};
use sealedoff_policy::Level;
use sealedoff_protocol::{AppIcon, CatalogEntry, ToolEntry};
use sealedoff_storage::{BaseImage, Layered, VolumeKey};
use serde::Serialize;
use std::fs::{self, File};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// A fetched catalog: its entries, the apps' icons as checked pixels, and the packages without a window.
pub type Catalog = (Vec<CatalogEntry>, Vec<AppIcon>, Vec<ToolEntry>);

/// The most entries a catalog may hold (Alpine v3.24 had 702 desktop apps on 2026-11-08).
const MAX_CATALOG: usize = 5000;

/// The fetching VM's processors, and its memory in MB. Reading apk's index and making two downloads
/// takes far less than a build.
const FETCHER_CPUS: u32 = 2;
const FETCHER_MB: u64 = 1024;

/// How long the fetching VM has to power off. This is short, because it has nothing to write out.
const POWER_OFF: Duration = Duration::from_secs(3);

/// What a running catalog fetch has received so far, which the screen shows meanwhile.
#[derive(Debug, Default)]
pub struct CatalogProgress {
    /// Whether a fetch is running. The other two are what it has received so far.
    pub running: bool,
    pub entries: Vec<CatalogEntry>,
    /// The icons by app id, each 64×64 RGBA pixels.
    pub icons: std::collections::HashMap<String, Vec<u8>>,
}

/// Where a catalog fetch stands, for the screen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct CatalogStatus {
    pub fetching: bool,
    /// How many entries, and below how many icons, the running fetch has received so far.
    pub entries: usize,
    pub icons: usize,
}

/// A catalog fetch that is ready to run without the manager. It uses a small builder VM of its own
/// on the signed base, under a throwaway layer, which reaches only the repository. It can run
/// beside template builds, and nothing of it is kept but the catalog.
pub struct CatalogJob {
    pub(crate) hypervisor: Arc<dyn Hypervisor>,
    /// The kernel and the initramfs that the VM boots.
    pub(crate) kernel: PathBuf,
    pub(crate) initramfs: PathBuf,
    /// The signed base, already checked, which is the VM's disk.
    pub(crate) base: BaseImage<File>,
    /// The throwaway layer's file, and the socket on which the disk is served.
    pub(crate) top: PathBuf,
    pub(crate) nbd: PathBuf,
    /// What was received so far, shared with the manager for the screen.
    pub(crate) progress: Arc<std::sync::Mutex<CatalogProgress>>,
    pub(crate) monitor: Arc<crate::monitor::Monitor>,
    pub(crate) steps: Arc<crate::monitor::Steps>,
}

impl CatalogJob {
    /// Runs the fetch: boots the VM, fetches the catalog and stops the VM. Entries and icons go
    /// into the shared progress as they arrive.
    pub fn run(self) -> Result<Catalog, EngineError> {
        let timed = sealedoff_devlog::span("build", "-", || "get the list of apps".into());
        let out = self.fetch();
        timed.end(out.as_ref().err());
        out
    }

    /// Fetches the list and the icons in a small VM, which is then thrown away. This is slow, so no
    /// lock may be held meanwhile.
    pub(crate) fn fetch(self) -> Result<Catalog, EngineError> {
        // The disk: the signed base under a throwaway layer, whose file is deleted at the end.
        let _top = RunFiles::of([self.top.clone()]);
        let top = file_rw(&self.top, true)?;
        let layered = Layered::create(self.base, top, &VolumeKey::generate()?)?;
        let server = disk::DiskServer::start(&self.nbd, layered, None)?;
        let disk_counters = server.counters.clone();
        let steps = self.steps.clone();
        steps.begin(step::START);
        // A small VM with that disk and a network device.
        let spec = VmSpec {
            space: "catalog".into(),
            settings: Level::AskFirst.settings(),
            cpus: FETCHER_CPUS,
            memory_mb: FETCHER_MB,
            kernel: self.kernel.clone(),
            initramfs: self.initramfs.clone(),
            devices: vec![
                Device::Console,
                Device::Entropy,
                Device::Vsock,
                Device::Disk { nbd: server.url() },
                Device::BrokerNet,
            ],
            mac: None,
            machine: None,
            pause_dir: None,
        };
        let progress = self.progress.clone();
        let result = (|| -> Result<Catalog, EngineError> {
            let worker = sealedoff_hypervisor::NewWorker::before();
            let mut vm = self.hypervisor.create(&spec)?;
            server.admit(disk::vm_peer(vm.as_ref()));
            vm.start()?;
            // It reaches Alpine's repositories and nothing else.
            let hosts = REPOSITORIES.iter().map(|s| s.to_string()).collect();
            let net = give_internet(vm.as_mut(), hosts, "catalog")?;
            // "What's running" shows this VM while it works.
            let _watching = self.monitor.watch(
                "catalog",
                crate::monitor::Watch {
                    kind: crate::monitor::Kind::Catalog,
                    subject: String::new(),
                    pid: vm.pid(),
                    worker: worker.found(),
                    cpus: spec.cpus,
                    memory_mb: spec.memory_mb,
                    disks: vec![disk_counters.clone()],
                    net,
                    steps: Some(steps.clone()),
                },
            );
            // Ask the agent for the list. Each batch goes to the screen as it comes.
            let out = (|| {
                let channel = agent_channel(vm.as_mut())?;
                let mut s = Session::open(Box::new(channel), 1)?;
                steps.finish(step::START);
                let st = steps.clone();
                // Show how far the package index is.
                s.on_progress(move |stage, done, total| {
                    if stage == sealedoff_protocol::Stage::Index {
                        if done < total {
                            st.begin(step::INDEX)
                        } else {
                            st.finish(step::INDEX)
                        }
                    }
                });
                let got = s.fetch_catalog_with(
                    MAX_CATALOG,
                    |entries| {
                        let mut p = progress.lock().unwrap();
                        p.entries.extend_from_slice(entries);
                        steps.progress(step::LIST, p.entries.len() as u64, 0);
                    },
                    |icons| {
                        let mut p = progress.lock().unwrap();
                        for i in icons {
                            p.icons.insert(i.id.clone(), i.rgba.clone());
                        }
                        steps.progress(step::ICONS, p.icons.len() as u64, 0);
                    },
                );
                // The list of packages without a window comes from the index that is there already.
                let got = got.and_then(|(apps, icons, _)| {
                    Ok((apps, icons, s.fetch_tools(super::tools::MAX_TOOLS)?))
                });
                if got.is_ok() {
                    steps.finish(step::ICONS);
                }
                power_off(&mut s);
                got
            })();
            end_builder(vm, POWER_OFF);
            out
        })();
        // A failure doesn't matter, because everything on this disk is thrown away.
        let _ = server.finish();
        // A VM that fell silent gets an error of its own, which the screen has words for.
        result.map_err(|e| match e {
            EngineError::Io(io) if was_silent(&io) => {
                EngineError::CatalogSilent(SILENCE.as_secs() / 60)
            }
            e => e,
        })
    }
}

/// Returns the entries sorted by name, without repeated ones.
fn in_order(mut entries: Vec<CatalogEntry>) -> Vec<CatalogEntry> {
    entries.sort_by_cached_key(|e| (e.name.to_lowercase(), e.id.clone()));
    entries.dedup_by(|a, b| a.id == b.id);
    entries
}

impl SpaceManager {
    /// Returns the file that holds the last fetched catalog. The file's name says that the names in
    /// it are in every language, so a list from an earlier version without them is not read but
    /// fetched again.
    fn catalog_file(&self) -> PathBuf {
        self.templates_dir()
            .join(format!("catalog-languages-{BASE}.json"))
    }

    /// Returns the repository's apps, as last fetched. Before the first fetch has ended, these are
    /// what it received so far.
    pub fn catalog(&self) -> Vec<CatalogEntry> {
        let stored: Option<Vec<CatalogEntry>> = fs::read(self.catalog_file())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        if let Some(c) = stored {
            return c;
        }
        // No catalog is stored yet, so give what the first fetch has received so far.
        in_order(self.catalog_fetch.lock().unwrap().entries.clone())
    }

    /// Returns when the catalog was last fetched (seconds since 1970).
    pub fn catalog_at(&self) -> Option<u64> {
        self.templates.catalog_at
    }

    /// Prepares a catalog fetch in its own small VM. Fails if one is running. It needs no template,
    /// so it never waits for a template's build, and no build waits for it.
    pub fn prepare_catalog_fetch(&mut self) -> Result<CatalogJob, EngineError> {
        self.require_terms()?;
        {
            let p = self.catalog_fetch.lock().unwrap();
            if p.running {
                return Err(EngineError::Building("the list of apps".into()));
            }
        }
        // The VM boots from the same signed files as every Space.
        self.verify_boot_files()?;
        let base = self.base_image()?;
        let dir = self.images_dir();
        fs::create_dir_all(&dir)?;
        // From here on a fetch counts as running, until its result is committed.
        let mut p = self.catalog_fetch.lock().unwrap();
        *p = CatalogProgress {
            running: true,
            ..Default::default()
        };
        // Everything the job needs, so that it can run without the manager.
        Ok(CatalogJob {
            hypervisor: self.hypervisor.clone(),
            kernel: self.base.kernel.clone(),
            initramfs: self.base.initramfs.clone(),
            base,
            top: dir.join("catalog.top"),
            nbd: self
                .run_dir
                .join(format!("{}-catalog.nbd", self.socket_tag())),
            progress: self.catalog_fetch.clone(),
            monitor: self.monitor.clone(),
            steps: crate::monitor::Steps::new(&[step::START, step::INDEX, step::LIST, step::ICONS]),
        })
    }

    /// Finishes a catalog fetch: a whole catalog replaces the last one, and a failed fetch leaves
    /// that as it was.
    pub fn commit_catalog(
        &mut self,
        result: Result<Catalog, EngineError>,
    ) -> Result<(), EngineError> {
        let out = match result {
            Ok((catalog, icons, tools)) => self
                .store_catalog(catalog, &icons)
                .and_then(|()| self.store_tools(tools)),
            Err(e) => Err(e),
        };
        *self.catalog_fetch.lock().unwrap() = CatalogProgress::default();
        out
    }

    /// Stores a fetched catalog and its icons, and records when that was.
    fn store_catalog(
        &mut self,
        catalog: Vec<CatalogEntry>,
        icons: &[AppIcon],
    ) -> Result<(), EngineError> {
        let catalog = in_order(catalog);
        let dir = self.templates_dir();
        fs::create_dir_all(&dir)?;
        let tmp = dir.join("catalog.json.tmp");
        fs::write(&tmp, serde_json::to_vec(&catalog)?)?;
        fs::rename(tmp, self.catalog_file())?;
        self.write_icons(icons)?;
        self.templates.catalog_at = Some(crate::now());
        self.save_templates()
    }

    /// Returns whether a catalog fetch is running, and how much it has received.
    pub fn catalog_status(&self) -> CatalogStatus {
        let p = self.catalog_fetch.lock().unwrap();
        CatalogStatus {
            fetching: p.running,
            entries: p.entries.len(),
            icons: p.icons.len(),
        }
    }

    /// Checks whether the catalog should be fetched: there is none yet, or it is older than
    /// `max_age` seconds.
    pub fn catalog_due(&self, max_age: u64) -> bool {
        !self.catalog_fetch.lock().unwrap().running
            && (!self.catalog_file().exists()
                || !self.has_tools()
                || self
                    .templates
                    .catalog_at
                    .is_none_or(|at| crate::now().saturating_sub(at) > max_age))
    }

    /// Returns the folder with the catalog's icons, one file each.
    fn icons_dir(&self) -> PathBuf {
        self.templates_dir().join(format!("icons-{BASE}"))
    }

    /// Stores the catalog's icons, replacing those of the last fetch as one set: they are written
    /// to a new folder, which is then swapped in. Each app id has one file of 64×64 RGBA pixels.
    fn write_icons(&self, icons: &[AppIcon]) -> Result<(), EngineError> {
        let dir = self.icons_dir();
        let tmp = dir.with_extension("tmp");
        let old = dir.with_extension("old");
        // A fetch that was cut short may have left this folder. If it can't be removed, its files
        // are written over, or the next step fails.
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp)?;
        for i in icons {
            // Checked again here, because these bytes come from the guest.
            if i.ok() {
                fs::write(tmp.join(format!("{}.rgba", i.id)), &i.rgba)?;
            }
        }
        let _ = fs::remove_dir_all(&old);
        if dir.exists() {
            fs::rename(&dir, &old)?;
        }
        fs::rename(&tmp, &dir)?;
        // Nothing reads the old icons any more. If they can't be removed, the next fetch tries
        // again.
        let _ = fs::remove_dir_all(&old);
        Ok(())
    }

    /// Returns an app's icon from the last catalog fetch: exactly 64×64 RGBA pixels, or none.
    pub fn icon(&self, app: &str) -> Option<Vec<u8>> {
        if !sealedoff_protocol::app_id_ok(app) {
            return None;
        }
        fs::read(self.icons_dir().join(format!("{app}.rgba")))
            .ok()
            .or_else(|| self.catalog_fetch.lock().unwrap().icons.get(app).cloned())
            .filter(|b| b.len() == sealedoff_protocol::ICON_BYTES)
    }

    /// Returns the package that provides `app` in template `id`: looked up in the template's apps,
    /// then in the catalog.
    pub fn package_of(&self, id: &str, app: &str) -> Option<String> {
        if let Some(tool) = super::tools::tool_of(app) {
            return Some(tool.to_string());
        }
        self.template_apps(id)
            .into_iter()
            .find(|a| a.id == app)
            .map(|a| a.package)
            .or_else(|| {
                self.catalog()
                    .into_iter()
                    .find(|e| e.id == app)
                    .map(|e| e.package)
            })
            // A kit can be asked for by the id of its entry before any catalog lists it.
            .or_else(|| {
                let kit = app.strip_prefix(&kits::entry_id(""))?;
                kits::get(kit).map(|k| kits::entry_package(k.id))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::templates::BuildRequest;
    use crate::testkit::manager;

    /// Only one catalog fetch runs at a time. Until the first one has ended, the screen sees what
    /// it has received, and a failed fetch keeps the last catalog.
    #[test]
    fn a_catalog_fetch_runs_alone_and_shows_what_it_has_so_far() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        assert!(m.catalog_due(86_400), "no catalog yet");
        let _job = m.prepare_catalog_fetch().unwrap();
        assert!(matches!(
            m.prepare_catalog_fetch(),
            Err(EngineError::Building(_))
        ));
        assert!(!m.catalog_due(0), "never two at once");
        // A template build can be prepared while the catalog is fetched.
        assert!(m.prepare_build("empty", BuildRequest::default()).is_ok());
        let entry = |id: &str, name: &str| CatalogEntry {
            id: id.into(),
            name: name.into(),
            summary: String::new(),
            package: id.into(),
            categories: vec![],
            translated: vec![],
        };
        m.catalog_fetch
            .lock()
            .unwrap()
            .entries
            .extend([entry("vlc", "VLC"), entry("gimp", "GIMP")]);
        m.catalog_fetch
            .lock()
            .unwrap()
            .icons
            .insert("gimp".into(), vec![3; sealedoff_protocol::ICON_BYTES]);
        assert_eq!(
            m.catalog_status(),
            CatalogStatus {
                fetching: true,
                entries: 2,
                icons: 1
            }
        );
        let names: Vec<String> = m.catalog().into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["GIMP", "VLC"]);
        assert!(m.icon("gimp").is_some(), "icons show as they arrive");
        m.commit_catalog(Err(EngineError::Build("no network".into())))
            .ok();
        assert_eq!(m.catalog_status(), CatalogStatus::default());
        assert!(m.catalog().is_empty() && m.catalog_due(86_400));
    }

    /// A catalog fetch replaces the whole set of icons. Only icons of exactly 64×64 pixels are kept
    /// and served, and an app id is never used as a path.
    #[test]
    fn catalog_icons_replace_the_last_set_and_are_served_as_pixels() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        // Fetches a catalog of two apps with the icons given.
        let entry = |id: &str| CatalogEntry {
            id: id.into(),
            name: id.into(),
            summary: String::new(),
            package: id.into(),
            categories: vec![],
            translated: vec![],
        };
        let px = |v: u8| vec![v; sealedoff_protocol::ICON_BYTES];
        let fetch = |m: &mut SpaceManager, icons: Vec<AppIcon>| {
            m.commit_catalog(Ok((vec![entry("gimp"), entry("firefox")], icons, vec![])))
                .unwrap();
        };
        // One good icon, and one of the wrong size.
        fetch(
            &mut m,
            vec![
                AppIcon {
                    id: "firefox".into(),
                    rgba: px(7),
                },
                AppIcon {
                    id: "gimp".into(),
                    rgba: vec![1, 2, 3],
                },
            ],
        );
        assert_eq!(m.icon("firefox"), Some(px(7)));
        let ids: Vec<String> = m.catalog().into_iter().map(|e| e.id).collect();
        assert_eq!(ids, ["firefox", "gimp"], "sorted by name");
        assert!(m.catalog_at().is_some() && !m.catalog_due(3600));
        assert_eq!(m.icon("gimp"), None, "a wrong size is never written");
        // An id that is a path, and one that isn't in the catalog, give nothing.
        assert_eq!(m.icon("../templates"), None);
        assert_eq!(m.icon("thunderbird"), None);
        fetch(
            &mut m,
            vec![AppIcon {
                id: "gimp".into(),
                rgba: px(9),
            }],
        );
        assert_eq!(m.icon("firefox"), None, "the old set is gone");
        assert_eq!(m.icon("gimp"), Some(px(9)));
    }
}
