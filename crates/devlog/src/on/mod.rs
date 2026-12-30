// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Starts and ends the log, and writes its lines, in a build that has the log.
//!
//! There is one log in a process, held in a static. A line goes to the log file and to the
//! terminal. What the process and its children print to stderr goes through a pipe, so that it
//! reaches both as well.
//!
//! How it works:
//! 1. [`start`] opens the file, puts a pipe in the place of stderr, and starts the thread that
//!    reads the pipe and the watchdog's thread. It also has every panic logged.
//! 2. [`write`] formats a line with the date, the time since the start, the level, the area and the
//!    Space.
//! 3. [`finish`] gives stderr back to the terminal and waits for the reading thread, so that
//!    nothing is lost.
//!
//! The files beside this one:
//! - `guests.rs`: what a VM's process prints, and what guests write on their consoles.
//! - `lock.rs`: the mutex that logs long waits and long holds.
//! - `spans.rs`: timed work, and the watchdog that reports what does not end.
//! - `stderr.rs`: the pipe in the place of stderr, and the thread that reads it.
//!
//! Where it fits:
//! - `../lib.rs` passes these functions on to the other crates; the macro `event!` calls
//!   [`enabled`] and [`write`].

mod guests;
mod lock;
mod spans;
mod stderr;

pub use guests::{follow_consoles, private, process_output};
pub use lock::{Lock, LockGuard};
pub use spans::Span;

use super::Level;
use spans::watchdog;
use std::fmt;
use std::fs::File;
use std::io::Write;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use stderr::{capture, read_stderr};

/// The file is renamed to `….log.1`, and a new one begun, when a line would take it past this size.
const CAP: u64 = 32 << 20;
/// The most characters kept of one line: a guest's console may print anything.
const LONGEST: usize = 2000;

/// The level the log keeps, as a number of [`Level`]; 0 while the log is off.
static LEVEL: AtomicU8 = AtomicU8::new(0);
/// The log of this process, once [`start`] has made it.
static LOG: OnceLock<Log> = OnceLock::new();

/// The running log of this process.
struct Log {
    /// When the log started, from which each line counts its time.
    began: Instant,
    file: Mutex<Out>,
    /// The terminal: where stderr went before the log put its pipe there.
    terminal: Option<File>,
    /// Set by [`finish`], so that the thread that reads stderr stops.
    ending: AtomicBool,
    /// The thread that reads what is printed to stderr.
    reader: Mutex<Option<std::thread::JoinHandle<()>>>,
}

/// The open log file, with its size so far and the size it may grow to.
struct Out {
    path: PathBuf,
    file: File,
    size: u64,
    cap: u64,
}

impl Out {
    /// Opens the log file at `path` for appending, and makes its folder if there is none. Only this
    /// user can read the file.
    fn open(path: PathBuf, cap: u64) -> std::io::Result<Out> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        use std::os::unix::fs::OpenOptionsExt;
        let file = File::options()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&path)?;
        let size = file.metadata()?.len();
        Ok(Out {
            path,
            file,
            size,
            cap,
        })
    }

    /// Appends `line` to the file. A file that would grow too large is put aside first.
    fn line(&mut self, line: &str) {
        if self.size > 0 && self.size + line.len() as u64 > self.cap {
            let mut old = self.path.clone().into_os_string();
            old.push(".1");
            let _ = std::fs::rename(&self.path, old);
            if let Ok(new) = Out::open(self.path.clone(), self.cap) {
                *self = new;
            }
        }
        // One write for each line, so that two processes writing to the same file never mix within
        // a line.
        if self.file.write_all(line.as_bytes()).is_ok() {
            self.size += line.len() as u64;
        }
    }
}

/// Returns the level that `SEALEDOFF_LOG` asks for, as a number; 0 turns the log off. An unknown
/// word counts as `info`.
fn parse(said: Option<&str>) -> u8 {
    match said.unwrap_or("info").trim().to_lowercase().as_str() {
        "off" | "0" => 0,
        "error" => Level::Error as u8,
        "warn" => Level::Warn as u8,
        "debug" => Level::Debug as u8,
        "trace" => Level::Trace as u8,
        _ => Level::Info as u8,
    }
}

/// Starts the log of `program`. Does nothing if the log is on already, or if `SEALEDOFF_LOG` is
/// `off`.
///
/// The file is `.cache/logs/<program>.log` in this checkout, or the one that `SEALEDOFF_LOG_FILE`
/// names. `SEALEDOFF_LOG` sets the level: `off`, `error`, `warn`, `info` (the default), `debug` or
/// `trace`.
///
/// The log is never kept in the state folder, where a throwaway Space must leave nothing.
pub fn start(program: &str) {
    let level = parse(std::env::var("SEALEDOFF_LOG").ok().as_deref());
    if level == 0 || LOG.get().is_some() {
        return;
    }
    let path = std::env::var_os("SEALEDOFF_LOG_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../.cache/logs")
                .join(format!("{program}.log"))
        });
    let out = match Out::open(path.clone(), CAP) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("SealedOff: no development log ({}): {e}", path.display());
            return;
        }
    };
    // Put a pipe in the place of stderr. If that fails, the log goes on without what is printed.
    let captured = capture();
    let (terminal, pipe) = match captured {
        Ok((t, p)) => (Some(t), Some(p)),
        Err(_) => (None, None),
    };
    let log = Log {
        began: Instant::now(),
        file: Mutex::new(out),
        terminal,
        ending: AtomicBool::new(false),
        reader: Mutex::new(None),
    };
    if LOG.set(log).is_err() {
        return;
    }
    LEVEL.store(level, Ordering::SeqCst);
    let shown = std::fs::canonicalize(&path).unwrap_or(path);
    write(
        Level::Info,
        "log",
        "-",
        format_args!(
            "==== {program} started, pid {}, log {}",
            std::process::id(),
            shown.display()
        ),
    );
    // Read the pipe on a thread of its own, and watch for work that hangs on another.
    if let Some(p) = pipe {
        let t = std::thread::Builder::new()
            .name("so-devlog".into())
            .spawn(move || read_stderr(p));
        *lock(&LOG.get().expect("just set").reader) = t.ok();
    }
    let _ = std::thread::Builder::new()
        .name("so-watchdog".into())
        .spawn(watchdog);
    // Log each panic, and then do what would have been done without the log.
    let before = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        // Written directly: a panic may end the process before the reading thread sees its stderr.
        let at = p.location().map(|l| l.to_string()).unwrap_or_default();
        let thread = std::thread::current();
        write(
            Level::Error,
            "panic",
            "-",
            format_args!("in thread {} at {at}", thread.name().unwrap_or("?")),
        );
        before(p);
    }));
}

