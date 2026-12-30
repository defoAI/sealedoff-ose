// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs the engine as a program of the Mac: its run loop, the icon in the menu bar, and the app
//! around it.
//!
//! This is the Rust half of `run.m`.
//!
//! Where it fits:
//! - `crates/host/src/engine/mod.rs` calls [`ready`] and then [`run`]. `alwayson.rs` beside it draws
//!   the icon.

use crate::cstr::cstr;
use std::ffi::{c_char, c_void};
use std::sync::OnceLock;

/// What the Mac tells the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Told {
    /// Quit was asked. The answer says whether the program may end.
    MayEnd,
    /// The program was opened while it ran.
    OpenedAgain,
    /// The program ends when this returns.
    Ending,
}

/// The handler set with [`ready`].
static TOLD: OnceLock<Box<dyn Fn(Told) -> bool + Send + Sync>> = OnceLock::new();
/// The handler for a press on the icon.
static PRESSED: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

/// Called by `run.m` on the main thread.
extern "C" fn told(what: i32) -> i32 {
    let what = match what {
        1 => Told::MayEnd,
        2 => Told::OpenedAgain,
        _ => Told::Ending,
    };
    TOLD.get().is_none_or(|f| f(what)).into()
}

/// Called by `run.m` on the main thread.
extern "C" fn pressed() {
    if let Some(f) = PRESSED.get() {
        f();
    }
}

/// Makes the program ready to draw. Main thread only, once, before anything is drawn. `then` is
/// called on the main thread for what the Mac tells it; its answer counts for [`Told::MayEnd`].
pub fn ready(then: impl Fn(Told) -> bool + Send + Sync + 'static) {
    let first = TOLD.set(Box::new(then)).is_ok();
    assert!(first, "the program is made ready once");
    // SAFETY: the main thread, as this function asks of its caller, and a function that lives as
    // long as the program.
    unsafe { so_run_ready(told) }
}

/// Runs until the program ends. Main thread only.
pub fn run() {
    // SAFETY: the main thread, as this function asks of its caller.
    unsafe { so_run() }
}

/// Runs `f` on the main thread, soon. Any thread.
pub fn on_main(f: impl FnOnce() + Send + 'static) {
    /// What crosses to the main thread: a closure of any size behind one pointer.
    type Work = Box<dyn FnOnce() + Send>;
    /// Takes the closure back and runs it.
    extern "C" fn go(with: *mut c_void) {
        // SAFETY: the pointer that `on_main` made below. It is taken back once, because the Mac runs
        // each piece of work once.
        let f = unsafe { Box::from_raw(with.cast::<Work>()) };
        f();
    }
    let work: Box<Work> = Box::new(Box::new(f));
    // SAFETY: `go` takes back exactly what is given here.
    unsafe { so_on_main(go, Box::into_raw(work).cast()) }
}

/// Makes the icon in the menu bar. Main thread only. Every press on it calls `then`, by the pointer,
/// the keyboard or VoiceOver. Only the first call counts.
pub fn make_icon(then: impl Fn() + Send + Sync + 'static) {
    if PRESSED.set(Box::new(then)).is_ok() {
        // SAFETY: the main thread, as this function asks of its caller.
        unsafe { so_item_make(pressed) }
    }
}

/// Draws the icon from `png`, black on clear, and gives it the words `says`. Main thread only.
pub fn dress_icon(png: &[u8], says: &str) {
    let says = cstr(says);
    // SAFETY: both outlive the call, which copies them, and the length is that of `png`.
    unsafe { so_item_dress(png.as_ptr().cast(), png.len(), says.as_ptr()) }
}

/// Opens the app that this program is inside of, or brings it to the front. Any thread. Returns
/// whether there is one: a development build of the engine is in no app.
pub fn open_app_around() -> bool {
    so_open_app_around() != 0
}

// SAFETY: these functions are in `run.m`, with the same types.
unsafe extern "C" {
    fn so_run_ready(told: extern "C" fn(i32) -> i32);
    fn so_run();
    fn so_on_main(f: extern "C" fn(*mut c_void), with: *mut c_void);
    fn so_item_make(pressed: extern "C" fn());
    fn so_item_dress(png: *const c_void, len: usize, says: *const c_char);
    safe fn so_open_app_around() -> i32;
}
