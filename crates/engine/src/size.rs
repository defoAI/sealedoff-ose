// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Decides how much memory and how many processors a Space has.
//!
//! Unless the user chose a size, it is *Automatic*: it follows from what the Space is for, which
//! kits it has and how much this computer has. The computer always keeps a share for itself.
//!
//! How it works:
//! 1. [`of`] gives a Space's size when it starts. Its VM is made with [`most`], about twice that;
//!    memory it never touches costs this computer nothing.
//! 2. The Space's agent holds the programs to the size, and reports how much memory is left.
//! 3. If a Space is short, [`Held::next`] decides whether it gets more at once, up to the most.
//! 4. If a program was closed for want of memory, *Automatic* starts the Space with more next time.
//!
//! What a Space says of its memory is only a hint, and its agent holds the programs only by good
//! will. The worst a lying Space can do is take the most, which is settled on the Mac's side before
//! it starts.
//!
//! Where it fits:
//! - `start.rs` asks for the size of a Space's VM. The Mac host session
//!   (`crates/desktop-macos/src/elsewhere.rs`) passes on what agents report and tells them what to
//!   hold.
//! - The app shows the sizes and changes them. A Mac Space's size is set in `macs.rs`.

use crate::kinds::Kind;
use crate::{EngineError, SpaceManager, SpaceRecord};
use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

/// A Space's size as its record keeps it; with nothing set it is *Automatic*.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    /// The number of processors, when the user chose it. `memory_mb` is the same for memory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpus: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_mb: Option<u64>,
    /// What *Automatic* learned that the Space needs, after it ran out with less.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub learned_mb: Option<u64>,
}

impl Size {
    /// Checks whether nothing was chosen and nothing learned.
    pub fn is_automatic(&self) -> bool {
        *self == Size::default()
    }
}

/// This computer: its memory and its cores.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Host {
    /// All of its memory, in MB.
    pub memory_mb: u64,
    /// The number of its processor cores.
    pub cores: u32,
}

impl Host {
    /// Returns the computer this program runs on.
    pub fn this() -> Host {
        use sealedoff_hypervisor::usage;
        Host {
            // A computer that can't say how much memory it has is taken for a small one.
            memory_mb: usage::host_memory().map_or(8 << 10, |b| b >> 20),
            cores: usage::cores().max(1),
        }
    }

    /// Returns the most memory one Space may have, in MB: a quarter of the computer's memory, and
    /// at least 4 GB, is kept back.
    pub fn most_mb(&self) -> u64 {
        let kept = (self.memory_mb / 4).max(4 << 10);
        whole_gb(self.memory_mb.saturating_sub(kept)).max(LEAST_MB)
    }

    /// Returns how much of `free_mb`, the computer's free memory now, a Space may be given: the
    /// computer keeps an eighth of all its memory free for itself.
    fn spare_mb(&self, free_mb: u64) -> u64 {
        free_mb.saturating_sub(self.memory_mb / 8)
    }
}

/// Returns `mb` rounded down to a whole gigabyte, since sizes are shown in those.
fn whole_gb(mb: u64) -> u64 {
    mb >> 10 << 10
}

/// The least memory a Space can be set to.
pub const LEAST_MB: u64 = 2 << 10;

/// How much a Space needs, by what it is for and what is in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Need {
    /// For one thing at a time.
    Small,
    /// For a browser with many pages, and for documents.
    Everyday,
    /// For compilers, language servers and assistants.
    Building,
}

/// Returns what a Space of `kind` with these kits needs.
pub fn need(kind: Kind, kits: &[String]) -> Need {
    let kind = match kind {
        Kind::Money | Kind::Incognito | Kind::Vault | Kind::Other => Need::Small,
        Kind::Work | Kind::Personal | Kind::Social => Need::Everyday,
        Kind::Coding | Kind::Mac => Need::Building,
    };
    let builds = kits
        .iter()
        .filter_map(|k| crate::kits::get(k))
        .any(|k| k.builds);
    if builds {
        Need::Building
    } else {
        kind
    }
}

