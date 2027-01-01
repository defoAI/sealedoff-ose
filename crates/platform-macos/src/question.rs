// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Asks the user a question that stops nothing else and can be taken down: an assistant's request
//! is shown in it.
//!
//! This is the Rust half of `question.m`, which draws the question and waits for its answer.
//!
//! How it works:
//! 1. The caller reads [`ends`], and then checks that the assistant is still connected.
//! 2. [`ask`] shows the question and waits. If [`take_down`] was called since step 1, the question
//!    is not shown at all.
//!
//! Where it fits:
//! - The app asks through `crates/host/src/control/words.rs`, and takes questions down in
//!   `control/mod.rs` when the assistant's connection ends or the Mac locks.
//! - `alerts.rs` has the questions that stop the app until they are answered.

use crate::cstr::cstr;
use std::ffi::c_char;
use std::time::Duration;

// SAFETY: these functions are in `question.m`, with the same types. A `safe` one takes no pointer
// it could use wrongly, and goes to the main thread itself when it needs it.
unsafe extern "C" {
    fn so_question_ask(
        title: *const c_char,
        body: *const c_char,
        yes: *const c_char,
        no: *const c_char,
        seconds: u32,
        ends: u32,
    ) -> i32;
    safe fn so_question_ends() -> u32;
    safe fn so_question_end();
    safe fn so_question_show();
    #[cfg(feature = "self-test")]
    fn so_question_picture(
        title: *const c_char,
        body: *const c_char,
        yes: *const c_char,
        no: *const c_char,
        path: *const c_char,
    ) -> i32;
}

/// The longest a question stays up, whatever the caller asks for.
const LONGEST: Duration = Duration::from_secs(600);

/// What became of a question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Yes,
    No,
    /// The user said no, but another window had kept the yes button off all the time. That is as good
    /// as a no, but says nothing about what the user wants.
    Covered,
    /// The time ran out, or the question was taken down.
    None,
    /// Another question or a sheet was up, so this one was not shown.
    Busy,
    /// The question would not fit on the screen, so it was not shown.
    TooMuch,
}

/// Returns how often questions were taken down so far. Read it before the last check that whoever
/// asks is still there: if they leave after that, [`ask`] does not show their question.
pub fn ends() -> u32 {
    so_question_ends()
}

/// Shows a question and waits for its answer, at most `wait`. It is not shown if a question was
/// taken down since `ends` was read. Must not be called on the main thread, which would only return
/// [`Answer::Busy`].
pub fn ask(title: &str, body: &str, yes: &str, no: &str, wait: Duration, ends: u32) -> Answer {
    crate::guard::words();
    let (t, b, y, n) = (cstr(title), cstr(body), cstr(yes), cstr(no));
    let seconds = wait.min(LONGEST).as_secs() as u32;
    // SAFETY: C strings that outlive the call, which copies them.
    let answer = unsafe {
        so_question_ask(
            t.as_ptr(),
            b.as_ptr(),
            y.as_ptr(),
            n.as_ptr(),
            seconds,
            ends,
        )
    };
    answer_of(answer)
}

/// Returns the answer for a number of `question.m`.
fn answer_of(n: i32) -> Answer {
    match n {
        1 => Answer::Yes,
        0 => Answer::No,
        3 => Answer::Busy,
        4 => Answer::TooMuch,
        5 => Answer::Covered,
        _ => Answer::None,
    }
}

/// Takes the question down, if one is up. Its caller gets [`Answer::None`]. Any thread.
pub fn take_down() {
    so_question_end()
}

/// Brings the question to the front again, if one is up. Any thread.
pub(crate) fn show_again() {
    so_question_show()
}

/// Real windows for `tests/in_front.rs`, at the edge of the screen. Main thread only.
#[cfg(feature = "self-test")]
pub mod test {
    // SAFETY: the functions are in `question.m`, with the same types, and take no pointers.
    unsafe extern "C" {
        safe fn so_question_test_window(front: i32, seconds: f64) -> i32;
        safe fn so_question_test_show() -> i32;
        safe fn so_question_test_until(on: i32, seconds: f64) -> i32;
        safe fn so_question_test_press(yes: i32) -> i32;
    }
    /// Shows a window for `seconds`, in front of a question or behind it. Returns whether this Mac
    /// has a screen.
    pub fn window(front: bool, seconds: f64) -> bool {
        so_question_test_window(front as i32, seconds) == 0
    }
    /// Shows a question. Returns whether this Mac has a screen.
    pub fn show() -> bool {
        crate::guard::words();
        so_question_test_show() == 0
    }
    /// Waits until the yes button is on, or off with a line that says why. Returns whether it is.
    pub fn until(on: bool, seconds: f64) -> bool {
        so_question_test_until(on as i32, seconds) == 1
    }
    /// Presses yes or no. Returns what became of the question.
    pub fn press(yes: bool) -> super::Answer {
        super::answer_of(so_question_test_press(yes as i32))
    }
}

/// Draws a question into a PNG at `path` without showing it. Returns whether the file was written.
#[cfg(feature = "self-test")]
pub fn picture(title: &str, body: &str, yes: &str, no: &str, path: &std::path::Path) -> bool {
    let (t, b, y, n, p) = (
        cstr(title),
        cstr(body),
        cstr(yes),
        cstr(no),
        cstr(&path.to_string_lossy()),
    );
    // SAFETY: C strings that outlive the call, which copies them.
    unsafe { so_question_picture(t.as_ptr(), b.as_ptr(), y.as_ptr(), n.as_ptr(), p.as_ptr()) == 0 }
}