/// Writes the last lines and gives stderr back to the terminal. Call it before exiting.
pub fn finish() {
    let Some(log) = LOG.get() else { return };
    if let Some(t) = &log.terminal {
        // SAFETY: two open fds.
        unsafe { libc::dup2(t.as_raw_fd(), 2) };
    }
    log.ending.store(true, Ordering::SeqCst);
    if let Some(t) = lock(&log.reader).take() {
        let _ = t.join();
    }
    write(Level::Info, "log", "-", format_args!("==== ended"));
}

/// Returns whether the log keeps lines of `level`.
pub fn enabled(level: Level) -> bool {
    level as u8 <= LEVEL.load(Ordering::Relaxed)
}

/// Returns the name of the level the log runs at, which the app passes to the part of it that runs
/// in the web view. `None` while the log is off.
pub fn level() -> Option<&'static str> {
    [
        Level::Error,
        Level::Warn,
        Level::Info,
        Level::Debug,
        Level::Trace,
    ]
    .into_iter()
    .find(|l| *l as u8 == LEVEL.load(Ordering::Relaxed))
    .map(Level::key)
}

/// Writes one line to the file and the terminal. Use [`crate::event!`] instead, which checks the
/// level first.
pub fn write(level: Level, area: &str, space: &str, what: fmt::Arguments<'_>) {
    let Some(log) = LOG.get() else { return };
    let line = line(log.began.elapsed(), level, area, space, &what.to_string());
    lock(&log.file).line(&line);
    if let Some(mut t) = log.terminal.as_ref() {
        let _ = t.write_all(line.as_bytes());
    }
}

/// Writes one line to the file only: the terminal has already shown it, as it was printed.
fn write_file(level: Level, area: &str, space: &str, what: &str) {
    let Some(log) = LOG.get() else { return };
    let line = line(log.began.elapsed(), level, area, space, what);
    lock(&log.file).line(&line);
}

/// Formats one line: the date and time, the seconds since the log started, the level, the area, the
/// Space and the text.
fn line(up: Duration, level: Level, area: &str, space: &str, what: &str) -> String {
    format!(
        "{} {:>9.3} {:<5} {:<7} {} {}\n",
        clock(),
        up.as_secs_f64(),
        level.key(),
        area,
        clean(space),
        clean(what)
    )
}

/// Makes `s` one line without control characters, so that a guest can neither forge a line of the
/// log nor control a terminal.
fn clean(s: &str) -> String {
    let mut out: String = s
        .trim_end()
        .chars()
        .take(LONGEST)
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if s.trim_end().chars().nth(LONGEST).is_some() {
        out.push('…');
    }
    out
}

/// Returns the local date and time, to the millisecond.
fn clock() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs() as libc::time_t;
    // SAFETY: `tm` is plain numbers and a pointer that nothing reads, for which all zeros is a
    // valid value.
    let mut t: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: `secs` is a number to read, and `t` is a whole `tm` to write to.
    unsafe { libc::localtime_r(&secs, &mut t) };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}",
        t.tm_year + 1900,
        t.tm_mon + 1,
        t.tm_mday,
        t.tm_hour,
        t.tm_min,
        t.tm_sec,
        now.subsec_millis()
    )
}

/// Locks `m` even if a thread panicked while it held the lock: the log goes on after a panic.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_level_is_info_unless_said() {
        assert_eq!(parse(None), Level::Info as u8);
        assert_eq!(parse(Some("anything")), Level::Info as u8);
        assert_eq!(parse(Some("OFF")), 0);
        assert_eq!(parse(Some("trace")), Level::Trace as u8);
    }

    #[test]
    fn a_guest_can_not_forge_a_line() {
        let l = line(
            Duration::from_millis(1500),
            Level::Info,
            "guest",
            "work",
            "one\n2026-01-01 forged\x1b[31m\r\n",
        );
        assert_eq!(l.matches('\n').count(), 1);
        assert!(!l.contains('\x1b'));
        assert!(l.contains("     1.500 INFO  guest   work one 2026-01-01 forged"));
        assert!(clean(&"x".repeat(LONGEST + 1)).ends_with("x…"));
    }

    #[test]
    fn a_full_file_is_put_aside() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.log");
        let mut o = Out::open(path.clone(), 10).unwrap();
        o.line("first 9\n");
        o.line("second\n");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second\n");
        let old = std::fs::read_to_string(dir.path().join("a.log.1")).unwrap();
        assert_eq!(old, "first 9\n");
    }
}
