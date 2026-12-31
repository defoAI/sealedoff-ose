// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps a Space working when it runs short of memory: it slows down, then loses one program, and
//! never locks up as a whole.
//!
//! How it works:
//! 1. [`compress`] turns on compressed memory (`zram`). Idle memory is compressed inside the
//!    Space's own memory and never written to a disk, because a disk would keep what was only ever
//!    in memory.
//! 2. [`make_group`] puts the user's programs into one cgroup, held to the Space's size, so that
//!    enough is always left for the agent and the compositor.
//! 3. [`watch`] looks at the group twice a second and tells the Mac how much is left. The Mac may
//!    then raise the size with [`hold`]. The VM was made with the most memory the Space may ever
//!    have, and nothing in here can pass that.
//! 4. When nothing has been left for a while, the watcher closes the program that uses the most,
//!    not the Space. [`Watcher`] decides that, without a clock or a kernel, so it can be tested.
//!
//! Where it fits:
//! - `init.rs` calls [`compress`] and [`make_group`] while the VM boots. `agent.rs` starts the
//!   watcher, and calls [`hold`] for `MemorySize`.
//! - `opener.rs` sends what the watcher reports to the Mac.

/// How much memory there is and how much is left at one moment, in kB, from the kernel's own
/// numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Look {
    pub total: u64,
    /// What a program could still get without anything being compressed.
    pub available: u64,
    pub swap_total: u64,
    pub swap_free: u64,
}

/// Reads the text of `/proc/meminfo`. Returns `None` when it does not hold the memory's size.
pub fn look(meminfo: &str) -> Option<Look> {
    let field = |k: &str| {
        meminfo
            .lines()
            .find_map(|l| l.strip_prefix(k)?.strip_prefix(':'))
            .and_then(|v| v.split_whitespace().next()?.parse::<u64>().ok())
    };
    Some(Look {
        total: field("MemTotal")?,
        available: field("MemAvailable")?,
        swap_total: field("SwapTotal").unwrap_or(0),
        swap_free: field("SwapFree").unwrap_or(0),
    })
}

/// Returns the share of time, in per cent, that all programs together waited for memory in the last
/// ten seconds. `pressure` is the text of `/proc/pressure/memory`.
pub fn stalled(pressure: &str) -> f32 {
    pressure
        .lines()
        .find_map(|l| l.strip_prefix("full "))
        .and_then(|l| {
            l.split_whitespace()
                .find_map(|f| f.strip_prefix("avg10="))?
                .parse()
                .ok()
        })
        .unwrap_or(0.0)
}

/// The file a process writes "0" to, to join the group of the user's programs. Each program does so
/// just before it starts.
pub const JOIN: &str = "/sys/fs/cgroup/programs/cgroup.procs";

/// The group of the services, below that of the programs. No limit is set on it: what is in it counts
/// in the limit of the group above, and the kernel allows a group with programs in it to have others
/// below as long as it hands no limit down.
pub const SERVICES: &str = "/sys/fs/cgroup/programs/services";

/// Returns the ids of the processes in the cgroup `group`, and in those below it.
pub fn members(group: &std::path::Path) -> Vec<libc::pid_t> {
    let mut all: Vec<libc::pid_t> = std::fs::read_to_string(group.join("cgroup.procs"))
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.parse().ok())
        .collect();
    for e in std::fs::read_dir(group).into_iter().flatten().flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            all.extend(members(&e.path()));
        }
    }
    all
}

/// Returns the ids of the processes of all services.
pub fn services() -> Vec<libc::pid_t> {
    members(std::path::Path::new(SERVICES))
}

/// What is kept for the kernel and the agent, in kB, whatever the size of the VM.
const KEPT: u64 = 256 * 1024;

/// Returns the most memory the user's programs may have in a VM with `total` kB.
pub fn most(total: u64) -> u64 {
    total.saturating_sub(KEPT).max(total / 2)
}

