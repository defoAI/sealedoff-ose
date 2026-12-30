// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Measures what every running virtual machine uses, once a second.
//!
//! Every running Space, appliance, template build and catalog download registers here while it
//! runs. The numbers are measured on the Mac, from the VM's processes and from the engine's own
//! counters, because a guest could lie. Only two things come from inside: how far a build's step
//! is, which moves a progress bar, and how much memory a Space says its programs use.
//!
//! How it works:
//! 1. [`Monitor::watch`] registers a VM and returns a guard; dropping the guard removes the VM.
//! 2. The app calls [`Monitor::sample`] once a second. It reads the counters and adds a [`Sample`]
//!    to the last minute, which is kept in memory only.
//! 3. [`Monitor::snapshot`] returns everything for the page *What's running*.
//!
//! [`Steps`] is the list of steps of a build or download. The job moves them on, and the screen
//! reads them.
//!
//! Where it fits:
//! - `start.rs`, `macs.rs`, `appliances/chain.rs` and the template builder register their VMs.
//! - `jobs/control.rs` uses [`Steps::moved`] to notice a build that hangs.
//! - The counters come from `disk.rs` and `crates/netbroker`; process usage is read in
//!   `crates/hypervisor`.

use crate::disk::DiskCounters;
use sealedoff_netbroker::Counters as NetCounters;
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// How many samples are kept for each VM: one a second for a minute.
pub const HISTORY: usize = 60;

/// What a VM runs for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Space,
    Build,
    Catalog,
    /// An appliance of a Space. `subject` is then the Space's id.
    Appliance,
}

/// How far a step of a build has come. The checks of a Space's network have their own type,
/// [`crate::appliances::CheckStep`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StepState {
    Waiting,
    Running,
    Done,
}

/// One step of a build or a catalog fetch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Step {
    /// The name by which the app's strings know it (`step.<key>`): start, index, packages, upgrade,
    /// apps, seal, list, icons.
    pub key: &'static str,
    pub state: StepState,
    /// Seconds since 1970 when it started and ended.
    pub started: Option<u64>,
    pub ended: Option<u64>,
    /// How far it has come: the package manager's own count for packages, bytes for seal, and what
    /// has been received for list and icons.
    pub done: u64,
    pub total: u64,
    /// How many seconds are left, judged by its speed so far. `None` until that can be told.
    pub eta: Option<u64>,
}

/// Returns how many seconds are left of a step that is `elapsed` seconds in and has done `done` of
/// `total`, if it goes on at the same rate. `None` before 3 seconds and 2 % have passed, so that a
/// slow start does not promise hours.
pub fn eta(elapsed: f64, done: u64, total: u64) -> Option<u64> {
    if total == 0 || done == 0 || done >= total || elapsed < 3.0 || done * 50 < total {
        return None;
    }
    let rate = done as f64 / elapsed;
    Some(((total - done) as f64 / rate).ceil() as u64)
}

/// The steps of one job, shared between the job, which moves them on, and the monitor.
#[derive(Debug)]
pub struct Steps {
    steps: Mutex<Vec<Step>>,
    /// When each step began, to tell how long the running one has left.
    began: Mutex<std::collections::HashMap<&'static str, Instant>>,
    /// When any of them last moved.
    moved: Mutex<Instant>,
}

