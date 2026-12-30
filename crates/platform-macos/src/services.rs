// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Passes on the files that the user sends with *Send to a Space…* in Finder's menu.
//!
//! This is the Rust half of `services.m`, which receives them from macOS.
//!
//! Where it fits:
//! - The app calls [`take_files`] once at its start, in `crates/host/src/engine/mod.rs`, and then
//!   asks the user which Space the files go to.

use std::path::PathBuf;
use std::sync::OnceLock;

/// The handler for the files.
type Take = Box<dyn Fn(Vec<PathBuf>) + Send + Sync>;
/// The handler set with [`take_files`].
static TAKE: OnceLock<Take> = OnceLock::new();

/// Called by `services.m` with `len` bytes: paths, each with a zero byte after it. Only absolute
/// paths are passed on.
extern "C" fn on_files(paths: *const u8, len: usize) {
    use std::os::unix::ffi::OsStrExt;
    if paths.is_null() {
        return;
    }
    // SAFETY: `len` bytes that live to the end of this call (`services.m`), and not null.
    let all = unsafe { std::slice::from_raw_parts(paths, len) };
    let list = all
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| PathBuf::from(std::ffi::OsStr::from_bytes(p)))
        .filter(|p| p.is_absolute())
        .collect();
    if let Some(take) = TAKE.get() {
        take(list);
    }
}

/// Sets the handler for files from Finder. Main thread only. Only the first call counts.
pub fn take_files(then: impl Fn(Vec<PathBuf>) + Send + Sync + 'static) {
    if TAKE.set(Box::new(then)).is_ok() {
        // SAFETY: this runs once, and on the main thread, as this function requires of its caller.
        unsafe { so_services(on_files) }
    }
}

// SAFETY: this function is in `services.m`, with the same types.
unsafe extern "C" {
    fn so_services(cb: extern "C" fn(*const u8, usize));
}
