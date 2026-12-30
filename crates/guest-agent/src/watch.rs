// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs a command that downloads something, and stops it when it stalls.
//!
//! An install can wait forever on a connection that is gone, and the host would wait with it. So
//! the caller gives a counter that moves while the command works, such as the bytes received. When
//! the counter stays the same for too long, the command is killed with everything it started.
//!
//! How it works:
//! - [`run`] starts the command, passes on the lines it prints, and watches the counter.
//! - [`install_progress`] is the counter for apk: network and disk traffic.
//! - [`apk_step`] reads how far apk is from a line it printed.
//!
//! Where it fits:
//! - Used by `packages.rs` for every call of apk.

use crate::children::Start;
use crate::sys::locked;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How a command ended. `Done` means that it ended by itself, `Stalled` that it made no progress
/// and was killed, and `Failed` that it could not be started or waited for.
pub enum Outcome {
    Done { success: bool, stderr: String },
    Stalled,
    Failed(std::io::Error),
}

/// How long to wait for the error output of a command that has ended. A process it left behind,
/// such as a package's trigger, can keep the output open for good. What was printed by then is all
/// that is used.
const LAST_WORDS: Duration = Duration::from_secs(1);

/// Runs `cmd` until it ends or stalls.
///
/// `progress` is read every `tick`. When its value has not changed for `stall`, the command is
/// killed. `on_line` gets each line the command prints on stdout as it is printed; apk's "(3/23)
/// Installing …" lines tell how far an install is.
pub fn run(
    mut cmd: Command,
    progress: impl Fn() -> u64,
    stall: Duration,
    tick: Duration,
    on_line: &mut dyn FnMut(&str),
) -> Outcome {
    // The command gets a process group of its own, so that killing the group also ends what the
    // command started.
    cmd.process_group(0);
    let mut child = match cmd.stdout(Stdio::piped()).stderr(Stdio::piped()).start() {
        Ok(c) => c,
        Err(e) => return Outcome::Failed(e),
    };
    let out = child.stdout.take().expect("piped");
    let (tx, lines) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        use std::io::BufRead;
        for line in std::io::BufReader::new(out).lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                return;
            }
        }
    });
    // Read stderr on a thread of its own, so that the command never blocks on a full pipe.
    let mut err = child.stderr.take().expect("piped");
    let said = Arc::new(Mutex::new(Vec::new()));
    let (closed, wait_closed) = std::sync::mpsc::channel::<()>();
    let into = said.clone();
    std::thread::spawn(move || {
        let _closed = closed; // dropped when the output closes
        let mut buf = [0u8; 4096];
        while let Ok(n @ 1..) = err.read(&mut buf) {
            locked(&into).extend_from_slice(&buf[..n]);
        }
    });
    // Look again every `tick`: has the command ended, or stalled?
    let mut last = progress();
    let mut since = Instant::now();
    loop {
        while let Ok(line) = lines.try_recv() {
            on_line(&line);
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                // Pass on the lines it printed just before it ended.
                while let Ok(line) = lines.recv_timeout(Duration::from_millis(200)) {
                    on_line(&line);
                }
                let _ = wait_closed.recv_timeout(LAST_WORDS);
                let stderr = String::from_utf8_lossy(&locked(&said)).into_owned();
                return Outcome::Done {
                    success: status.success(),
                    stderr,
                };
            }
            Ok(None) => {}
            Err(e) => return Outcome::Failed(e),
        }
        let now = progress();
        if now != last {
            last = now;
            since = Instant::now();
        } else if since.elapsed() >= stall {
            let group = child.id() as i32;
            eprintln!(
                "sealedoff-agent: no progress for {} s, stopped; running: {}",
                stall.as_secs(),
                group_members(group).join(" | ")
            );
            crate::sys::signal(-group, libc::SIGKILL);
            let _ = child.wait();
            return Outcome::Stalled;
        }
        std::thread::sleep(tick);
    }
}

/// Reads one of apk's step lines, "(3/23) Installing firefox (…)": how many steps of how many.
/// Returns `None` for any other line.
pub fn apk_step(line: &str) -> Option<(u64, u64)> {
    let rest = line.trim_start().strip_prefix('(')?;
    let (inside, _) = rest.split_once(')')?;
    let (done, total) = inside.split_once('/')?;
    let (done, total) = (done.trim().parse().ok()?, total.trim().parse().ok()?);
    (done <= total && total > 0).then_some((done, total))
}

/// Returns the names and states of the processes in a group, for the log. Their arguments are left
/// out. Empty on a system without `/proc`.
fn group_members(group: i32) -> Vec<String> {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    dir.flatten()
        .filter_map(|e| member(&std::fs::read_to_string(e.path().join("stat")).ok()?, group))
        .collect()
}

/// Returns "name (state)" from `stat`, the text of a process's `/proc/<pid>/stat`, if the process
/// is in `group`.
fn member(stat: &str, group: i32) -> Option<String> {
    // The text reads "pid (name) state ppid pgrp …". The name may hold any character, so it ends at
    // the last ")".
    let (start, rest) = stat.rsplit_once(')')?;
    let mut rest = rest.split_whitespace();
    let state = rest.next()?;
    let name = start.split_once('(')?.1;
    (rest.nth(1)?.parse() == Ok(group)).then(|| format!("{name} ({state})"))
}