/// Returns the state of the group, from the texts of its own files.
///
/// The group is held to `max` kB. `current` is what it uses and `swap` what is compressed, in bytes
/// as the kernel writes them. `stat` says how much of that are files, which could be dropped at
/// once and read again. Compressed memory counts as needed, because it was only compressed for lack
/// of room.
pub fn group(max: u64, current: &str, swap: &str, stat: &str, whole: &Look) -> Look {
    let kb = |s: &str| s.trim().parse::<u64>().unwrap_or(0) / 1024;
    let field = |k: &str| {
        stat.lines()
            .find_map(|l| l.strip_prefix(k)?.strip_prefix(' '))
            .map_or(0, kb)
    };
    let files = field("active_file") + field("inactive_file") + field("slab_reclaimable");
    let wanted = kb(current).saturating_sub(files) + kb(swap);
    Look {
        total: max,
        available: max.saturating_sub(wanted).min(whole.available),
        ..*whole
    }
}

impl Look {
    /// Returns whether the programs need more memory: less than 15% is left.
    pub fn short(&self) -> bool {
        self.available * 100 < self.total * 15
    }

    /// Returns whether nothing is left for a program that asks for memory.
    ///
    /// That is so when the memory is used up and the compressed part is full, or when little is
    /// left and all programs spend most of their time waiting for memory (`stalled`, in per cent).
    pub fn out(&self, stalled: f32) -> bool {
        let memory = self.available * 100 < self.total * 4;
        let swap = self.swap_free * 100 <= self.swap_total * 10;
        (memory && swap) || (self.short() && stalled > 50.0)
    }
}

/// The time between two looks. It is short because a build can take a gigabyte in a second.
const EVERY: std::time::Duration = std::time::Duration::from_millis(500);
/// How many looks in a row must find nothing left before a program is closed. The Mac hears of it
/// at the first short one, so it has that long to give more.
const PATIENCE: u32 = 6;
/// After this many looks the Mac is told again, even when little has changed.
const SAY_AGAIN: u32 = 10;

/// Decides, look after look, when to tell the Mac and when to close a program. It uses no clock and
/// asks the kernel nothing.
#[derive(Default)]
pub struct Watcher {
    /// How many looks in a row found nothing left.
    out: u32,
    /// How many looks ago the Mac was last told.
    since: u32,
    /// What the Mac was last told: the total, what is left, and whether that is short.
    said: Option<(u64, u64, bool)>,
}

/// What to do after a look: tell the Mac, close a program, both or neither.
#[derive(Debug, PartialEq, Eq, Default)]
pub struct Next {
    pub say: bool,
    pub close: bool,
}

impl Watcher {
    /// Takes the next look into account, and returns what to do after it. A program is to be closed
    /// only after [`PATIENCE`] looks in a row that found nothing left.
    pub fn next(&mut self, l: &Look, stalled: f32) -> Next {
        self.out = if l.out(stalled) { self.out + 1 } else { 0 };
        let close = self.out >= PATIENCE;
        if close {
            self.out = 0;
        }
        self.since += 1;
        let short = l.short();
        // Tell the Mac when the size or the shortage changed, on every look while memory is short,
        // when what is left moved by more than 5%, and otherwise now and then.
        let say = match self.said {
            None => true,
            Some((total, available, was)) => {
                short != was
                    || total != l.total
                    || short
                    || self.since >= SAY_AGAIN
                    || available.abs_diff(l.available) * 20 > l.total
            }
        };
        if say {
            self.since = 0;
            self.said = Some((l.total, l.available, short));
        }
        Next { say, close }
    }
}

/// Returns a program's name as the Mac may show it: letters, digits and a few marks, at most 32
/// characters.
pub fn plain_name(comm: &str) -> String {
    comm.trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || " ._-+".contains(*c))
        .take(32)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Returns how often the kernel itself has closed a program for lack of memory, from the text of
/// `/proc/vmstat`.
pub fn kernel_closed(vmstat: &str) -> u64 {
    vmstat
        .lines()
        .find_map(|l| l.strip_prefix("oom_kill "))
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0)
}

