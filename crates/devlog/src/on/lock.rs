// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The mutex around the engine's state, which logs long waits and long holds.
//!
//! Nearly everything the engine does needs this lock, so nothing slow may be done while it is held.
//! In a build with the log, the lock names the places in the code that broke this rule.
//!
//! How it works:
//! 1. [`Lock::lock`] tries to lock at once. If the lock is held, it notes who holds it, waits, and
//!    logs a long wait.
//! 2. The [`LockGuard`] unlocks when it is dropped, and logs a long hold.
//!
//! Where it fits:
//! - The app keeps the engine behind this lock. In a build without the log, `../lib.rs` puts the
//!   standard mutex in its place.
//! - The watchdog in `spans.rs` also reports a wait that does not end.

use super::lock;
use super::spans::{begin, going};
use crate::ms;
use std::panic::Location;
use std::sync::{LockResult, Mutex, MutexGuard, PoisonError, TryLockError, TryLockResult};
use std::time::{Duration, Instant};

/// A line is written for a wait of at least `WAITED` and for a hold of at least `HELD`.
const WAITED: Duration = Duration::from_millis(50);
const HELD: Duration = Duration::from_millis(100);

/// A mutex that is used like the standard one, and logs who waited long for it, who held it
/// meanwhile, and who held it for long.
pub struct Lock<T> {
    inner: Mutex<T>,
    /// The place in the code that holds the lock now, and since when.
    holder: Mutex<Option<(&'static Location<'static>, Instant)>>,
}

/// Access to what a [`Lock`] protects. Dropping it unlocks the mutex, and logs a long hold.
pub struct LockGuard<'a, T> {
    // An `Option`, so that `drop` can unlock the mutex before it writes the line about it.
    guard: Option<MutexGuard<'a, T>>,
    lock: &'a Lock<T>,
    /// The place in the code that locked it.
    at: &'static Location<'static>,
    /// When it was locked.
    since: Instant,
}

impl<T> Lock<T> {
    /// Makes an unlocked mutex around `value`.
    pub fn new(value: T) -> Self {
        Lock {
            inner: Mutex::new(value),
            holder: Mutex::new(None),
        }
    }

    /// Records that the code at `at` holds the lock from now on, and returns the guard for it.
    fn held<'a>(
        &'a self,
        guard: MutexGuard<'a, T>,
        at: &'static Location<'static>,
    ) -> LockGuard<'a, T> {
        let since = Instant::now();
        *lock(&self.holder) = Some((at, since));
        LockGuard {
            guard: Some(guard),
            lock: self,
            at,
            since,
        }
    }

    /// Locks if the mutex is free, and returns at once if it is not, like the standard mutex.
    #[track_caller]
    pub fn try_lock(&self) -> TryLockResult<LockGuard<'_, T>> {
        let at = Location::caller();
        match self.inner.try_lock() {
            Ok(g) => Ok(self.held(g, at)),
            Err(TryLockError::WouldBlock) => Err(TryLockError::WouldBlock),
            Err(TryLockError::Poisoned(p)) => Err(TryLockError::Poisoned(PoisonError::new(
                self.held(p.into_inner(), at),
            ))),
        }
    }

    /// Locks like the standard mutex. A long wait is logged, with the places in the code that
    /// waited and that held the lock.
    #[track_caller]
    pub fn lock(&self) -> LockResult<LockGuard<'_, T>> {
        let at = Location::caller();
        let asked = Instant::now();
        // If the mutex is held, wait for it. The watchdog knows about the wait meanwhile.
        let got = match self.inner.try_lock() {
            Ok(g) => Ok(g),
            Err(TryLockError::Poisoned(p)) => Err(p),
            Err(TryLockError::WouldBlock) => {
                let by = (*lock(&self.holder)).map_or("?".to_string(), |(l, _)| l.to_string());
                let id = begin(
                    "lock",
                    "-",
                    format!("{at} waits for the engine lock, held by {by}"),
                );
                let got = self.inner.lock();
                lock(going()).remove(&id);
                if asked.elapsed() >= WAITED {
                    crate::event!(
                        Warn,
                        "lock",
                        "-",
                        "{at} waited for the engine lock, held by {by} took={}",
                        ms(asked.elapsed())
                    );
                }
                got
            }
        };
        // Note who holds it now. A mutex that was held during a panic is still handed out, as an
        // error.
        match got {
            Ok(g) => Ok(self.held(g, at)),
            Err(p) => Err(PoisonError::new(self.held(p.into_inner(), at))),
        }
    }
}

impl<T> std::ops::Deref for LockGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.guard.as_ref().expect("held until dropped")
    }
}

impl<T> std::ops::DerefMut for LockGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        self.guard.as_mut().expect("held until dropped")
    }
}

impl<T> Drop for LockGuard<'_, T> {
    fn drop(&mut self) {
        *lock(&self.lock.holder) = None;
        drop(self.guard.take());
        let held = self.since.elapsed();
        if held >= HELD {
            crate::event!(
                Info,
                "lock",
                "-",
                "{} held the engine lock took={}",
                self.at,
                ms(held)
            );
        }
    }
}