/// Returns what *Automatic* gives for this need on this computer: (processors, memory in MB).
pub fn automatic(need: Need, host: Host) -> (u32, u64) {
    // Each row of memory sizes below has a column for a computer of up to each of these sizes, in
    // GB, and one more for larger ones. A computer sold with 16 GB may say it has a little more or
    // less, so each column ends a gigabyte before its nominal size.
    const UP_TO_GB: [u64; 4] = [16 - 1, 24 - 1, 32 - 1, 64 - 1];
    let gb = |row: [u64; UP_TO_GB.len() + 1]| {
        let column = UP_TO_GB.iter().filter(|g| host.memory_mb > **g << 10);
        row[column.count()] << 10
    };
    let (cpus, memory) = match need {
        Need::Small => (2, gb([2, 2, 2, 2, 3])),
        Need::Everyday => (4, gb([3, 4, 5, 6, 8])),
        Need::Building => (
            // All cores but two, and no more than a build makes use of.
            host.cores.saturating_sub(2).clamp(2, 8),
            gb([4, 6, 8, 12, 16]),
        ),
    };
    (cpus.min(host.cores), memory.min(host.most_mb()))
}

/// Returns what Space `r` gets when it starts on this computer: (processors, memory in MB).
pub fn of(r: &SpaceRecord, host: Host) -> (u32, u64) {
    let (cpus, memory) = automatic(need(r.kind, &r.kits), host);
    // However much a Space made *Automatic* learn, it never gets more than twice the usual start.
    let learned = r.size.learned_mb.unwrap_or(0).min(memory * 2);
    (
        r.size.cpus.unwrap_or(cpus).clamp(1, host.cores),
        r.size
            .memory_mb
            .unwrap_or(memory.max(learned))
            .clamp(LEAST_MB, host.most_mb()),
    )
}

/// Returns the most memory its VM is made with: twice the Space's size, within what one Space may
/// have. It is not more, because a guest sets aside part of all the memory it might ever get for
/// its own tables.
pub fn most(size_mb: u64, host: Host) -> u64 {
    (size_mb * 2).min(host.most_mb()).max(size_mb)
}

/// Returns the memory sizes offered on this computer, in MB.
pub fn memory_choices(host: Host) -> Vec<u64> {
    [2, 4, 6, 8, 12, 16, 24, 32, 48, 64, 96, 128]
        .into_iter()
        .map(|g| g << 10)
        .filter(|m| *m <= host.most_mb())
        .collect()
}

/// Returns the numbers of processors offered on this computer: those of the list that it exceeds,
/// and all it has.
pub fn cpu_choices(host: Host) -> Vec<u32> {
    let mut all: Vec<u32> = [1, 2, 4, 6, 8, 10, 12, 16, 24, 32]
        .into_iter()
        .filter(|c| *c < host.cores)
        .collect();
    all.push(host.cores);
    all
}

/// The memory and processors of a running Space.
#[derive(Debug, Clone)]
pub(crate) struct Held {
    /// The most memory it can be given, which its VM was made with.
    pub most_mb: u64,
    /// Its size, as chosen or by *Automatic*.
    pub size_mb: u64,
    /// What its agent holds its programs to now.
    pub now_mb: u64,
    /// Whether it may get more than its size without being asked: only while *Automatic*.
    pub grows: bool,
    /// The number of processors its VM was made with.
    pub cpus: u32,
    /// When `now_mb` was last changed.
    changed: Instant,
    /// How much it last said it uses, in MB. `None`: it never said, because its older template has
    /// an agent that can't be told a size either.
    used: Option<u64>,
}

/// The share of memory left, in percent, below which a Space is short.
const SHORT_PERCENT: u64 = 15;
/// The share of memory left, in percent, below which a Space has nearly nothing.
const NEARLY_OUT_PERCENT: u64 = 5;