impl Steps {
    /// Makes a list of these steps, none of them begun.
    pub fn new(keys: &[&'static str]) -> Arc<Steps> {
        Arc::new(Steps {
            steps: Mutex::new(
                keys.iter()
                    .map(|k| Step {
                        key: k,
                        state: StepState::Waiting,
                        started: None,
                        ended: None,
                        done: 0,
                        total: 0,
                        eta: None,
                    })
                    .collect(),
            ),
            began: Mutex::default(),
            moved: Mutex::new(Instant::now()),
        })
    }

    /// Writes to the development log how long a finished step took.
    fn said_done(&self, s: &Step) {
        if let Some(at) = self.began.lock().unwrap().get(s.key) {
            let took = sealedoff_devlog::ms(at.elapsed());
            sealedoff_devlog::event!(Info, "build", "-", "{}: done took={took}", s.key);
        }
    }

    /// Returns when a step last began, ended or got further.
    pub fn moved(&self) -> Instant {
        *self.moved.lock().unwrap()
    }

    /// Makes it look as if nothing had moved for `by`. For tests.
    #[cfg(test)]
    pub(crate) fn moved_back(&self, by: std::time::Duration) {
        *self.moved.lock().unwrap() = Instant::now().checked_sub(by).unwrap();
    }

    /// Records that something has moved now.
    fn move_now(&self) {
        *self.moved.lock().unwrap() = Instant::now();
    }

    /// Returns the step that is running now.
    pub fn running(&self) -> Option<&'static str> {
        let v = self.steps.lock().unwrap();
        v.iter()
            .find(|s| s.state == StepState::Running)
            .map(|s| s.key)
    }

    /// Begins step `key`, and counts every step before it as done.
    pub fn begin(&self, key: &str) {
        let now = crate::now();
        let mut v = self.steps.lock().unwrap();
        let Some(i) = v.iter().position(|s| s.key == key) else {
            return;
        };
        for s in v.iter_mut().take(i) {
            if s.state != StepState::Done {
                self.said_done(s);
                s.state = StepState::Done;
                s.started.get_or_insert(now);
                s.ended = Some(now);
            }
        }
        if v[i].state == StepState::Waiting {
            v[i].state = StepState::Running;
            v[i].started = Some(now);
            self.began.lock().unwrap().insert(v[i].key, Instant::now());
            sealedoff_devlog::event!(Info, "build", "-", "{}: begins", v[i].key);
            self.move_now();
        }
    }

    /// Sets how far step `key` has come. The step begins if it has not yet.
    pub fn progress(&self, key: &str, done: u64, total: u64) {
        self.begin(key);
        let mut v = self.steps.lock().unwrap();
        if let Some(s) = v.iter_mut().find(|s| s.key == key) {
            if (s.done, s.total) != (done, total) {
                self.move_now();
            }
            s.done = done;
            s.total = total;
        }
    }

    /// Counts step `key` as done, and every step before it.
    pub fn finish(&self, key: &str) {
        self.begin(key);
        let mut v = self.steps.lock().unwrap();
        if let Some(s) = v.iter_mut().find(|s| s.key == key) {
            if s.state != StepState::Done {
                self.said_done(s);
            }
            s.state = StepState::Done;
            s.ended = Some(crate::now());
            self.move_now();
        }
    }

    /// Returns the steps as they are now, with the time that the running one has left.
    pub fn list(&self) -> Vec<Step> {
        let started = self.began.lock().unwrap().clone();
        let mut v = self.steps.lock().unwrap().clone();
        for s in v.iter_mut() {
            if s.state == StepState::Running {
                if let Some(at) = started.get(s.key) {
                    s.eta = eta(at.elapsed().as_secs_f64(), s.done, s.total);
                }
            }
        }
        v
    }
}

/// A running VM, as it is registered in the monitor.
pub struct Watch {
    pub kind: Kind,
    /// The Space's id, or the template a build changes.
    pub subject: String,
    /// The VMM process. `None` for a backend without one, such as the tests' fake.
    pub pid: Option<u32>,
    /// The operating system's own process that runs the guest, if there is one. On a Mac, nearly
    /// all of a VM's processor time and memory is counted there.
    pub worker: Option<u32>,
    pub cpus: u32,
    pub memory_mb: u64,
    pub disks: Vec<Arc<DiskCounters>>,
    pub net: Option<Arc<NetCounters>>,
    pub steps: Option<Arc<Steps>>,
}

