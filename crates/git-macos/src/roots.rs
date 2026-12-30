// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The certificates that macOS trusts for everybody.
//!
//! A certificate that somebody added to this Mac is not among them. A company that opens its people's
//! encrypted traffic with one of its own therefore can't open this connection; the push fails instead.
//!
//! Where it fits: the engine reads them and sends them along, because the program that needs them can open
//! no file and ask no service.

use std::ffi::c_void;

#[link(name = "Security", kind = "framework")]
extern "C" {
    fn SecTrustCopyAnchorCertificates(anchors: *mut *const c_void) -> i32;
    fn SecCertificateCopyData(certificate: *const c_void) -> *const c_void;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFArrayGetCount(array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(array: *const c_void, at: isize) -> *const c_void;
    fn CFDataGetLength(data: *const c_void) -> isize;
    fn CFDataGetBytePtr(data: *const c_void) -> *const u8;
    fn CFRelease(what: *const c_void);
}

/// Returns the certificates that come with macOS, or none if it doesn't say.
pub fn of_this_mac() -> Vec<Vec<u8>> {
    let mut all = std::ptr::null();
    // SAFETY: `all` is a valid place for the array. If the call succeeds, the array is ours to release.
    if unsafe { SecTrustCopyAnchorCertificates(&mut all) } != 0 || all.is_null() {
        return Vec::new();
    }
    // SAFETY: `all` is an array until it is released below. Each index is under its count, and the array
    // keeps what is in it. The data is checked for null, is as long as it says, and is copied before it is
    // released.
    unsafe {
        let mut out = Vec::new();
        for i in 0..CFArrayGetCount(all) {
            let data = SecCertificateCopyData(CFArrayGetValueAtIndex(all, i));
            if data.is_null() {
                continue;
            }
            let (at, n) = (CFDataGetBytePtr(data), CFDataGetLength(data));
            if !at.is_null() {
                out.push(std::slice::from_raw_parts(at, n as usize).to_vec());
            }
            CFRelease(data);
        }
        CFRelease(all);
        out
    }
}