/// Returns the first page of a swap device of `bytes` bytes: what `mkswap` writes, for pages of 4
/// kB.
pub fn swap_header(bytes: u64) -> Vec<u8> {
    let mut page = vec![0u8; 4096];
    page[1024..1028].copy_from_slice(&1u32.to_le_bytes());
    let last = (bytes / 4096).saturating_sub(1).min(u32::MAX as u64) as u32;
    page[1028..1032].copy_from_slice(&last.to_le_bytes());
    page[4086..].copy_from_slice(b"SWAPSPACE2");
    page
}

#[cfg(target_os = "linux")]
pub use here::{compress, hold, make_group, protect, spare_from_closing, watch};

/// The part that reads and changes the running system, so only on Linux.
#[cfg(target_os = "linux")]
mod here {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Where the cgroups are mounted.
    const CGROUPS: &str = "/sys/fs/cgroup";
    /// The group of the user's programs.
    const GROUP: &str = "/sys/fs/cgroup/programs";
    /// How many programs and threads the user's group may have at once. A browser and a big build
    /// together need under two thousand. A program that starts others without end reaches this
    /// limit, and the agent and the compositor are not affected.
    const MOST_TASKS: &str = "12000";

    /// The size the group is held to, in kB. 0 means that there is no group, as on a kernel without
    /// cgroups.
    static HELD: AtomicU64 = AtomicU64::new(0);

    /// Reads the memory of the whole VM.
    fn meminfo() -> Option<Look> {
        look(&fs::read_to_string("/proc/meminfo").ok()?)
    }

    /// Loads the drivers and turns on compressed memory, for up to half of the memory the VM was
    /// made with.
    pub fn compress(load_module: impl Fn(&str) -> std::io::Result<()>) {
        for m in ["lz4_compress.ko", "zram.ko"] {
            if let Err(e) = load_module(&format!("/modules/{m}")) {
                eprintln!("sealedoff-agent: {m}: {e}");
            }
        }
        let total = meminfo().map_or(0, |l| l.total * 1024);
        if let Err(e) = swap_on(total / 2 / 4096 * 4096) {
            eprintln!("sealedoff-agent: no compressed memory: {e}");
        }
    }