/// What one VM used in one second.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Default)]
pub struct Sample {
    /// The share of all the Mac's processors, from 0 to 100.
    pub cpu: f32,
    /// How many bytes of memory its processes take.
    pub memory: u64,
    /// What it received and sent over the network and read and wrote on its disks, in bytes per
    /// second.
    pub down: u64,
    pub up: u64,
    pub read: u64,
    pub write: u64,
}

/// The counters at the last sample, to turn totals into rates.
#[derive(Clone, Copy)]
struct Last {
    at: Instant,
    /// The processor time used so far, in nanoseconds, if it could be read.
    cpu_ns: Option<u64>,
    down: u64,
    up: u64,
    read: u64,
    write: u64,
}

/// One VM in the monitor.
struct Entry {
    watch: Watch,
    started: u64,
    /// The counters at the last sample. `None` before the first one.
    last: Option<Last>,
    history: VecDeque<Sample>,
    /// How many samples were taken. Every [`SAID_EVERY`] of them, the development log gets a line.
    taken: u64,
    /// What the Space reported: the memory it is limited to, in MB, and what its programs use, in
    /// bytes.
    said: Option<(u64, u64)>,
}

/// How many samples (seconds) one line of the development log sums up.
const SAID_EVERY: u64 = 30;

impl Entry {
    /// Writes to the development log what the VM used lately, on average. The line has only
    /// numbers.
    fn say(&mut self) {
        self.taken += 1;
        if !self.taken.is_multiple_of(SAID_EVERY) {
            return;
        }
        let of = self.history.len().min(SAID_EVERY as usize).max(1);
        let lately = || self.history.iter().rev().take(of);
        let mean = |f: fn(&Sample) -> u64| lately().map(f).sum::<u64>() / of as u64 / 1024;
        let cpu = lately().map(|s| s.cpu).sum::<f32>() / of as f32;
        let most = lately().map(|s| s.cpu).fold(0.0, f32::max);
        let memory = self.history.back().map_or(0, |s| s.memory >> 20);
        let subject = match self.watch.subject.as_str() {
            "" => "-",
            s => s,
        };
        sealedoff_devlog::event!(
            Info,
            "usage",
            subject,
            "cpu={cpu:.1}% most={most:.1}% memory={memory}MB down={}KB/s up={}KB/s read={}KB/s write={}KB/s",
            mean(|s| s.down),
            mean(|s| s.up),
            mean(|s| s.read),
            mean(|s| s.write)
        );
    }
}

/// One VM as the screen gets it.
#[derive(Debug, Clone, Serialize)]
pub struct Watched {
    pub key: String,
    pub kind: Kind,
    pub subject: String,
    pub pid: Option<u32>,
    pub cpus: u32,
    pub memory_mb: u64,
    /// How many bytes of `memory_mb` a Space says its programs use. The memory in `history` is what
    /// the whole VM takes on this computer.
    pub used: Option<u64>,
    /// When it started, in seconds since 1970.
    pub started: u64,
    /// The last minute, oldest first.
    pub history: Vec<Sample>,
    /// The connections that are open, how many were refused so far, and the names refused last.
    pub connections: u64,
    pub refused: u64,
    pub recent_refused: Vec<String>,
    /// How many bytes it has read and written since it started.
    pub read_total: u64,
    pub write_total: u64,
    pub steps: Vec<Step>,
}

/// Every VM that runs, with its last minute.
pub struct Monitor {
    entries: Mutex<BTreeMap<String, Entry>>,
    /// How many processors the Mac has. Processor use is given as a share of all of them.
    cores: u32,
}

/// Removes its VM from the monitor when it is dropped.
pub struct WatchGuard {
    monitor: Arc<Monitor>,
    key: String,
}

impl Drop for WatchGuard {
    fn drop(&mut self) {
        self.monitor.entries.lock().unwrap().remove(&self.key);
    }
}