/// Less extra memory than this is not worth giving, unless it is all that is missing.
const WORTH_GIVING_MB: u64 = 256;

/// How long to wait after giving more, until the guest's numbers show it.
const SETTLE: Duration = Duration::from_millis(700);

/// What to do for a Space after it reported how much memory it has left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Move {
    /// Leave the Space as it is.
    Stay,
    /// Hold it to this many MB from now on.
    To(u64),
    /// The Space is short, but already has the most it may have, or all that the user chose for it.
    Full,
    /// The Space is short, but this computer has no memory to spare.
    NoneToSpare,
}

impl Held {
    /// Returns the state of a Space that starts now, held to `start_mb`. `grows` says that its size
    /// is *Automatic*.
    pub fn new(cpus: u32, size_mb: u64, most_mb: u64, start_mb: u64, grows: bool) -> Held {
        Held {
            most_mb,
            size_mb,
            now_mb: start_mb,
            grows,
            cpus,
            changed: Instant::now(),
            used: None,
        }
    }

    /// Returns what to do for the Space after it reported `total` MB of memory with `left` of it
    /// left. `free_mb` is the free memory of this computer.
    pub fn next(
        &mut self,
        now: Instant,
        total: u64,
        left: u64,
        free_mb: Option<u64>,
        host: Host,
    ) -> Move {
        let left = left.min(total);
        self.used = Some(total - left);
        // Enough is left, or the last change can't show in the report yet.
        if left * 100 >= total * SHORT_PERCENT {
            return Move::Stay;
        }
        if now.duration_since(self.changed) < SETTLE {
            return Move::Stay;
        }
        // Only an *Automatic* Space may get more than its size.
        let up_to = if self.grows {
            self.most_mb
        } else {
            self.size_mb.min(self.most_mb)
        };
        if self.now_mb >= up_to {
            return Move::Full;
        }
        // Give half as much again. A Space that has nearly nothing left gets all it may have,
        // because a program can take a gigabyte in a second.
        let to = if left * 100 < total * NEARLY_OUT_PERCENT {
            up_to
        } else {
            (self.now_mb + self.now_mb / 2).min(up_to)
        };
        // A computer that can't say how much is free is taken to have enough.
        let spare = free_mb.map_or(u64::MAX, |f| host.spare_mb(f));
        let to = to.min(self.now_mb.saturating_add(spare));
        if to < self.now_mb + WORTH_GIVING_MB && to < up_to {
            return Move::NoneToSpare;
        }
        Move::To(to)
    }
}

/// What a Space's owner is told about its memory, until they dismiss it or the Space stops.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Trouble {
    /// The name of the program that was closed, empty when it isn't known. `None`: nothing was
    /// closed and the Space is only slow.
    pub closed: Option<String>,
    /// Whether this computer had no memory to spare.
    pub none_to_spare: bool,
    /// The memory the Space will have from its next start, when *Automatic* already gives it more.
    pub next_mb: Option<u64>,
}

/// A Space's size, for the screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SizeView {
    /// The processors it gets when it starts, as the user or *Automatic* chose. `memory_mb` is the
    /// same for memory.
    pub cpus: u32,
    pub memory_mb: u64,
    /// Whether the user chose the processors, and below whether the user chose the memory.
    pub cpus_chosen: bool,
    pub memory_chosen: bool,
    /// What *Automatic* would give it.
    pub automatic_cpus: u32,
    /// The memory *Automatic* would give it, in MB.
    pub automatic_mb: u64,
    /// What the running Space's agent holds its programs to now; `None` when it isn't running.
    pub now_mb: Option<u64>,
    /// Whether it runs with another size now, and gets this one at its next start.
    pub waits: bool,
    /// What the user is to be told about the Space's memory, if anything.
    pub trouble: Option<Trouble>,
}

