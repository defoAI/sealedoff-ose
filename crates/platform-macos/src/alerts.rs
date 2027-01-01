// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Asks the user questions in the Mac's own alerts, one at a time, and ends them all when the Mac
//! locks.
//!
//! This is the Rust half of `alerts.m`, which shows the alerts. They stop SealedOff's other windows
//! until they are answered. Return never says yes. Every function here may be called on any thread,
//! and returns only when the user has answered, except [`end_questions`].
//!
//! Where it fits:
//! - `apps/front.rs` has the same functions, and brings SealedOff in front of a Space's app first.
//!   Most callers use those: `crates/desktop-macos` for pastes and sends, and the app for updates.
//! - `crates/desktop-macos/src/to_mac.rs` calls [`end_questions`].
//! - `question.rs` has the question that does not stop the app.

use crate::cstr::cstr;
use std::ffi::{c_char, CString};

/// Asks a question; returns true for `yes`.
pub fn ask(title: &str, body: &str, yes: &str, no: &str) -> bool {
    answer(title, body, yes, no) == Some(true)
}

/// Asks a question; returns what the user answered, or `None` if [`end_questions`] ended it, or if
/// another window kept the yes button off until they said no. That is as good as a no, but says nothing about what the user wants.
pub fn answer(title: &str, body: &str, yes: &str, no: &str) -> Option<bool> {
    crate::guard::words();
    let (t, b, y, n) = (cstr(title), cstr(body), cstr(yes), cstr(no));
    // SAFETY: C strings that outlive the call, which copies them.
    match unsafe { so_wh_ask(t.as_ptr(), b.as_ptr(), y.as_ptr(), n.as_ptr()) } {
        1 => Some(true),
        0 => Some(false),
        _ => None,
    }
}

/// Ends every question that is up or waits for its turn, because the Mac locks. Returns at once.
pub fn end_questions() {
    so_wh_end_questions()
}

/// Brings the question that is up to the front again, if there is one, for a user who lost sight of
/// it. Returns at once.
pub fn show_question() {
    so_wh_show_question();
    crate::question::show_again();
}

/// Tells the user something, with one button. Returns when the user has pressed it.
pub fn tell(title: &str, body: &str, ok: &str) {
    ask(title, body, ok, "");
}

/// Returns whether the yes button of the question that is up is on, and presses it if `press`.
/// Returns `None` if no question is up. Not on the main thread.
#[cfg(feature = "self-test")]
pub fn question_yes(press: bool) -> Option<bool> {
    match so_wh_question_button(0, press as i32) {
        -1 => None,
        on => Some(on == 1),
    }
}

/// Presses the button for no of the question that is up. Returns whether there was one. Not on the
/// main thread.
#[cfg(feature = "self-test")]
pub fn question_no() -> bool {
    so_wh_question_button(1, 1) == 1
}

/// One line of [`ask_ticks`], with its checkbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tick {
    pub line: String,
    /// The checkbox starts ticked.
    pub on: bool,
    /// The user can't change the checkbox.
    pub fixed: bool,
    /// Saying yes to this line erases something.
    pub erases: bool,
}

/// What the user answered to [`ask_ticks`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ticked {
    Yes,
    /// The middle button (*Tonight*).
    Later,
    No,
    /// [`end_questions`] ended it. As good as a no, but not the user's.
    Ended,
}

/// The titles of [`ask_ticks`]'s buttons.
pub struct TickWords<'a> {
    pub yes: &'a str,
    /// The title of the yes button while a ticked line erases something.
    pub yes_erasing: &'a str,
    /// The middle button; empty leaves it out.
    pub later: &'a str,
    pub no: &'a str,
}

/// Everything [`ask_ticks`] shows, as C strings, which live as long as this value.
struct Sheet {
    title: CString,
    body: CString,
    lines: Vec<CString>,
    /// One byte for each line. Bit 0: ticked. Bit 1: can't be changed. Bit 2: erases something.
    states: Vec<u8>,
    /// Yes, yes while something is erased, later, no.
    buttons: [CString; 4],
}