/// Returns a number that changes while an install works: the bytes received plus the sectors read
/// and written. The disk counts too, because packages' triggers go on for a while after the last
/// byte has arrived.
pub fn install_progress() -> u64 {
    received_bytes() + std::fs::read_to_string("/proc/diskstats").map_or(0, |s| disk_sectors(&s))
}

/// Returns the sectors read and written on all disks, from the text of `/proc/diskstats`.
fn disk_sectors(stats: &str) -> u64 {
    stats
        .lines()
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            Some(f.get(5)?.parse::<u64>().ok()? + f.get(9)?.parse::<u64>().ok()?)
        })
        .sum()
}

/// Returns the bytes received on every network interface but loopback.
pub fn received_bytes() -> u64 {
    let Ok(dir) = std::fs::read_dir("/sys/class/net") else {
        return 0;
    };
    dir.flatten()
        .filter(|e| e.file_name() != "lo")
        .filter_map(|e| std::fs::read_to_string(e.path().join("statistics/rx_bytes")).ok())
        .filter_map(|s| s.trim().parse::<u64>().ok())
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    const TICK: Duration = Duration::from_millis(10);

    #[test]
    fn a_command_that_finishes_reports_its_status_and_stderr() {
        let mut c = Command::new("sh");
        c.args(["-c", "echo nope >&2; exit 3"]);
        match run(c, || 0, Duration::from_secs(5), TICK, &mut |_| {}) {
            Outcome::Done { success, stderr } => {
                assert!(!success);
                assert_eq!(stderr.trim(), "nope");
            }
            _ => panic!("expected Done"),
        }
    }

    #[test]
    fn a_command_with_no_progress_is_stopped() {
        let mut c = Command::new("sleep");
        c.arg("30");
        let t = Instant::now();
        assert!(matches!(
            run(c, || 7, Duration::from_millis(200), TICK, &mut |_| {}),
            Outcome::Stalled
        ));
        assert!(t.elapsed() < Duration::from_secs(5));
    }

    /// A package's trigger can leave a process running, or hang itself, while apk's output is still
    /// open. Neither may hold up the build.
    #[test]
    fn a_child_left_behind_with_the_output_open_holds_nothing_up() {
        let t = Instant::now();
        let mut c = Command::new("sh");
        c.args(["-c", "echo said >&2; sleep 20 & exit 0"]);
        match run(c, || 0, Duration::from_secs(5), TICK, &mut |_| {}) {
            Outcome::Done { success, stderr } => {
                assert!(success);
                assert_eq!(stderr.trim(), "said");
            }
            _ => panic!("expected Done"),
        }
        let mut c = Command::new("sh");
        c.args(["-c", "sleep 20; echo never"]);
        assert!(matches!(
            run(c, || 7, Duration::from_millis(200), TICK, &mut |_| {}),
            Outcome::Stalled
        ));
        assert!(t.elapsed() < Duration::from_secs(8));
    }

    #[test]
    fn progress_keeps_a_slow_command_alive() {
        let n = Arc::new(AtomicU64::new(0));
        let p = n.clone();
        let mut c = Command::new("sleep");
        c.arg("0.5");
        // The command runs longer than the stall limit in all, but is never quiet for that long.
        let out = run(
            c,
            move || p.fetch_add(1, Ordering::Relaxed),
            Duration::from_millis(100),
            TICK,
            &mut |_| {},
        );
        assert!(matches!(out, Outcome::Done { success: true, .. }));
    }

    #[test]
    fn every_stdout_line_is_handed_over_even_the_last() {
        let mut c = Command::new("sh");
        c.args(["-c", "echo '(1/2) Installing a (1-r0)'; sleep 0.1; echo '(2/2) Installing b (2-r0)'; echo OK"]);
        let mut got = Vec::new();
        let out = run(c, || 0, Duration::from_secs(5), TICK, &mut |l| {
            got.push(l.to_string())
        });
        assert!(matches!(out, Outcome::Done { success: true, .. }));
        assert_eq!(
            got,
            [
                "(1/2) Installing a (1-r0)",
                "(2/2) Installing b (2-r0)",
                "OK"
            ]
        );
    }

    #[test]
    fn a_stalled_groups_members_are_said_by_name_and_state() {
        let stat = "41 (busy) box) D 1 40 40 0 -1 4194560";
        assert_eq!(member(stat, 40).as_deref(), Some("busy) box (D)"));
        assert_eq!(member(stat, 1), None);
        assert_eq!(member("41 (half", 40), None);
    }

    #[test]
    fn disk_traffic_is_sectors_read_and_written() {
        let s = " 254 0 vda 100 2 3000 40 50 6 700 80 0 90 100\n 7 0 loop0 0 0 0 0 0 0 0 0 0 0 0\n";
        assert_eq!(disk_sectors(s), 3700);
        assert_eq!(disk_sectors(""), 0);
    }

    #[test]
    fn apk_steps_are_read_from_its_lines() {
        assert_eq!(
            apk_step("(3/23) Installing firefox (128.0-r0)"),
            Some((3, 23))
        );
        assert_eq!(
            apk_step("( 9/214) Upgrading musl (1.2.5-r9 -> 1.2.5-r10)"),
            Some((9, 214))
        );
        assert_eq!(apk_step("Executing busybox-1.37.0-r30.trigger"), None);
        assert_eq!(apk_step("OK: 812 MiB in 214 packages"), None);
        assert_eq!(apk_step("(5/3) nonsense"), None);
        assert_eq!(apk_step("(1/0) nonsense"), None);
    }
}