impl SpaceManager {
    /// Uses `host` in place of this computer, for tests.
    #[cfg(any(test, feature = "dev-keys"))]
    pub fn set_host(&mut self, host: Host) {
        self.host = host;
    }

    /// Returns the computer that sizes are worked out for.
    pub fn host(&self) -> Host {
        self.host
    }

    /// Returns what Space `id` gets when it starts: (processors, memory in MB).
    pub fn size_of(&self, id: &str) -> Result<(u32, u64), EngineError> {
        Ok(of(self.record(id)?, self.host))
    }

    /// Returns Space `id`'s size, for the screen; `None` for a Mac Space, whose size is chosen
    /// elsewhere.
    pub fn size_view(&self, id: &str) -> Option<SizeView> {
        let r = self.space(id).filter(|r| !r.is_mac())?;
        let (cpus, memory_mb) = of(r, self.host);
        // Work out what *Automatic* would give, as if nothing had been chosen.
        let plain = SpaceRecord {
            size: Size {
                learned_mb: r.size.learned_mb,
                ..Size::default()
            },
            ..r.clone()
        };
        let (automatic_cpus, automatic_mb) = of(&plain, self.host);
        let held = self.running.get(id).and_then(|x| x.held.as_ref());
        Some(SizeView {
            cpus,
            memory_mb,
            cpus_chosen: r.size.cpus.is_some(),
            memory_chosen: r.size.memory_mb.is_some(),
            automatic_cpus,
            automatic_mb,
            now_mb: held.map(|h| h.now_mb),
            waits: self.size_waits(id),
            trouble: self.memory_trouble.get(id).cloned(),
        })
    }

    /// Checks whether Space `id` runs with a size other than the one it gets at its next start.
    pub(crate) fn size_waits(&self, id: &str) -> bool {
        let (Some(r), Some(h)) = (
            self.space(id),
            self.running.get(id).and_then(|x| x.held.as_ref()),
        ) else {
            return false;
        };
        let (cpus, memory) = of(r, self.host);
        cpus != h.cpus || memory != h.size_mb
    }

    /// Chooses Space `id`'s processors, or none for *Automatic*. This takes effect at its next
    /// start.
    pub fn set_cpus(&mut self, id: &str, cpus: Option<u32>) -> Result<(), EngineError> {
        let name = self.linux_space(id)?;
        if cpus.is_some_and(|c| c == 0 || c > self.host.cores) {
            return Err(EngineError::SizeNotHere(name));
        }
        let r = self.spaces.get_mut(id).expect("recorded");
        let before = r.clone();
        r.size.cpus = cpus;
        self.save_change(id, before)
    }

    /// Chooses Space `id`'s memory, or none for *Automatic*. A running Space gets it at once as far
    /// as its VM allows, but never less than its programs use now; the rest comes at its next
    /// start. Afterwards `hold` says what the agent must be told.
    pub fn set_memory(&mut self, id: &str, memory_mb: Option<u64>) -> Result<(), EngineError> {
        let name = self.linux_space(id)?;
        if memory_mb.is_some_and(|m| m % 1024 != 0 || m < LEAST_MB || m > self.host.most_mb()) {
            return Err(EngineError::SizeNotHere(name));
        }
        let r = self.spaces.get_mut(id).expect("recorded");
        let before = r.clone();
        r.size.memory_mb = memory_mb;
        let (_, want) = of(r, self.host);
        self.save_change(id, before)?;
        self.memory_trouble.remove(id);
        let Some(h) = self.running.get_mut(id).and_then(|x| x.held.as_mut()) else {
            return Ok(());
        };
        // An agent that never reported its memory can't be told a size either, so all of the change
        // waits for the next start.
        let Some(used) = h.used else {
            return Ok(());
        };
        // Hold the programs to the new size, with some room above what they use now.
        h.grows = memory_mb.is_none();
        h.changed = Instant::now();
        h.now_mb = want.max(used + used / 4).min(h.most_mb);
        if want <= h.most_mb {
            h.size_mb = want;
        }
        Ok(())
    }