impl Sheet {
    /// Converts the words and checkboxes for C.
    fn of(title: &str, body: &str, ticks: &[Tick], words: &TickWords) -> Sheet {
        Sheet {
            title: cstr(title),
            body: cstr(body),
            lines: ticks.iter().map(|t| cstr(&t.line)).collect(),
            states: ticks
                .iter()
                .map(|t| t.on as u8 | (t.fixed as u8) << 1 | (t.erases as u8) << 2)
                .collect(),
            buttons: [words.yes, words.yes_erasing, words.later, words.no].map(cstr),
        }
    }

    /// Returns pointers to the lines, valid as long as `self` is.
    fn lines(&self) -> Vec<*const c_char> {
        self.lines.iter().map(|l| l.as_ptr()).collect()
    }
}

/// Draws the question of [`ask_ticks`] into a PNG at `path` without showing or asking it, for tests
/// and a look by eye. Returns whether the file was written.
#[cfg(feature = "self-test")]
pub fn ask_ticks_picture(
    title: &str,
    body: &str,
    ticks: &[Tick],
    words: &TickWords,
    path: &std::path::Path,
) -> bool {
    let sheet = Sheet::of(title, body, ticks, words);
    let (lines, path) = (sheet.lines(), cstr(&path.to_string_lossy()));
    let [yes, erasing, later, no] = &sheet.buttons;
    // SAFETY: C strings and as many lines and states as it is told, all outliving the call.
    unsafe {
        so_wh_ask_ticks_picture(
            sheet.title.as_ptr(),
            sheet.body.as_ptr(),
            lines.as_ptr(),
            sheet.states.as_ptr(),
            lines.len() as u32,
            yes.as_ptr(),
            erasing.as_ptr(),
            later.as_ptr(),
            no.as_ptr(),
            path.as_ptr(),
        ) == 0
    }
}

/// Asks a question with a checkbox for each line (UP-13). Returns the answer, and which lines were
/// ticked when it was given. Return presses nothing, and Escape means no.
pub fn ask_ticks(
    title: &str,
    body: &str,
    ticks: &[Tick],
    words: &TickWords,
) -> (Ticked, Vec<bool>) {
    crate::guard::words();
    let mut sheet = Sheet::of(title, body, ticks, words);
    let lines = sheet.lines();
    let [yes, erasing, later, no] = &sheet.buttons;
    // SAFETY: C strings and as many lines and states as it is told, all outliving the call; the
    // states are written, and nothing else looks at them meanwhile.
    let answer = unsafe {
        so_wh_ask_ticks(
            sheet.title.as_ptr(),
            sheet.body.as_ptr(),
            lines.as_ptr(),
            sheet.states.as_mut_ptr(),
            lines.len() as u32,
            yes.as_ptr(),
            erasing.as_ptr(),
            later.as_ptr(),
            no.as_ptr(),
        )
    };
    let answer = match answer {
        1 => Ticked::Yes,
        2 => Ticked::Later,
        0 => Ticked::No,
        _ => Ticked::Ended,
    };
    (answer, sheet.states.iter().map(|s| *s == 1).collect())
}

// SAFETY: these functions are in `alerts.m`, with the same types. A `safe` one takes no pointer it
// could use wrongly, and goes to the main thread itself when it needs it.
unsafe extern "C" {
    safe fn so_wh_end_questions();
    safe fn so_wh_show_question();
    #[cfg(feature = "self-test")]
    safe fn so_wh_question_button(no: i32, press: i32) -> i32;
    fn so_wh_ask_ticks(
        title: *const c_char,
        body: *const c_char,
        lines: *const *const c_char,
        ticks: *mut u8,
        n: u32,
        yes: *const c_char,
        yes_erasing: *const c_char,
        middle: *const c_char,
        no: *const c_char,
    ) -> i32;
    #[cfg(feature = "self-test")]
    fn so_wh_ask_ticks_picture(
        title: *const c_char,
        body: *const c_char,
        lines: *const *const c_char,
        ticks: *const u8,
        n: u32,
        yes: *const c_char,
        yes_erasing: *const c_char,
        middle: *const c_char,
        no: *const c_char,
        path: *const c_char,
    ) -> i32;
    fn so_wh_ask(
        title: *const c_char,
        body: *const c_char,
        yes: *const c_char,
        no: *const c_char,
    ) -> i32;
}
