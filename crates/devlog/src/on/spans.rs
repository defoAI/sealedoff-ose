// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Times work that takes a while, and reports work that does not end.
//!
//! Something that hangs never writes how long it took. So everything that begins is also kept in a
//! table, which a watchdog looks through once a second.
//!
//! How it works:
//! 1. [`Span::new`] writes a line and puts the work in the table.
//! 2. [`Span::step`] and [`Span::end`] write lines with the time taken. The span leaves the table
//!    when it is dropped.
//! 3. [`watchdog`] reports what is still in the table after 10 s, then after 20 s, 40 s and so on.
//!
//! Where it fits:
//! - Other crates begin a span with `sealedoff_devlog::span`. `mod.rs` starts the watchdog's
//!   thread.
//! - `lock.rs` also puts long waits for the engine's lock in the table.

use super::lock;
use crate::ms;
use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How long something runs before the watchdog first reports it; the time doubles after each
/// report.
const STILL: Duration = Duration::from_secs(10);

/// Work that has begun and not ended.
pub(super) struct Going {
    area: &'static str,
    space: String,
    what: String,
    /// The last step it finished.
    after: String,
    began: Instant,
    /// How long the work has to run before the watchdog reports it again.
    next: Duration,
}

/// Returns the table of everything that is going on, by the number [`begin`] gave it.
pub(super) fn going() -> &'static Mutex<HashMap<u64, Going>> {
    static G: OnceLock<Mutex<HashMap<u64, Going>>> = OnceLock::new();
    G.get_or_init(Mutex::default)
}

/// Records for the watchdog that something began. Returns its number in [`going`].
pub(super) fn begin(area: &'static str, space: &str, what: String) -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let g = Going {
        area,
        space: space.to_string(),
        what,
        after: String::new(),
        began: Instant::now(),
        next: STILL,
    };
    lock(going()).insert(id, g);
    id
}

/// Reports work that has not ended, looking once a second. It never returns, and runs on a thread
/// of its own.
pub(super) fn watchdog() {
    loop {
        std::thread::sleep(Duration::from_secs(1));
        let mut late = Vec::new();
        for g in lock(going()).values_mut() {
            if g.began.elapsed() >= g.next {
                g.next *= 2;
                let after = match g.after.as_str() {
                    "" => String::new(),
                    a => format!(", last: {a}"),
                };
                let what = format!(
                    "{}: still going{after} for={}",
                    g.what,
                    ms(g.began.elapsed())
                );
                late.push((g.area, g.space.clone(), what));
            }
        }
        for (area, space, what) in late {
            crate::event!(Warn, area, &space, "{what}");
        }
    }
}

/// Work that is being timed: see [`crate::span`].
pub struct Span {
    /// Its number in the table of [`going`].
    id: u64,
    area: &'static str,
    space: String,
    what: String,
    began: Instant,
    /// When the last step ended.
    step: Instant,
    /// Whether [`Span::end`] was called.
    ended: bool,
}

impl Span {
    /// Begins a span and writes a line about it. Another line, with the time it took, follows when
    /// the span ends or is dropped.
    pub(crate) fn new(area: &'static str, space: &str, what: String) -> Span {
        crate::event!(Info, area, space, "{what}: begins");
        let now = Instant::now();
        Span {
            id: begin(area, space, what.clone()),
            area,
            space: space.to_string(),
            what,
            began: now,
            step: now,
            ended: false,
        }
    }

    /// Logs that `done` has just happened, with the time since the step before it.
    pub fn step(&mut self, done: &str) {
        let took = ms(self.step.elapsed());
        self.step = Instant::now();
        if let Some(g) = lock(going()).get_mut(&self.id) {
            g.after = done.to_string();
        }
        crate::event!(
            Info,
            self.area,
            &self.space,
            "{}: {done} took={took}",
            self.what
        );
    }

    /// Ends the span, with `error` if it failed. A span that is dropped without this call is logged
    /// as left early.
    pub fn end<E: fmt::Display>(mut self, error: Option<&E>) {
        self.ended = true;
        let took = ms(self.began.elapsed());
        match error {
            None => crate::event!(
                Info,
                self.area,
                &self.space,
                "{}: done took={took}",
                self.what
            ),
            Some(e) => crate::event!(
                Warn,
                self.area,
                &self.space,
                "{}: failed: {e} took={took}",
                self.what
            ),
        }
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        lock(going()).remove(&self.id);
        if !self.ended {
            let took = ms(self.began.elapsed());
            crate::event!(
                Warn,
                self.area,
                &self.space,
                "{}: left early took={took}",
                self.what
            );
        }
    }
}