    /// Returns the memory that Space `id`'s agent must hold its programs to now, in MB. `None`
    /// while the agent has not reported its memory, since it may be too old to understand.
    pub fn hold(&self, id: &str) -> Option<u64> {
        let h = self.running.get(id)?.held.as_ref()?;
        h.used.map(|_| h.now_mb)
    }

    /// Gives the Space the next larger size, from now on (*Give it more*).
    pub fn give_more_memory(&mut self, id: &str) -> Result<(), EngineError> {
        let (_, size) = self.size_of(id)?;
        let now = self
            .running
            .get(id)
            .and_then(|x| x.held.as_ref())
            .map_or(size, |h| h.now_mb.max(size));
        let name = self.record(id)?.name.clone();
        let next = memory_choices(self.host)
            .into_iter()
            .find(|m| *m > now)
            .ok_or(EngineError::SizeNotHere(name))?;
        self.set_memory(id, Some(next))
    }

    /// Takes note that the user has read what the Space's page said about its memory.
    pub fn memory_read(&mut self, id: &str) {
        // If it happens again, it is news again.
        self.memory_told.remove(id);
        self.memory_trouble.remove(id);
    }

    /// Takes the report that Space `id` has `total` MB of memory with `left` left, and gives it
    /// more if it is short, within the most that was settled when it started. The caller then tells
    /// the agent what `hold` says.
    pub fn memory_said(&mut self, id: &str, total: u64, left: u64) {
        let (free, host) = ((self.free_memory)().map(|b| b >> 20), self.host);
        let Some(h) = self.running.get_mut(id).and_then(|x| x.held.as_mut()) else {
            return;
        };
        let none_to_spare = match h.next(Instant::now(), total, left, free, host) {
            Move::Stay => return,
            Move::To(mb) => {
                sealedoff_devlog::event!(Info, "memory", id, "from={}MB to={mb}MB", h.now_mb);
                h.now_mb = mb;
                h.changed = Instant::now();
                // The Space has what it needed, so its warning about being slow goes.
                if self
                    .memory_trouble
                    .get(id)
                    .is_some_and(|t| t.closed.is_none())
                {
                    self.memory_trouble.remove(id);
                }
                return;
            }
            // An *Automatic* Space at its most is not reported yet: it goes on, more slowly, by
            // compressing memory.
            Move::Full if h.grows => return,
            Move::Full => false,
            Move::NoneToSpare => true,
        };
        self.memory_trouble.entry(id.into()).or_insert(Trouble {
            closed: None,
            none_to_spare,
            next_mb: None,
        });
    }

    /// Takes the report that Space `id` ran out of memory and closed `program`. *Automatic* gives
    /// the Space more from its next start, but not one that forgets, because what is opened there
    /// comes from strangers.
    pub fn memory_closed(&mut self, id: &str, program: &str) {
        let host = self.host;
        let Some(h) = self.running.get(id).and_then(|x| x.held.as_ref()) else {
            return;
        };
        let (now, size, grows) = (h.now_mb, h.size_mb, h.grows);
        let at_most = now >= h.most_mb;
        let mut next_mb = None;
        if let Some(r) = self.spaces.get_mut(id) {
            if grows && !r.disposable && !r.throwaway {
                // Learn half as much again as it was held to, but only if that raises its next
                // size.
                let before = r.size;
                let (_, was) = of(r, host);
                r.size.learned_mb = Some(whole_gb(now + now / 2));
                let (_, next) = of(r, host);
                next_mb = Some(next).filter(|n| *n > size);
                if next > was {
                    crate::error::said(format_args!("{id}: its size was not kept"), self.save());
                } else {
                    r.size = before;
                }
            }
        }
        // The Space's page says what happened, and whether there will be more.
        self.memory_trouble.insert(
            id.into(),
            Trouble {
                closed: Some(program.into()),
                none_to_spare: grows && !at_most,
                next_mb,
            },
        );
    }

