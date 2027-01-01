// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Reads the Mac's clipboard, and puts a Space's text on it so that the text can be removed again
//! (PO-10).
//!
//! This is the Rust half of `clipboard.m`. A text that SealedOff writes carries a mark, and only a
//! text with that mark is ever cleared: what the user copied on the Mac stays.
//!
//! Where it fits:
//! - `tomac.rs` re-exports everything public here, and callers use it from there.
//! - `crates/desktop-macos/src/to_mac.rs` writes a Space's text after the user's yes, and clears
//!   it. The app writes secrets with it, such as the recovery key, in its `waysin.rs`.

#[cfg(feature = "self-test")]
use crate::cstr::cstr;
use crate::cstr::taken;
use std::ffi::c_char;

/// Uses the clipboard called `name` instead of the Mac's own from now on. Tests never touch the
/// user's.
#[cfg(feature = "self-test")]
pub fn use_test_clipboard(name: &str) {
    let name = cstr(name);
    // SAFETY: a C string that outlives the call, which copies it.
    unsafe { so_pb_use(name.as_ptr()) }
}

/// Returns the clipboard's change count, which grows with every copy on the Mac. It does not wait
/// for another thread that is reading the clipboard, and may then be the count of a moment ago.
pub fn pasteboard_count() -> i64 {
    so_wh_pasteboard_count()
}

/// Returns the clipboard's text, if it has any.
pub fn pasteboard_text() -> Option<String> {
    // SAFETY: a string made for this call, or null; it is copied, wiped and freed once.
    unsafe { taken(so_wh_pasteboard_text()) }
}

/// A text that SealedOff put on the clipboard: the change count after it was written, and its mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Written {
    pub count: i64,
    pub(crate) mark: u64,
}

/// Puts `text` on the clipboard with the number `mark`, for this Mac only. Returns `None` if the
/// Mac refused, or if `text` is not UTF-8.
pub fn put(text: &[u8], mark: u64) -> Option<Written> {
    // SAFETY: `text` and its length, read and copied before the call returns.
    let count = unsafe { so_pb_put(text.as_ptr(), text.len() as u64, mark) };
    (count >= 0).then_some(Written { count, mark })
}

impl Written {
    /// Returns whether the clipboard still holds this text.
    pub fn is_there(&self) -> bool {
        so_pb_is_ours(self.count, self.mark) != 0
    }
    /// Clears this text and returns the clipboard's new change count. Anything else that is on the
    /// clipboard by now stays, and the result is `None`.
    pub fn clear(&self) -> Option<i64> {
        let count = so_pb_clear(self.count, self.mark);
        (count >= 0).then_some(count)
    }
}

/// Returns whether the clipboard holds text, without reading it.
pub fn has_text() -> bool {
    so_pb_has_text() != 0
}

/// Returns whether the clipboard holds a text that was put there with the number `mark`.
pub fn has_mark(mark: u64) -> bool {
    so_pb_has_mark(mark) != 0
}

/// Clears a text left by a SealedOff that ended without clearing. Returns whether there was one.
pub fn clear_left() -> bool {
    so_pb_clear_left() != 0
}

// SAFETY: these functions are in `clipboard.m`, with the same types. A `safe` one takes no pointer
// it could use wrongly, and may be called on any thread.
unsafe extern "C" {
    #[cfg(feature = "self-test")]
    fn so_pb_use(name: *const c_char);
    fn so_pb_put(text: *const u8, len: u64, mark: u64) -> i64;
    safe fn so_pb_is_ours(count: i64, mark: u64) -> i32;
    safe fn so_pb_clear(count: i64, mark: u64) -> i64;
    safe fn so_pb_has_text() -> i32;
    safe fn so_pb_has_mark(mark: u64) -> i32;
    safe fn so_pb_clear_left() -> i32;
    safe fn so_wh_pasteboard_count() -> i64;
    safe fn so_wh_pasteboard_text() -> *mut c_char;
}