    /// Sets up `/dev/zram0` as a swap device of `bytes` bytes.
    fn swap_on(bytes: u64) -> std::io::Result<()> {
        use std::io::Write;
        fs::write("/sys/block/zram0/disksize", bytes.to_string())?;
        // Limits what the compressed pages themselves may take. Memory that does not compress would
        // otherwise fill the room it was moved out of.
        let _ = fs::write("/sys/block/zram0/mem_limit", (bytes / 2).to_string());
        let mut dev = fs::OpenOptions::new().write(true).open("/dev/zram0")?;
        dev.write_all(&swap_header(bytes))?;
        dev.sync_all()?;
        drop(dev);
        // SAFETY: the call takes a constant C string and a number.
        if unsafe { libc::syscall(libc::SYS_swapon, c"/dev/zram0".as_ptr(), 0) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        // Reading back compressed memory costs far less than reading a program from the disk again,
        // so the kernel is told to prefer compressing.
        let _ = fs::write("/proc/sys/vm/swappiness", "150");
        let _ = fs::write("/proc/sys/vm/page-cluster", "0");
        Ok(())
    }

    /// Makes the group that the user's programs start in (`user::run_as_user`).
    ///
    /// It is held to [`most`] of the memory until the Mac names a size. `/sys/fs/cgroup` must be
    /// mounted.
    pub fn make_group() {
        let made = fs::write(format!("{CGROUPS}/cgroup.subtree_control"), "+memory +pids")
            .and_then(|()| fs::create_dir_all(GROUP))
            .and_then(|()| fs::write(format!("{GROUP}/pids.max"), MOST_TASKS))
            .and_then(|()| fs::create_dir_all(SERVICES));
        match (made, meminfo()) {
            (Ok(()), Some(l)) => set(most(l.total)),
            (Err(e), _) => eprintln!("sealedoff-agent: programs share no group: {e}"),
            _ => {}
        }
    }

    /// Holds the group to `kb` kB, and notes the size in [`HELD`].
    fn set(kb: u64) {
        match fs::write(format!("{GROUP}/memory.max"), (kb * 1024).to_string()) {
            Ok(()) => HELD.store(kb, Ordering::SeqCst),
            Err(e) => eprintln!("sealedoff-agent: not held to its size: {e}"),
        }
    }

    /// Holds the user's programs to the size the Mac has set, in MB, but never to more than
    /// [`most`].
    pub fn hold(mb: u64) {
        if let (Some(l), true) = (meminfo(), HELD.load(Ordering::SeqCst) > 0) {
            set((mb * 1024).min(most(l.total)));
        }
    }

    /// Returns how much memory the user's programs have left, and the share of time they all wait
    /// for memory. Without a group, both are for the whole VM.
    fn now() -> Option<(Look, f32)> {
        let whole = meminfo()?;
        let read = |f: &str| fs::read_to_string(format!("{GROUP}/{f}")).unwrap_or_default();
        let max = HELD.load(Ordering::SeqCst);
        if max == 0 {
            let p = fs::read_to_string("/proc/pressure/memory").unwrap_or_default();
            return Some((whole, stalled(&p)));
        }
        let l = group(
            max,
            &read("memory.current"),
            &read("memory.swap.current"),
            &read("memory.stat"),
            &whole,
        );
        Some((l, stalled(&read("memory.pressure"))))
    }

    /// Makes the kernel close process `pid` for lack of memory only when hardly anything else is
    /// left.
    pub fn spare_from_closing(pid: u32) {
        let _ = fs::write(format!("/proc/{pid}/oom_score_adj"), "-950");
    }

    /// Protects the agent, so that it answers however short of memory the Space is.
    ///
    /// The kernel never closes it, and its memory is never compressed. The programs it starts for
    /// the user lose that protection (`user::run_as_user`).
    pub fn protect() {
        let _ = fs::write("/proc/self/oom_score_adj", "-1000");
        // SAFETY: the call takes a number only.
        unsafe { libc::mlockall(libc::MCL_CURRENT) };
    }

    /// Returns the id and name of the program that the kernel would close first: one of the user's, or
    /// one in a container, whichever account it has there.
    fn greediest() -> Option<(libc::pid_t, String)> {
        crate::user::users_processes()
            .into_iter()
            .chain(services())
            .filter_map(|p| {
                let score: i64 = fs::read_to_string(format!("/proc/{p}/oom_score"))
                    .ok()?
                    .trim()
                    .parse()
                    .ok()?;
                Some((score, p))
            })
            .max()
            .map(|(_, p)| {
                let comm = fs::read_to_string(format!("/proc/{p}/comm")).unwrap_or_default();
                (p, plain_name(&comm))
            })
    }

    /// Starts a thread that looks twice a second for as long as the Space runs.
    ///
    /// `say` is called to tell the Mac how much is left. `closed` is called when a program was
    /// closed, with its name, or with an empty name when the kernel closed it.
    pub fn watch(say: impl Fn(&Look) + Send + 'static, closed: impl Fn(String) + Send + 'static) {
        std::thread::spawn(move || {
            let mut w = Watcher::default();
            let kernel_count =
                || kernel_closed(&fs::read_to_string("/proc/vmstat").unwrap_or_default());
            let mut kernel = kernel_count();
            loop {
                std::thread::sleep(EVERY);
                let Some((l, waiting)) = now() else { continue };
                let next = w.next(&l, waiting);
                if next.say {
                    say(&l);
                }
                if next.close {
                    if let Some((pid, name)) = greediest() {
                        crate::sys::signal(pid, libc::SIGKILL);
                        closed(name);
                    }
                }
                let count = kernel_count();
                if count > kernel {
                    kernel = count;
                    closed(String::new());
                }
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1024;
    fn l(total: u64, available: u64, swap_total: u64, swap_free: u64) -> Look {
        Look {
            total: total * MB,
            available: available * MB,
            swap_total: swap_total * MB,
            swap_free: swap_free * MB,
        }
    }

    #[test]
    fn the_kernels_numbers_are_read() {
        let m = "MemTotal:        4028804 kB\nMemFree:  10 kB\nMemAvailable:    1000 kB\nSwapTotal: 8 kB\nSwapFree: 4 kB\n";
        assert_eq!(
            look(m),
            Some(Look {
                total: 4028804,
                available: 1000,
                swap_total: 8,
                swap_free: 4
            })
        );
        assert_eq!(look("nothing"), None);
        assert_eq!(kernel_closed("pgfault 3\noom_kill 2\n"), 2);
        let p =
            "some avg10=1.00 avg60=0 avg300=0 total=1\nfull avg10=61.50 avg60=0 avg300=0 total=1\n";
        assert_eq!(stalled(p), 61.5);
        assert_eq!(stalled(""), 0.0);
    }

    #[test]
    fn the_group_is_read_with_what_is_compressed_counted_as_wanted() {
        let mb = |n: u64| (n << 20).to_string();
        let whole = l(8000, 7000, 4000, 4000);
        let stat = format!(
            "anon 5\nactive_file {}\ninactive_file {}\n",
            mb(300),
            mb(200)
        );
        let g = |cur, swap| group(4096 * MB, &mb(cur), &mb(swap), &stat, &whole).available / MB;
        assert_eq!(g(1500, 0), 4096 - 1000);
        assert_eq!(g(4096, 400), 100, "{stat}");
        assert_eq!(g(4096, 4000), 0);
        assert_eq!(group(4096 * MB, "", "", "", &whole).available, 4096 * MB);
        assert_eq!(most(8000 * MB), 7744 * MB);
        assert_eq!(most(300 * MB), 150 * MB);
    }

    #[test]
    fn full_memory_with_room_to_compress_closes_nothing() {
        let mut w = Watcher::default();
        for _ in 0..100 {
            assert!(!w.next(&l(4096, 100, 2048, 1000), 5.0).close);
        }
    }

    #[test]
    fn one_program_is_closed_only_after_the_mac_had_time_to_give_more() {
        let mut w = Watcher::default();
        let out = l(4096, 50, 2048, 10);
        let looks: Vec<bool> = (0..12).map(|_| w.next(&out, 0.0).close).collect();
        assert_eq!(looks.iter().filter(|c| **c).count(), 2);
        assert!(!looks[..5].contains(&true) && looks[5], "{looks:?}");
        // When more memory arrives, the count starts again.
        for _ in 0..5 {
            assert!(!w.next(&out, 0.0).close);
        }
        assert!(!w.next(&l(8192, 4000, 2048, 10), 0.0).close);
        assert!(!w.next(&out, 0.0).close);
    }

    #[test]
    fn everything_waiting_for_memory_counts_as_none_left() {
        assert!(l(4096, 500, 2048, 1500).out(80.0));
        assert!(!l(4096, 3000, 2048, 1500).out(80.0), "plenty is left");
    }

    #[test]
    fn it_says_at_once_when_short_and_seldom_otherwise() {
        let mut w = Watcher::default();
        let fine = l(4096, 3000, 2048, 2048);
        assert!(w.next(&fine, 0.0).say);
        let said = (0..20).filter(|_| w.next(&fine, 0.0).say).count();
        assert_eq!(said, 2);
        assert!(w.next(&l(4096, 300, 2048, 2048), 0.0).say);
    }

    #[test]
    fn a_programs_name_is_plain() {
        assert_eq!(plain_name("rustc\n"), "rustc");
        assert_eq!(plain_name("<b>x\u{202e}y"), "bxy");
        assert_eq!(plain_name(&"a".repeat(90)).len(), 32);
    }

    #[test]
    fn the_swap_header_is_what_the_kernel_looks_for() {
        let h = swap_header(8 << 20);
        assert_eq!(h.len(), 4096);
        assert_eq!(&h[4086..], b"SWAPSPACE2");
        assert_eq!(u32::from_le_bytes(h[1028..1032].try_into().unwrap()), 2047);
    }
}
