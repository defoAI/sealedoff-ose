// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Gives the guard of a question its words: what the question says while a window is in its way.
//!
//! Where it fits:
//! - `guard.m` decides whether a press counts, and shows these words.
//! - `alerts.rs` and `question.rs` call [`words`] before each question, because the language can
//!   change while SealedOff runs.

use crate::cstr::cstr;
use std::ffi::c_char;

// SAFETY: the function is in `guard.m`, with the same types.
unsafe extern "C" {
    fn so_guard_words(covered: *const c_char, by: *const c_char);
    #[cfg(all(test, feature = "self-test"))]
    safe fn so_guard_check() -> i32;
}

/// Sets the words for the next question. Any thread.
pub(crate) fn words() {
    let w = sealedoff_words::Words::load();
    let (covered, by) = (
        cstr(&w.t("covered.unknown", &[])),
        cstr(&w.t("covered.by", &[("app", "{app}")])),
    );
    // SAFETY: C strings that outlive the call, which copies them.
    unsafe { so_guard_words(covered.as_ptr(), by.as_ptr()) }
}

#[cfg(all(test, feature = "self-test"))]
mod tests {
    /// A yes does not count while another program's window lies over the question, and the pointer
    /// of this Mac is not taken for one.
    #[test]
    fn a_window_over_the_question_is_found() {
        assert_eq!(super::so_guard_check(), 0);
    }
}
