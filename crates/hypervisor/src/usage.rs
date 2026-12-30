// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Measures how much of the computer's CPU time and memory a process uses.
//!
//! Every VM runs in processes of its own (VM-1), so a VM's use is measured from outside. What a
//! guest reports about itself is never used.
//!
//! The module `imp` at the end has two versions, one for macOS and one that reads Linux's `/proc`.
//!
//! Where it fits:
//! - The engine's `monitor.rs` measures every VM once a second. Its `size.rs` and `manager.rs` ask
//!   how much memory the computer has and could give a new VM.
//! - Code that starts a VM uses [`NewWorker`] to find the process that Apple's framework started
//!   for it.

/// A process's CPU time so far and the memory it holds now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ProcessUsage {
    /// User and system CPU time since it started, in nanoseconds.
    pub cpu_ns: u64,
    /// Resident memory in bytes.
    pub resident: u64,
}

/// Returns what the process `pid` uses now; `None` when it has gone or cannot be read.
pub fn process_usage(pid: u32) -> Option<ProcessUsage> {
    imp::usage(pid)
}

/// Lists the processes in which the platform runs guests, one for each VM.
///
/// Apple's framework starts one beside each VMM, and nearly all of a VM's CPU time and memory is
/// there. The list is empty on other platforms.
pub fn vm_workers() -> Vec<u32> {
    #[cfg(target_os = "macos")]
    return imp::vm_workers();
    #[cfg(not(target_os = "macos"))]
    Vec::new()
}

/// Finds the worker process of a VM that is about to be made: the one that was not there before.
pub struct NewWorker(Vec<u32>);

impl NewWorker {
    /// Notes which workers there are. Call this before the VM is made.
    pub fn before() -> Self {
        NewWorker(vm_workers())
    }

    /// Returns the one worker that was not there before. When two VMs were made in the same moment
    /// they can't be told apart, and the answer is `None` rather than the wrong process.
    pub fn found(&self) -> Option<u32> {
        let mut new = vm_workers().into_iter().filter(|p| !self.0.contains(p));
        new.next().filter(|_| new.next().is_none())
    }
}

/// Returns the computer's memory in bytes; `None` when it cannot be read.
pub fn host_memory() -> Option<u64> {
    imp::host_memory()
}

/// Returns how many bytes the computer could give a new VM now without swapping; `None` when
/// unknown.
///
/// On macOS these are the free, inactive, speculative and purgeable pages, and on Linux
/// `MemAvailable`.
pub fn host_available() -> Option<u64> {
    imp::host_available()
}

/// Returns the number of the computer's logical cores. A CPU percentage is a share of all of them
/// together.
pub fn cores() -> u32 {
    std::thread::available_parallelism()
        .map(|n| n.get() as u32)
        .unwrap_or(1)
}

#[cfg(target_os = "macos")]
mod imp {
    use super::ProcessUsage;
    use std::sync::OnceLock;

    /// The layout of `mach_timebase_info_data_t`.
    #[repr(C)]
    struct Timebase {
        numer: u32,
        denom: u32,
    }
    extern "C" {
        /// Fills in how many nanoseconds a Mach tick lasts, as a fraction.
        fn mach_timebase_info(info: *mut Timebase) -> i32;
    }

    /// Returns the factor from Mach ticks to nanoseconds, as a fraction: on Apple silicon a task's
    /// times are in ticks.
    fn timebase() -> (u64, u64) {
        static TB: OnceLock<(u64, u64)> = OnceLock::new();
        *TB.get_or_init(|| {
            let mut info = Timebase { numer: 0, denom: 0 };
            // SAFETY: `info` has the layout of `mach_timebase_info_data_t`: two 32-bit numbers.
            let ok = unsafe { mach_timebase_info(&mut info) } == 0;
            if ok && info.denom != 0 {
                (info.numer as u64, info.denom as u64)
            } else {
                (1, 1)
            }
        })
    }

    /// Returns how much memory this computer has, in bytes.
    pub fn host_memory() -> Option<u64> {
        let mut v: u64 = 0;
        let mut len = std::mem::size_of::<u64>();
        let name = c"hw.memsize";
        // SAFETY: the name ends in a NUL, `v` has room for `len` bytes, and no new value is set.
        let rc = unsafe {
            libc::sysctlbyname(
                name.as_ptr(),
                &mut v as *mut u64 as *mut libc::c_void,
                &mut len,
                std::ptr::null_mut(),
                0,
            )
        };
        (rc == 0 && v > 0).then_some(v)
    }

