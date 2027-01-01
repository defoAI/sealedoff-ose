// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Takes every right away from this program, before it reads anything.
//!
//! How it works:
//! 1. Every descriptor that it was started with is closed, but for the three it needs.
//! 2. macOS's sandbox is switched on with everything denied. A connection that is open already goes on
//!    working in it; a new one can't be made. It can't be switched off again.
//!
//! Where it fits: the first thing that `crates/net-macos` (a Space's network) and `crates/git-macos` (the
//! connection to GitHub) call. The tests of both show what is left.

#![cfg(target_os = "macos")]

use std::ffi::{c_char, CStr};

extern "C" {
    // Apple documents this only for profiles of its own, but offers no other way for a program to shut
    // itself in with its own rules. If it ever fails, the program does nothing.
    fn sandbox_init(profile: *const c_char, flags: u64, error: *mut *mut c_char) -> i32;
}

/// The sandbox's rules: nothing is allowed.
const PROFILE: &CStr = c"(version 1)(deny default)";

/// Shuts this program in. Returns false if that fails; it must then end at once.
pub fn shut_in() -> bool {
    // SAFETY: only reads this process's own limit.
    let most = unsafe { libc::getdtablesize() };
    for fd in 3..most {
        // SAFETY: the program has opened nothing yet, so no part of it uses any of these descriptors. One
        // that isn't open is refused without harm.
        unsafe { libc::close(fd) };
    }
    let mut why = std::ptr::null_mut();
    // SAFETY: the profile is a constant that ends in a zero byte, and `why` a valid place for the text of
    // an error.
    unsafe { sandbox_init(PROFILE.as_ptr(), 0, &mut why) == 0 }
}
