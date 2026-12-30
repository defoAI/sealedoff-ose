// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Writes the development log: one file that records what the app, the engine, each VM and the
//! screen do.
//!
//! The log exists only in a build with the feature `on`, which the scripts, the journeys and
//! `scripts/sealedoff-dev.sh` set. In every other build [`ON`] is false at compile time, so an
//! [`event!`] leaves neither code nor text behind, [`Lock`] is the standard mutex, and no
//! `SEALEDOFF_LOG` variable is read.
//!
//! Some things must never be logged: keys, passwords, what was copied, names of files, sites
//! visited, a command's arguments, and what happens inside a Space that forgets ([`private`]).
//!
//! How it works:
//! 1. A program calls [`start`] once. From then on its stderr goes into the log too.
//! 2. Code everywhere writes single lines with [`event!`], and times longer work with [`span`] or
//!    [`took`].
//! 3. The program calls [`finish`] before it exits, so that the last lines are written.
//!
//! The files beside this one:
//! - `on/`: the log itself, built only with the feature `on`. The module `off` below has the same
//!   functions, which do nothing.
//!
//! Where it fits:
//! - The app (`crates/host/src/engine/mod.rs`) and the developer's CLI (`crates/cli`) start and
//!   finish the log.
//! - The engine, the hypervisor and the network broker write to it.

use std::time::Duration;

/// Whether this build has the log at all.
pub const ON: bool = cfg!(feature = "on");

/// How important a line is. The log keeps the lines at its own level and the more important ones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Level {
    Error = 1,
    Warn,
    Info,
    Debug,
    Trace,
}

impl Level {
    /// Returns the level's name as it stands in a line of the log.
    pub fn key(self) -> &'static str {
        match self {
            Level::Error => "ERROR",
            Level::Warn => "WARN",
            Level::Info => "INFO",
            Level::Debug => "DEBUG",
            Level::Trace => "TRACE",
        }
    }
}

/// Writes one line, if the log is on and keeps this level. Otherwise the arguments are not
/// evaluated.
///
/// For example `event!(Info, "space", id, "started with {} disks", n)`. The second argument is the
/// area the line belongs to, and the third is the Space; a line about no Space has `"-"` there.
#[macro_export]
macro_rules! event {
    ($level:ident, $area:expr, $space:expr, $($arg:tt)+) => {
        if $crate::ON && $crate::enabled($crate::Level::$level) {
            $crate::write($crate::Level::$level, $area, $space, format_args!($($arg)+));
        }
    };
}

/// Returns whether the network broker should print its open connections. `SEALEDOFF_NET_TRACE=1`
/// asks for that, and only a build with the log reads the variable.
pub fn net_trace() -> bool {
    ON && std::env::var_os("SEALEDOFF_NET_TRACE").is_some()
}

#[cfg(feature = "on")]
mod on;
#[cfg(feature = "on")]
pub use on::{
    enabled, finish, follow_consoles, level, private, process_output, start, write, Lock,
    LockGuard, Span,
};

/// Stands in for the log in a build without it: the same functions, which do nothing.
#[cfg(not(feature = "on"))]
mod off {
    use super::Level;
    use std::fmt;

    /// The standard mutex: a build without the log does not watch its locks.
    pub type Lock<T> = std::sync::Mutex<T>;
    /// The standard mutex's guard.
    pub type LockGuard<'a, T> = std::sync::MutexGuard<'a, T>;

    /// Returns false: no level is logged.
    #[inline(always)]
    pub fn enabled(_: Level) -> bool {
        false
    }
    /// Writes nothing.
    #[inline(always)]
    pub fn write(_: Level, _: &str, _: &str, _: fmt::Arguments<'_>) {}
    /// Starts nothing.
    #[inline(always)]
    pub fn start(_: &str) {}
    /// Ends nothing.
    #[inline(always)]
    pub fn finish() {}
    /// Records nothing.
    #[inline(always)]
    pub fn private(_: &str) {}
    /// Drops the output unread.
    #[inline(always)]
    pub fn process_output(_: &'static str, _: &str, _: impl std::io::Read + Send + 'static) {}
    /// Follows nothing.
    #[inline(always)]
    pub fn follow_consoles(_: &std::path::Path) {}

    /// Takes the place of a timed piece of work. It does nothing.
    pub struct Span;
    impl Span {
        /// Notes nothing.
        #[inline(always)]
        pub fn step(&mut self, _: &str) {}
        /// Ends without a line.
        #[inline(always)]
        pub fn end<E: fmt::Display>(self, _: Option<&E>) {}
    }
    /// Returns an empty [`Span`], and does not call the closure.
    #[inline(always)]
    pub fn span(_: &'static str, _: &str, _: impl FnOnce() -> String) -> Span {
        Span
    }
}
#[cfg(not(feature = "on"))]
pub use off::*;

/// Begins to time a piece of work that takes a while.
///
/// A line is written when it begins, at each [`Span::step`] and when it ends, and a watchdog writes
/// one if it is still going after 10 s. `what` describes the work, and is called only when the log
/// is on.
#[cfg(feature = "on")]
pub fn span(area: &'static str, space: &str, what: impl FnOnce() -> String) -> Span {
    Span::new(area, space, what())
}

/// Logs how long something took that began at `since` and has just ended.
///
/// The line has the level INFO if it took `slow` or longer, and DEBUG otherwise, so that a frequent
/// request stays quiet until it is slow. `what` is called only when the line is written.
#[inline]
pub fn took(
    area: &str,
    space: &str,
    since: std::time::Instant,
    slow: Duration,
    what: impl FnOnce() -> String,
) {
    if !ON {
        return;
    }
    let gone = since.elapsed();
    let level = if gone >= slow {
        Level::Info
    } else {
        Level::Debug
    };
    if enabled(level) {
        write(
            level,
            area,
            space,
            format_args!("{} took={}", what(), ms(gone)),
        );
    }
}

/// Formats a duration as every line writes it (`took=812ms`), so that lines can be searched and
/// sorted.
pub fn ms(d: Duration) -> String {
    format!("{}ms", d.as_millis())
}