    /// Returns how much memory could be given out now without swapping, in bytes.
    #[expect(
        deprecated,
        reason = "libc points at the mach2 crate for mach_host_self; one call is no reason for it"
    )]
    pub fn host_available() -> Option<u64> {
        // SAFETY: `vm_statistics64` is plain numbers, for which all zeros is a valid value.
        let mut stats: libc::vm_statistics64 = unsafe { std::mem::zeroed() };
        let mut count = libc::HOST_VM_INFO64_COUNT;
        // SAFETY: `stats` has the length that `count` gives, in 32-bit words, for `HOST_VM_INFO64`.
        let rc = unsafe {
            libc::host_statistics64(
                libc::mach_host_self(),
                libc::HOST_VM_INFO64,
                &mut stats as *mut _ as *mut i32,
                &mut count,
            )
        };
        if rc != 0 {
            return None;
        }
        // SAFETY: `sysconf` takes a number and returns one.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(1) as u64;
        let pages = stats.free_count as u64
            + stats.inactive_count as u64
            + stats.speculative_count as u64
            + stats.purgeable_count as u64;
        Some(pages * page)
    }

    /// Lists the processes in which Apple's framework runs VMs, for every user of this Mac.
    pub fn vm_workers() -> Vec<u32> {
        /// How the path of such a process ends.
        const NAME: &[u8] = b"/com.apple.Virtualization.VirtualMachine";
        // SAFETY: called with no buffer, it only returns how many processes there are.
        let now = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
        // Room for some more, in case processes start before the list is read.
        let mut pids = vec![0i32; now.max(0) as usize + 64];
        let size = std::mem::size_of_val(pids.as_slice()) as i32;
        // SAFETY: `size` is the length of `pids` in bytes.
        let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
        pids.truncate(n.max(0) as usize);
        let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        pids.into_iter()
            .filter(|p| {
                // SAFETY: the length passed is the length of `path`.
                let n =
                    unsafe { libc::proc_pidpath(*p, path.as_mut_ptr().cast(), path.len() as u32) };
                n > 0 && path[..n as usize].ends_with(NAME)
            })
            .map(|p| p as u32)
            .collect()
    }

    /// Returns what the process `pid` uses; `None` when it has gone.
    pub fn usage(pid: u32) -> Option<ProcessUsage> {
        // SAFETY: `proc_taskinfo` is plain numbers, for which all zeros is a valid value.
        let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_taskinfo>() as i32;
        // SAFETY: `size` is the length of `info`.
        let got = unsafe {
            libc::proc_pidinfo(
                pid as i32,
                libc::PROC_PIDTASKINFO,
                0,
                &mut info as *mut _ as *mut libc::c_void,
                size,
            )
        };
        if got != size {
            return None;
        }
        let (numer, denom) = timebase();
        let ticks = info.pti_total_user + info.pti_total_system;
        Some(ProcessUsage {
            cpu_ns: (ticks as u128 * numer as u128 / denom as u128) as u64,
            resident: info.pti_resident_size,
        })
    }
}

#[cfg(target_os = "linux")]
mod imp {
    //! The same questions, answered from `/proc`.
    use super::ProcessUsage;

    /// Returns how much memory this computer has, in bytes.
    pub fn host_memory() -> Option<u64> {
        let info = std::fs::read_to_string("/proc/meminfo").ok()?;
        let kb: u64 = info
            .lines()
            .find_map(|l| l.strip_prefix("MemTotal:"))?
            .trim()
            .trim_end_matches("kB")
            .trim()
            .parse()
            .ok()?;
        Some(kb * 1024)
    }

    /// Returns how much memory could be given out now without swapping, in bytes.
    pub fn host_available() -> Option<u64> {
        let info = std::fs::read_to_string("/proc/meminfo").ok()?;
        let kb: u64 = info
            .lines()
            .find_map(|l| l.strip_prefix("MemAvailable:"))?
            .trim()
            .trim_end_matches("kB")
            .trim()
            .parse()
            .ok()?;
        Some(kb * 1024)
    }

    /// Returns what the process `pid` uses; `None` when it has gone.
    pub fn usage(pid: u32) -> Option<ProcessUsage> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        // The command name is in parentheses and may contain spaces, so fields are counted after
        // the `)`.
        let rest = &stat[stat.rfind(')')? + 2..];
        let f: Vec<&str> = rest.split_whitespace().collect();
        // In `man 5 proc`, state is field 3, utime 14, stime 15 and rss 24; here state is at index
        // 0.
        let utime: u64 = f.get(11)?.parse().ok()?;
        let stime: u64 = f.get(12)?.parse().ok()?;
        let rss: u64 = f.get(21)?.parse().ok()?;
        // SAFETY: `sysconf` takes a number and returns one.
        let tick = unsafe { libc::sysconf(libc::_SC_CLK_TCK) }.max(1) as u64;
        // SAFETY: `sysconf` takes a number and returns one.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(1) as u64;
        Some(ProcessUsage {
            cpu_ns: (utime + stime) * 1_000_000_000 / tick,
            resident: rss * page,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_process_uses_cpu_and_memory() {
        let me = std::process::id();
        let a = process_usage(me).expect("own usage");
        // Use a little CPU, so that the time must grow.
        let mut x = 0u64;
        let until = std::time::Instant::now() + std::time::Duration::from_millis(60);
        while std::time::Instant::now() < until {
            x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
        }
        std::hint::black_box(x);
        let b = process_usage(me).unwrap();
        assert!(b.cpu_ns > a.cpu_ns, "{a:?} → {b:?}");
        assert!(
            b.cpu_ns - a.cpu_ns < 2_000_000_000,
            "no unit mix-up: {a:?} → {b:?}"
        );
        assert!(b.resident > 1 << 20, "a test binary holds more than 1 MB");
        assert!(cores() >= 1);
        assert!(
            host_memory().unwrap() > b.resident,
            "the Mac holds more than this test"
        );
    }

    #[test]
    fn a_gone_process_has_no_usage() {
        assert_eq!(process_usage(u32::MAX - 7), None);
    }
}
