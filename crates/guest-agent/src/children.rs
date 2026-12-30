// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Starts every program that the agent runs, and collects the processes that have ended.
//!
//! The agent is PID 1, so any process whose parent has ended becomes its child, and once that
//! process ends too it stays as a zombie until the agent collects it. With enough zombies no
//! program can start any more, because they count against the limit on the Space's tasks
//! (`memory.rs`).
//!
//! How it works:
//! 1. Every program is started through [`Start`]. When some code will wait for the child, its
//!    process id is noted in [`HELD`] and the caller gets a [`Held`].
//! 2. [`collect`] runs a thread that collects every child that has ended, except the held ones:
//!    their status is for the holder.
//!
//! `Command`'s own methods are refused by clippy in this crate (`clippy.toml`). A child that this
//! module did not know of could be collected before the code that waits for it sees its status.
//!
//! Where it fits:
//! - `agent.rs` calls [`collect`] at the start. Every module that runs a program uses [`Start`].

use crate::sys::locked;
use std::collections::BTreeSet;
use std::io;
use std::ops::{Deref, DerefMut};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::Mutex;

/// The process ids of the children somebody waits for. It is locked while a child is started, so
/// that the collector cannot see the child before its id is in this set.
static HELD: Mutex<BTreeSet<u32>> = Mutex::new(BTreeSet::new());

/// A child process whose holder waits for its end. When this is dropped, the child is collected
/// like any other.
pub struct Held(Child);

impl Deref for Held {
    type Target = Child;
    fn deref(&self) -> &Child {
        &self.0
    }
}

impl DerefMut for Held {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.0
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        locked(&HELD).remove(&self.0.id());
    }
}

/// The ways to start a program so that this module knows of its process. Implemented for
/// [`Command`].
pub trait Start {
    /// Starts the program, and returns it to be waited for or stopped.
    fn start(&mut self) -> io::Result<Held>;
    /// Starts the program and leaves it to itself.
    fn start_alone(&mut self) -> io::Result<()>;
    /// Runs the program and waits until it ends.
    fn run(&mut self) -> io::Result<ExitStatus>;
    /// Runs the program until it ends, and returns what it printed.
    fn run_for_output(&mut self) -> io::Result<Output>;
}

#[allow(
    clippy::disallowed_methods,
    reason = "the one place that knows of each child it starts"
)]
impl Start for Command {
    fn start(&mut self) -> io::Result<Held> {
        let mut held = locked(&HELD);
        let child = self.spawn()?;
        held.insert(child.id());
        Ok(Held(child))
    }

    fn start_alone(&mut self) -> io::Result<()> {
        // The lock is needed here too: a program that cannot be run is a child process for a
        // moment, and `spawn` itself waits for that one.
        let _held = locked(&HELD);
        self.spawn().map(drop)
    }

    fn run(&mut self) -> io::Result<ExitStatus> {
        self.start()?.wait()
    }

    fn run_for_output(&mut self) -> io::Result<Output> {
        use std::io::Read;
        let mut child = self.stdout(Stdio::piped()).stderr(Stdio::piped()).start()?;
        let (mut out, mut err) = (child.stdout.take(), child.stderr.take());
        let mut output = Output {
            status: ExitStatus::default(),
            stdout: Vec::new(),
            stderr: Vec::new(),
        };
        // Both pipes are read at the same time, so that neither fills up while the other is being
        // read.
        let read = std::thread::scope(|s| {
            let errors = s.spawn(|| match err.as_mut() {
                Some(e) => e.read_to_end(&mut output.stderr),
                None => Ok(0),
            });
            let read = match out.as_mut() {
                Some(o) => o.read_to_end(&mut output.stdout),
                None => Ok(0),
            };
            let errors = errors.join().unwrap_or(Ok(0));
            read.and(errors)
        });
        output.status = child.wait()?;
        read.map(|_| output)
    }
}

