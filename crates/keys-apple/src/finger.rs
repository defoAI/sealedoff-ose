// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Asks for one finger on Touch ID, for one thing that an assistant wants to do.
//!
//! A program could claim that Touch ID succeeded. So the answer is proved: a new random value is
//! encrypted for a key that the Secure Enclave opens only for an enrolled finger, and it must come
//! back decrypted. The Mac's password does not open this key, and nor does a finger that is
//! enrolled later. Nothing that is returned could stand in for the finger another time.
//!
//! How it works:
//! 1. [`FingerKey::make`] makes the key once, and the app keeps its blob in a sealed record.
//! 2. [`Finger`] is one request. It can be asked once, and any thread can take its dialog down.
//! 3. [`FingerKey::ask`] shows the dialog, waits, and checks the value that comes back.
//!
//! Where it fits:
//! - Used by `crates/host/src/control`, when an assistant connects and when the user approves a
//!   change.
//! - The calls to the chip and to Touch ID are in `se.swift`, and the shared functions for keys in
//!   `se.rs`.

use crate::se::{call, needs_its_person, new_key, public_of, wrap_for, Presence};
use sealedoff_hypervisor::PlatformError;
use std::ffi::CString;
use std::sync::Arc;

// Defined in `se.swift`. A request is a number that the Swift side looks up under a lock, so a
// number that is no longer valid, or never was, is only refused. For pointers the rules are those
// in `se.rs`.
extern "C" {
    fn sose_finger_new() -> u64;
    fn sose_finger_end(id: u64);
    fn sose_finger_unwrap(
        id: u64,
        blob: *const u8,
        blob_len: usize,
        reason: *const std::ffi::c_char,
        wrapped: *const u8,
        wrapped_len: usize,
        out: *mut u8,
        len: *mut usize,
    ) -> i32;
}

/// A Secure Enclave key that only an enrolled finger opens. Its blob is not secret, but it must be
/// kept in a sealed record, because another program could put a key of its own in its place.
#[derive(Clone)]
pub struct FingerKey {
    blob: Vec<u8>,
    public: Vec<u8>,
}

/// One request for a finger. It can be asked once, and its copies stand for the same request. When
/// the last copy is dropped, its dialog is taken down.
#[derive(Clone)]
pub struct Finger(Arc<Held>);

/// The number of a request on the Swift side. Dropping it ends the request.
struct Held(u64);

impl Drop for Held {
    fn drop(&mut self) {
        // SAFETY: the call takes a number, which it looks up under a lock. Ending a request twice
        // does nothing.
        unsafe { sose_finger_end(self.0) }
    }
}

impl Default for Finger {
    fn default() -> Self {
        // SAFETY: the call takes nothing and returns a number.
        Self(Arc::new(Held(unsafe { sose_finger_new() })))
    }
}

impl Finger {
    /// Takes the dialog down, or keeps it from being shown.
    pub fn take_down(&self) {
        // SAFETY: the call takes a number, which it looks up under a lock. Ending a request twice
        // does nothing.
        unsafe { sose_finger_end(self.0 .0) }
    }
}

impl FingerKey {
    /// Makes a new key for the fingers that are enrolled now. Asks the user nothing. Fails on a Mac
    /// without Touch ID or without an enrolled finger.
    pub fn make() -> Result<Self, PlatformError> {
        Self::load(new_key(Presence::FingersNow)?)
    }

    /// Returns the key whose blob is `blob`. Fails with `KeyGone` if the key was made by another
    /// Mac, or would open without the user.
    pub fn load(blob: Vec<u8>) -> Result<Self, PlatformError> {
        if !needs_its_person(&blob) {
            return Err(PlatformError::KeyGone);
        }
        let public = public_of(&blob)?;
        Ok(Self { blob, public })
    }

    /// Returns the key's blob, to keep and [`load`](Self::load) again.
    pub fn blob(&self) -> &[u8] {
        &self.blob
    }

    /// Shows the Touch ID dialog with the sentence `reason`, and waits for the user. Returns `Ok`
    /// only for an enrolled finger.
    ///
    /// Fails with `Cancelled` if the user said no or the dialog was taken down, and with `KeyGone`
    /// if the enrolled fingers have changed since the key was made.
    pub fn ask(&self, finger: &Finger, reason: &str) -> Result<(), PlatformError> {
        // A new random value, encrypted for the key.
        let mut fresh = [0u8; 32];
        getrandom::fill(&mut fresh).map_err(|e| PlatformError::Backend(e.to_string()))?;
        let wrapped = wrap_for(&self.public, &fresh)?;
        let reason = CString::new(reason.replace('\0', " ")).unwrap_or_default();
        // SAFETY: each pointer is passed with the length of its own slice, `reason` ends in a NUL
        // and outlives the call, and `o` and `l` are from `call`.
        let back = call("finger", |o, l| unsafe {
            sose_finger_unwrap(
                finger.0 .0,
                self.blob.as_ptr(),
                self.blob.len(),
                reason.as_ptr(),
                wrapped.as_ptr(),
                wrapped.len(),
                o,
                l,
            )
        });
        // Only the same value proves that the chip opened it.
        match back {
            Ok(b) if b[..] == fresh => Ok(()),
            Ok(_) | Err(PlatformError::Locked) => Err(PlatformError::KeyGone),
            Err(e) => Err(e),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Prints why a test did not run, directly to the error output: the test harness shows nothing
    /// that a passing test prints.
    fn not_run(why: &str) {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "NOT RUN: {why}");
    }

    /// A request that was taken down is refused at once, without a dialog on the screen, and so is
    /// a second use of it. Runs only on a Mac with an enrolled finger.
    #[test]
    fn a_request_taken_down_opens_nothing() {
        let Ok(key) = FingerKey::make() else {
            return not_run("this Mac has no Touch ID with a finger enrolled");
        };
        let f = Finger::default();
        f.take_down();
        let t = std::time::Instant::now();
        assert!(matches!(
            key.ask(&f, "a test"),
            Err(PlatformError::Cancelled)
        ));
        assert!(matches!(
            key.ask(&f, "a second use"),
            Err(PlatformError::Cancelled)
        ));
        assert!(t.elapsed().as_secs() < 2);
    }

    /// A key that opens without the user is never accepted as a finger's key.
    #[test]
    fn a_key_that_asks_nobody_is_refused() {
        let open = match new_key(Presence::Nobody) {
            Err(PlatformError::Backend(why)) if why.contains("no Secure Enclave") => {
                return not_run(&why)
            }
            made => made.unwrap(),
        };
        assert!(matches!(FingerKey::load(open), Err(PlatformError::KeyGone)));
        assert!(FingerKey::load(vec![1, 2, 3]).is_err());
    }
}