    /// Returns the Spaces in which a program was closed since they were last reported, for a
    /// notification. Each is reported at most once in ten minutes, whatever it says.
    pub fn memory_news(&mut self, now: Instant) -> Vec<String> {
        /// How long a Space that was reported is not reported again.
        const AGAIN: Duration = Duration::from_secs(600);
        let told = &mut self.memory_told;
        told.retain(|_, at| now.duration_since(*at) < AGAIN);
        self.memory_trouble
            .iter()
            .filter(|(_, t)| t.closed.is_some())
            .map(|(id, _)| id.clone())
            .filter(|id| {
                let new = !told.contains_key(id);
                if new {
                    told.insert(id.clone(), now);
                }
                new
            })
            .collect()
    }

    /// Returns the name of Space `id`, if its size can be set here. A Mac Space's size is set with
    /// `set_mac_size`, and a throwaway's can't be set.
    pub(crate) fn linux_space(&self, id: &str) -> Result<String, EngineError> {
        let r = self.record(id)?;
        if r.is_mac() || r.throwaway {
            return Err(EngineError::SizeNotHere(r.name.clone()));
        }
        Ok(r.name.clone())
    }

    /// Returns what a Space about to start is held to at first: its size, or less (never under half
    /// of it) when this computer is short of memory. It gets the rest as it needs it.
    pub(crate) fn start_memory(&self, size_mb: u64) -> u64 {
        let Some(free) = (self.free_memory)().map(|b| b >> 20) else {
            return size_mb;
        };
        let spare = self.host.spare_mb(free);
        size_mb.min(spare.max(size_mb / 2).max(LEAST_MB))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(gb: u64) -> Host {
        Host {
            memory_mb: gb << 10,
            cores: 10,
        }
    }

    fn record(kind: Kind, kits: &[&str]) -> SpaceRecord {
        let d = kind.defaults();
        let mut r = SpaceRecord::new("s".into(), d.name.into(), kind, d.level, d.color, d.symbol);
        r.kits = kits.iter().map(|k| k.to_string()).collect();
        r
    }

    #[test]
    fn automatic_follows_the_kind_the_kits_and_the_mac() {
        let gb = |kind, kits: &[&str], mac| of(&record(kind, kits), host(mac)).1 >> 10;
        let row = |kind, kits: &[&str]| [8, 16, 24, 32, 64, 128].map(|m| gb(kind, kits, m));
        for k in [Kind::Money, Kind::Incognito, Kind::Vault, Kind::Other] {
            assert_eq!(row(k, &[]), [2, 2, 2, 2, 3, 3], "{k:?}");
        }
        for k in [Kind::Work, Kind::Personal, Kind::Social] {
            assert_eq!(row(k, &[]), [3, 4, 5, 6, 8, 8], "{k:?}");
        }
        assert_eq!(row(Kind::Coding, &[]), [4, 6, 8, 12, 16, 16]);
        for kit in ["dev", "web", "python", "claude"] {
            assert_eq!(
                row(Kind::Work, &[kit]),
                row(Kind::Coding, &[]),
                "{kit} builds"
            );
        }
        assert_eq!(row(Kind::Work, &["photos"]), row(Kind::Work, &[]));
    }

    #[test]
    fn processors_leave_the_mac_two() {
        let cpus = |kind, cores| {
            let h = Host {
                memory_mb: 24 << 10,
                cores,
            };
            of(&record(kind, &[]), h).0
        };
        assert_eq!([4, 8, 10, 16].map(|c| cpus(Kind::Coding, c)), [2, 6, 8, 8]);
        assert_eq!([2, 8].map(|c| cpus(Kind::Work, c)), [2, 4]);
        assert_eq!(cpus(Kind::Vault, 10), 2);
    }

    /// On a Mac of any size, no choice and nothing learned gives a Space more than the Mac can
    /// spare.
    #[test]
    fn the_mac_always_keeps_its_share() {
        for mac in [8, 16, 18, 24, 36, 48, 64, 128] {
            let h = host(mac);
            assert!(h.memory_mb - h.most_mb() >= (4 << 10).max(h.memory_mb / 4));
            for k in Kind::ALL {
                let mut r = record(k, &["dev"]);
                r.size.memory_mb = Some(1 << 30);
                assert!(of(&r, h).1 <= h.most_mb());
                r.size = Size {
                    learned_mb: Some(1 << 30),
                    ..Size::default()
                };
                let auto = of(&record(k, &["dev"]), h).1;
                assert!(
                    of(&r, h).1 <= h.most_mb().min(auto * 2),
                    "learning is bounded"
                );
                assert!(most(of(&r, h).1, h) <= h.most_mb());
            }
            assert!(memory_choices(h).iter().all(|m| *m <= h.most_mb()));
        }
        assert_eq!(cpu_choices(host(24)), [1, 2, 4, 6, 8, 10]);
    }

    fn held(size: u64, most: u64, grows: bool) -> (Held, Instant) {
        let h = Held::new(4, size, most, size, grows);
        let t = h.changed + Duration::from_secs(5);
        (h, t)
    }

    #[test]
    fn a_short_space_gets_more_up_to_its_most() {
        let (mut h, t) = held(4096, 8192, true);
        assert_eq!(h.next(t, 4096, 2000, None, host(24)), Move::Stay);
        assert_eq!(h.next(t, 4096, 500, None, host(24)), Move::To(6144));
        assert_eq!(h.next(t, 4096, 100, None, host(24)), Move::To(8192));
        // No more than this Mac can spare: an eighth of its memory stays free.
        assert_eq!(
            h.next(t, 4096, 100, Some(4096), host(24)),
            Move::To(4096 + 1024)
        );
        h.now_mb = 8192;
        assert_eq!(h.next(t, 8192, 100, None, host(24)), Move::Full);
        // No more is given until the Space's report can show the last change.
        h.now_mb = 5120;
        h.changed = t;
        assert_eq!(h.next(t, 4096, 100, None, host(24)), Move::Stay);
    }

    #[test]
    fn a_chosen_size_is_kept_and_a_short_mac_gives_nothing() {
        let (mut h, t) = held(4096, 8192, false);
        assert_eq!(h.next(t, 4096, 100, None, host(24)), Move::Full);
        // A Space that started with less because the Mac was short still gets up to its size.
        h.now_mb = 2048;
        assert_eq!(h.next(t, 2048, 10, None, host(24)), Move::To(4096));
        let (mut h, t) = held(4096, 8192, true);
        assert_eq!(
            h.next(t, 4096, 100, Some(3200), host(24)),
            Move::NoneToSpare
        );
    }

    #[test]
    fn made_up_numbers_break_nothing() {
        let (mut h, t) = held(4096, 8192, true);
        // A Space that reports more memory left than it has, or a total of nothing, is not short.
        // One that has used up more memory than it was ever given gets its most, and no more.
        for (total, left, want) in [
            (0, 0, Move::Stay),
            (0, 9, Move::Stay),
            (5, 1 << 20, Move::Stay),
            (1 << 20, 0, Move::To(8192)),
            (u64::MAX / 100, 0, Move::To(8192)),
        ] {
            assert_eq!(
                h.next(t, total, left, None, host(24)),
                want,
                "{total} {left}"
            );
        }
    }

    #[test]
    fn a_record_without_a_size_is_automatic() {
        assert!(serde_json::from_str::<Size>("{}").unwrap().is_automatic());
        let s = serde_json::to_string(&Size::default()).unwrap();
        assert_eq!(s, "{}");
    }
}