impl Monitor {
    /// Makes a monitor that watches nothing yet.
    pub fn new() -> Arc<Monitor> {
        Arc::new(Monitor {
            entries: Mutex::default(),
            cores: sealedoff_hypervisor::usage::cores().max(1),
        })
    }

    /// Registers a VM under `key` until the returned guard is dropped.
    pub fn watch(self: &Arc<Self>, key: impl Into<String>, watch: Watch) -> WatchGuard {
        let key = key.into();
        self.entries.lock().unwrap().insert(
            key.clone(),
            Entry {
                watch,
                started: crate::now(),
                last: None,
                history: VecDeque::with_capacity(HISTORY),
                taken: 0,
                said: None,
            },
        );
        WatchGuard {
            monitor: self.clone(),
            key,
        }
    }

    /// Records what the VM under `key` reports about its memory: its programs may use `size_mb` and
    /// use `used_mb`. This comes from inside the VM and is only shown.
    pub fn memory(&self, key: &str, size_mb: u64, used_mb: u64) {
        if let Some(e) = self.entries.lock().unwrap().get_mut(key) {
            e.said = Some((size_mb, used_mb.min(size_mb) << 20));
        }
    }

    /// Reads the counters of every VM and adds a sample to its history.
    pub fn sample(&self) {
        let now = Instant::now();
        let mut entries = self.entries.lock().unwrap();
        for e in entries.values_mut() {
            // Add up what the VM's processes and links have used since they began.
            let usage = [e.watch.pid, e.watch.worker]
                .into_iter()
                .flatten()
                .filter_map(sealedoff_hypervisor::usage::process_usage)
                .reduce(|a, b| sealedoff_hypervisor::ProcessUsage {
                    cpu_ns: a.cpu_ns + b.cpu_ns,
                    resident: a.resident + b.resident,
                });
            let (down, up) = e
                .watch
                .net
                .as_ref()
                .map(|n| (n.down.load(Relaxed), n.up.load(Relaxed)))
                .unwrap_or((0, 0));
            let read = e.watch.disks.iter().map(|d| d.read.load(Relaxed)).sum();
            let write = e.watch.disks.iter().map(|d| d.written.load(Relaxed)).sum();
            let cur = Last {
                at: now,
                cpu_ns: usage.map(|u| u.cpu_ns),
                down,
                up,
                read,
                write,
            };
            // Turn the difference to the last sample into rates.
            if let Some(prev) = e.last {
                let secs = now.duration_since(prev.at).as_secs_f64().max(0.001);
                let rate = |a: u64, b: u64| (a.saturating_sub(b) as f64 / secs) as u64;
                let cpu = match (cur.cpu_ns, prev.cpu_ns) {
                    (Some(a), Some(b)) => {
                        (a.saturating_sub(b) as f64 / 1e9 / secs / self.cores as f64 * 100.0)
                            .clamp(0.0, 100.0) as f32
                    }
                    _ => 0.0,
                };
                if e.history.len() == HISTORY {
                    e.history.pop_front();
                }
                e.history.push_back(Sample {
                    cpu,
                    memory: usage.map(|u| u.resident).unwrap_or(0),
                    down: rate(cur.down, prev.down),
                    up: rate(cur.up, prev.up),
                    read: rate(cur.read, prev.read),
                    write: rate(cur.write, prev.write),
                });
                if sealedoff_devlog::ON {
                    e.say();
                }
            }
            e.last = Some(cur);
        }
    }

