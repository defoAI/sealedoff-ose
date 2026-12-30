// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Converts text on its way to C and back.
//!
//! Where it fits:
//! - Every Rust file of this crate that hands text to its Objective-C half uses [`cstr`]; those
//!   that get text back use [`taken`].

use std::ffi::{c_char, CString};
use zeroize::Zeroize;

/// Returns `s` as a C string.
///
/// C text ends at the first NUL. A NUL inside `s` becomes U+FFFD, the sign for an unreadable
/// character, so that nothing after it is cut off unnoticed.
pub(crate) fn cstr(s: &str) -> CString {
    CString::new(s.replace('\0', "\u{FFFD}")).expect("no NUL is left")
}

/// Takes over a string that C code allocated: copies its text, wipes it and frees it. Returns
/// `None` for NULL.
///
/// # Safety
///
/// `p` is NULL, or a string from `malloc` that ends in a NUL and that nothing else frees or uses.
pub(crate) unsafe fn taken(p: *mut c_char) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let len = libc::strlen(p);
    let bytes = std::slice::from_raw_parts_mut(p.cast::<u8>(), len);
    let s = String::from_utf8_lossy(bytes).into_owned();
    // The string may be the user's text or a key.
    bytes.zeroize();
    libc::free(p.cast());
    Some(s)
}