/// Collects every child that ends, on a thread that runs for as long as the agent does.
#[cfg(target_os = "linux")]
pub fn collect() {
    use std::time::Duration;
    std::thread::spawn(|| loop {
        // Wait until a child has ended, but do not collect it yet. With no child at all this
        // returns an error at once.
        // SAFETY: `siginfo_t` holds plain numbers, for which all zeros is a valid value.
        let mut who: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: `who` is a whole `siginfo_t` that the call may write to.
        unsafe { libc::waitid(libc::P_ALL, 0, &mut who, libc::WEXITED | libc::WNOWAIT) };
        collect_now();
        // The pause limits this to four rounds a second. Without it the loop would spin while a
        // held child has ended and its holder has not waited for it yet, or while an app starts
        // processes without end.
        std::thread::sleep(Duration::from_millis(250));
    });
}

/// Collects the children that have ended now, except the held ones.
#[cfg(target_os = "linux")]
fn collect_now() {
    let held = locked(&HELD);
    for pid in ended() {
        if !held.contains(&pid) {
            // SAFETY: the call takes a process id, and no pointer, as the status is not wanted.
            unsafe { libc::waitpid(pid as i32, std::ptr::null_mut(), libc::WNOHANG) };
        }
    }
}

/// Returns the children of this process that have ended and have not been collected.
#[cfg(target_os = "linux")]
pub fn ended() -> Vec<u32> {
    let me = std::process::id().to_string();
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    dir.flatten()
        .filter_map(|e| {
            let pid = e.file_name().to_str()?.parse().ok()?;
            // The line reads "pid (name) state ppid …". The name may hold any character, so read on
            // from after the last ")".
            let stat = std::fs::read_to_string(e.path().join("stat")).ok()?;
            let mut rest = stat.rsplit_once(')')?.1.split_whitespace();
            (rest.next() == Some("Z") && rest.next() == Some(me.as_str())).then_some(pid)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_runs_to_its_end_and_both_its_outputs_come_whole() {
        let mut c = Command::new("sh");
        c.args([
            "-c",
            "head -c 200000 /dev/zero; head -c 200000 /dev/zero >&2; exit 3",
        ]);
        let out = c.run_for_output().unwrap();
        assert_eq!(out.status.code(), Some(3));
        assert_eq!((out.stdout.len(), out.stderr.len()), (200_000, 200_000));
        assert!(Command::new("true").run().unwrap().success());
        assert!(Command::new("/no/such/program").run().is_err());
    }

    /// Runs only in the VM of `scripts/guest-tests.sh`, in a process of its own: it collects the
    /// processes others leave behind, as PID 1 does.
    #[cfg(target_os = "linux")]
    #[test]
    fn what_a_program_leaves_behind_is_collected_and_a_held_ones_end_is_its_holders() {
        use std::time::{Duration, Instant};
        const NAME: &str = "children::tests::what_a_program_leaves_behind_is_collected_and_a_held_ones_end_is_its_holders";
        if std::env::var_os("SEALEDOFF_COLLECTS").is_none() {
            let mut again = Command::new(std::env::current_exe().unwrap());
            again.args(["--exact", NAME]).env("SEALEDOFF_COLLECTS", "1");
            let out = again.run_for_output().unwrap();
            let said = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success() && said.contains("1 passed"), "{said}");
            return;
        }
        // SAFETY: the call takes numbers only.
        assert_eq!(unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1) }, 0);
        let mut held = Command::new("sh").args(["-c", "exit 7"]).start().unwrap();
        // Two hundred processes that outlive the shell that started them.
        let orphans = "for i in $(seq 200); do (sleep 0.3 &) ; done";
        Command::new("sh")
            .args(["-c", orphans])
            .start_alone()
            .unwrap();
        let until = Instant::now() + Duration::from_secs(20);
        let left = |n: usize| {
            while ended().len() != n {
                assert!(Instant::now() < until, "{} left", ended().len());
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        left(202);
        collect();
        left(1);
        assert_eq!(ended(), [held.id()]);
        assert_eq!(held.wait().unwrap().code(), Some(7));
        left(0);
    }
}