    /// Returns every VM that is running, with its last minute.
    pub fn snapshot(&self) -> Vec<Watched> {
        let entries = self.entries.lock().unwrap();
        entries
            .iter()
            .map(|(key, e)| {
                let w = &e.watch;
                Watched {
                    key: key.clone(),
                    kind: w.kind,
                    subject: w.subject.clone(),
                    pid: w.pid,
                    cpus: w.cpus,
                    memory_mb: e.said.map_or(w.memory_mb, |s| s.0),
                    used: e.said.map(|s| s.1),
                    started: e.started,
                    history: e.history.iter().copied().collect(),
                    connections: w.net.as_ref().map(|n| n.open.load(Relaxed)).unwrap_or(0),
                    refused: w.net.as_ref().map(|n| n.refused.load(Relaxed)).unwrap_or(0),
                    recent_refused: w
                        .net
                        .as_ref()
                        .map(|n| n.recent_refused.lock().unwrap().iter().cloned().collect())
                        .unwrap_or_default(),
                    read_total: e.last.map(|l| l.read).unwrap_or(0),
                    write_total: e.last.map(|l| l.write).unwrap_or(0),
                    steps: w.steps.as_ref().map(|s| s.list()).unwrap_or_default(),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_watched_vm_gets_a_minute_of_samples_and_leaves_when_it_stops() {
        let m = Monitor::new();
        let disk = Arc::new(DiskCounters::default());
        let net = Arc::new(NetCounters::default());
        let guard = m.watch(
            "space:work",
            Watch {
                kind: Kind::Space,
                subject: "work".into(),
                // The process of this test stands in for a VMM.
                pid: Some(std::process::id()),
                worker: None,
                cpus: 4,
                memory_mb: 4096,
                disks: vec![disk.clone()],
                net: Some(net.clone()),
                steps: None,
            },
        );
        m.sample();
        assert!(
            m.snapshot()[0].history.is_empty(),
            "rates need two readings"
        );
        disk.read.fetch_add(4096, Relaxed);
        net.down.fetch_add(1000, Relaxed);
        net.open.store(3, Relaxed);
        std::thread::sleep(std::time::Duration::from_millis(50));
        m.sample();
        let s = &m.snapshot()[0];
        assert_eq!(
            (s.key.as_str(), s.kind, s.cpus),
            ("space:work", Kind::Space, 4)
        );
        let h = s.history[0];
        assert!(h.read > 4096, "4096 bytes in about 50 ms: {h:?}");
        assert!(h.down > 1000, "{h:?}");
        assert!(h.memory > 1 << 20, "{h:?}");
        assert!((0.0..=100.0).contains(&h.cpu));
        assert_eq!((s.connections, s.read_total), (3, 4096));
        for _ in 0..(HISTORY + 5) {
            m.sample();
        }
        assert_eq!(
            m.snapshot()[0].history.len(),
            HISTORY,
            "one minute, no more"
        );
        drop(guard);
        assert!(m.snapshot().is_empty());
    }

    #[test]
    fn steps_run_in_order_and_carry_progress() {
        let s = Steps::new(&["start", "index", "packages", "apps", "seal"]);
        s.begin("start");
        s.progress("packages", 3, 23);
        let l = s.list();
        assert_eq!(
            l.iter().map(|x| x.state).collect::<Vec<_>>(),
            [
                StepState::Done,
                StepState::Done,
                StepState::Running,
                StepState::Waiting,
                StepState::Waiting
            ],
            "reaching packages means start and index are done"
        );
        assert_eq!((l[2].done, l[2].total), (3, 23));
        s.finish("seal");
        assert!(s.list().iter().all(|x| x.state == StepState::Done));
        s.begin("nope");
    }

    #[test]
    fn time_left_comes_from_the_rate_so_far_once_it_can_tell() {
        assert_eq!(
            eta(10.0, 25, 100),
            Some(30),
            "a quarter in 10 s: 30 s to go"
        );
        assert_eq!(eta(60.0, 81, 214), Some(99));
        assert_eq!(eta(2.0, 50, 100), None, "too early to tell");
        assert_eq!(eta(30.0, 1, 214), None, "under 2% in");
        assert_eq!(eta(30.0, 0, 214), None);
        assert_eq!(eta(30.0, 214, 214), None, "done");
        assert_eq!(eta(30.0, 5, 0), None, "no total, no promise");
    }
}
