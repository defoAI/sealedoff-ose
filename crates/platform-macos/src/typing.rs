// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Decides what the Mac's input methods do in a Space's window, and reads the Mac's keyboard
//! layout.
//!
//! An input method composes text from several keys: Japanese, Pinyin, or an accent chosen for a
//! letter held down. This file runs in the process that shows the window. What is composed leaves
//! it in one way only, for the window it was typed in, and is neither kept nor logged.
//!
//! How it works:
//! 1. `typing.m` offers each key ([`on_press`]). The window's [`Composer`] says whether the key
//!    goes to the guest or to the input method.
//! 2. The input method's answers come in as calls ([`on_insert`], [`on_mark`] and others), and the
//!    composer turns them into a list of things to do.
//! 3. [`act`] does them: it sends keys and text on, or shows the text over the window.
//! 4. The Space reports where its cursor is ([`field`]). Without a text field nothing is composed.
//!
//! Where it fits:
//! - `typing.m` is the Objective-C half, which talks to AppKit. The rules are in `compose.rs` of
//!   `crates/window-core`.
//! - `windowhost.rs` starts it, passes on the reports about text fields, and asks for the layout
//!   ([`layout`]).

use crate::cstr::cstr;
use crate::windowhost::kind;
use sealedoff_window_core::compose::{Composer, Do, Press, Way};
use sealedoff_window_core::layout::{Layout, INSTEAD, STATES};
use sealedoff_window_core::TextField;
use std::collections::HashMap;
use std::ffi::{c_char, CStr, CString};
use std::sync::Mutex;

/// Where a window's keys and text go from here.
#[derive(Clone, Copy)]
pub(crate) struct Out {
    /// Takes a key, as if AppKit had given it: a [`kind`] and a macOS key code.
    pub key: extern "C" fn(u32, i32, u16) -> i32,
    /// Takes composed text: only [`Do::Preedit`] and [`Do::Commit`].
    pub text: fn(u32, Do),
}

/// What this file knows about all windows of this process.
#[derive(Default)]
struct Typing {
    out: Option<Out>,
    /// The state of each window whose Space has reported a text field.
    windows: HashMap<u32, Composer>,
    /// The text fields that Spaces reported and the main thread has not looked at yet.
    fields: HashMap<u32, TextField>,
    /// Whether an input method is on, and whether the Mac offers accents.
    source: (bool, bool),
}

/// The one [`Typing`]. Its lock is never held during a call to AppKit, which may call back.
static TYPING: Mutex<Option<Typing>> = Mutex::new(None);

/// Calls `f` with the state, locked.
fn typing<R>(f: impl FnOnce(&mut Typing) -> R) -> R {
    f(TYPING.lock().unwrap().get_or_insert_default())
}

/// Calls `f` with the composer of `window`, and does what it returns. Does nothing for a window
/// without one.
fn with(window: u32, f: impl FnOnce(&mut Composer) -> Vec<Do>) {
    let todo = typing(|t| t.windows.get_mut(&window).map(f));
    act(window, todo.unwrap_or_default());
}

/// Asks the composer of `window` something. Returns `None` for a window without one.
fn ask<R>(window: u32, f: impl FnOnce(&Composer) -> R) -> Option<R> {
    typing(|t| t.windows.get(&window).map(f))
}

/// Does what a composer decided for `window`, in order. Main thread.
fn act(window: u32, todo: Vec<Do>) {
    use sealedoff_window_core::keys::MacKey;
    let Some(out) = typing(|t| t.out) else { return };
    for d in todo {
        match d {
            Do::Key(MacKey::Tap(code)) => {
                (out.key)(window, kind::TAP, code);
            }
            Do::Key(MacKey::Down(code)) => {
                (out.key)(window, kind::DOWN, code);
            }
            Do::Key(_) => {}
            // SAFETY: on the main thread, where every call that leads here begins.
            Do::Discard => unsafe { so_ty_discard(window) },
            Do::Preedit { .. } | Do::Commit { .. } => {
                // For an app that cannot show the text being composed, the Mac shows it over the
                // window. Any other text clears that.
                let shown = match &d {
                    Do::Preedit { text, .. }
                        if ask(window, Composer::field) == Some(TextField::Keys) =>
                    {
                        cstr(text)
                    }
                    _ => CString::default(),
                };
                // SAFETY: a C string that outlives the call, which copies it.
                unsafe { so_ty_show(window, shown.as_ptr()) };
                (out.text)(window, d);
            }
        }
    }
}

/// Returns the text that AppKit gave.
///
/// # Safety
///
/// `s` ends in a NUL and lives as long as what comes back.
unsafe fn text<'a>(s: *const c_char) -> std::borrow::Cow<'a, str> {
    CStr::from_ptr(s).to_string_lossy()
}

/// Starts the text input, with the place that keys and text go to. Main thread, once.
pub(crate) fn init(out: Out) {
    typing(|t| t.out = Some(out));
    // SAFETY: laid out as `SOTyping`, and static: it is called for as long as the program runs.
    unsafe { so_ty_init(&CALLS) };
    source_changed();
}

/// Reads the Mac's input source again and tells every window's composer. Main thread.
pub(crate) fn source_changed() {
    let (mut method, mut accents) = (0, 0);
    // SAFETY: two numbers to write to; main thread, as this function asks of its caller.
    unsafe { so_ty_source(&mut method, &mut accents) };
    let now = (method != 0, accents != 0);
    let todo = typing(|t| {
        t.source = now;
        let all = t.windows.iter_mut();
        all.map(|(w, c)| (*w, c.set_source(now.0, now.1)))
            .collect::<Vec<_>>()
    });
    for (w, d) in todo {
        act(w, d);
    }
}

/// Reports where composed text goes in `window` now ([`sealedoff_window_core::Window::field`]). Any
/// thread.
pub(crate) fn field(window: u32, field: TextField) {
    // A cursor can move many times before the main thread is free. It is asked only once.
    let first = typing(|t| {
        let first = t.fields.is_empty();
        t.fields.insert(window, field);
        first
    });
    if first {
        so_ty_fields_soon();
    }
}

/// Forgets a window that has closed. Any thread.
pub(crate) fn gone(window: u32) {
    typing(|t| {
        t.windows.remove(&window);
        t.fields.remove(&window);
    });
}

/// Gives the reported text fields to their windows' composers. Main thread.
extern "C" fn on_fields() {
    for (window, field) in typing(|t| std::mem::take(&mut t.fields)) {
        let (todo, was, open) = typing(|t| {
            let (method, accents) = t.source;
            let c = t.windows.entry(window).or_insert_with(|| {
                let mut c = Composer::default();
                c.set_source(method, accents);
                c
            });
            let was = c.open();
            (c.set_field(field), was, c.open())
        });
        act(window, todo);
        // SAFETY: on the main thread, which `so_ty_fields_soon` asked for.
        unsafe { so_ty_field_is(window, (was != open) as i32) };
    }
}

/// Decides about a key. `chars` is what the layout types for it, and `flags` holds 1 for a repeat,
/// 2 for Command, 4 for Control and 8 for Option.
///
/// Returns 0 when the guest gets the key, 1 when the Mac's text input does ([`on_end`] follows),
/// and 2 when nobody does.
extern "C" fn on_press(window: u32, code: u16, chars: *const c_char, flags: i32) -> i32 {
    // SAFETY: a C string that lives to the end of this call (`typing.m`).
    let chars = unsafe { text(chars) };
    let p = Press {
        code,
        chars: &chars,
        repeat: flags & 1 != 0,
        command: flags & 2 != 0,
        control: flags & 4 != 0,
        option: flags & 8 != 0,
    };
    let way = typing(|t| {
        let c = t.windows.get_mut(&window)?;
        let way = c.way(&p);
        let mut first = Vec::new();
        match way {
            Way::Text => c.begin(&p),
            Way::Raw => first = c.raw(),
            Way::Nowhere => {}
        }
        Some((way, first))
    });
    match way {
        Some((Way::Text, _)) => 1,
        Some((Way::Raw, first)) => {
            act(window, first);
            0
        }
        Some((Way::Nowhere, _)) => 2,
        // The Space has reported no text field: the guest gets the key, and repeats it by itself.
        None => 2 * p.repeat as i32,
    }
}
/// The input method is done with a key; `handled` says whether it used it.
extern "C" fn on_end(window: u32, handled: i32) {
    with(window, |c| c.end(handled != 0));
}
/// The input method has final text, for `len` UTF-16 units from `at`; a negative `at` means no
/// range.
extern "C" fn on_insert(window: u32, s: *const c_char, at: i64, len: i64) {
    let range = usize::try_from(at).ok().zip(usize::try_from(len).ok());
    // SAFETY: a C string that lives to the end of this call (`typing.m`).
    let s = unsafe { text(s) };
    with(window, |c| c.insert(&s, range));
}
/// The input method shows text that is still being composed, of which `len` units from `at` are
/// selected.
extern "C" fn on_mark(window: u32, s: *const c_char, at: i64, len: i64) {
    let part = (at.max(0) as usize, len.max(0) as usize);
    // SAFETY: a C string that lives to the end of this call (`typing.m`).
    let s = unsafe { text(s) };
    with(window, |c| c.mark(&s, part));
}
/// The text being composed is final as it is.
extern "C" fn on_unmark(window: u32) {
    with(window, Composer::unmark);
}
/// The input method did not use the key, so the guest gets it.
extern "C" fn on_command(window: u32) {
    with(window, |c| {
        c.command();
        Vec::new()
    });
}
/// The user clicked in the window.
extern "C" fn on_click(window: u32) {
    with(window, Composer::click);
}
/// The window lost the keyboard.
extern "C" fn on_leave(window: u32) {
    with(window, Composer::leave);
}
/// Returns whether input methods may work in the window now: 1 or 0.
extern "C" fn is_open(window: u32) -> i32 {
    ask(window, Composer::open).unwrap_or(false) as i32
}
/// Writes four numbers: start and length of the text being composed (start -1 when there is none),
/// then of the selection.
extern "C" fn ranges(window: u32, out: *mut i64) {
    let r = ask(window, |c| {
        let (m, s) = (c.marked_range(), c.selected_range());
        let (at, len) = m.map_or((-1, 0), |(at, len)| (at as i64, len as i64));
        [at, len, s.0 as i64, s.1 as i64]
    });
    let r = r.unwrap_or([-1, 0, 0, 0]);
    // SAFETY: room for four numbers on the caller's stack (`typing.m`).
    unsafe { std::slice::from_raw_parts_mut(out, 4) }.copy_from_slice(&r);
}
/// Writes the text in a range into `out`, which has `cap` bytes, with a NUL at its end, and where
/// that text starts into `from`. Returns 0 when there is no such text or it does not fit.
extern "C" fn text_in(
    window: u32,
    at: i64,
    len: i64,
    out: *mut c_char,
    cap: usize,
    from: *mut i64,
) -> i32 {
    let range = (at.max(0) as usize, len.max(0) as usize);
    let Some((s, start)) = ask(window, |c| c.text_in(range)).flatten() else {
        return 0;
    };
    if s.len() >= cap {
        return 0;
    }
    // SAFETY: `out` has `cap` bytes, and the text with its NUL was held to them above; `from` is a
    // number of the caller's (`typing.m`).
    unsafe {
        std::ptr::copy_nonoverlapping(s.as_ptr(), out as *mut u8, s.len());
        *out.add(s.len()) = 0;
        *from = start as i64;
    }
    1
}
/// Writes the place of the text cursor: x, y, width and height in the window's pixels. Returns 0
/// when the app does not report it.
extern "C" fn cursor(window: u32, out: *mut i32) -> i32 {
    let Some(TextField::Text {
        cursor: Some(r), ..
    }) = ask(window, Composer::field)
    else {
        return 0;
    };
    let r = [r.x, r.y, r.w, r.h].map(|v| i32::try_from(v).unwrap_or(0));
    // SAFETY: room for four numbers on the caller's stack (`typing.m`).
    unsafe { std::slice::from_raw_parts_mut(out, 4) }.copy_from_slice(&r);
    1
}

/// The functions `typing.m` calls. Laid out as `SOTyping` in `typing.m`: a change needs both.
#[repr(C)]
struct Calls {
    press: extern "C" fn(u32, u16, *const c_char, i32) -> i32,
    end: extern "C" fn(u32, i32),
    insert: extern "C" fn(u32, *const c_char, i64, i64),
    mark: extern "C" fn(u32, *const c_char, i64, i64),
    unmark: extern "C" fn(u32),
    command: extern "C" fn(u32),
    click: extern "C" fn(u32),
    leave: extern "C" fn(u32),
    open: extern "C" fn(u32) -> i32,
    ranges: extern "C" fn(u32, *mut i64),
    text: extern "C" fn(u32, i64, i64, *mut c_char, usize, *mut i64) -> i32,
    cursor: extern "C" fn(u32, *mut i32) -> i32,
    fields: extern "C" fn(),
}

/// The one table of them, given to `typing.m` in [`init`].
static CALLS: Calls = Calls {
    press: on_press,
    end: on_end,
    insert: on_insert,
    mark: on_mark,
    unmark: on_unmark,
    command: on_command,
    click: on_click,
    leave: on_leave,
    open: is_open,
    ranges,
    text: text_in,
    cursor,
    fields: on_fields,
};

/// What one key types in one state: UTF-16 units, how many there are, and whether the key is a dead
/// key. Laid out as `SOTyped` in `typing.m`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Typed {
    units: [u16; 16],
    len: u8,
    dead: u8,
}

/// Reads the Mac's keyboard layout `id`: its name, and what each key types in each modifier state.
/// Main thread only.
///
/// When the Mac does not give the layout's keys, the result has only the names.
pub(crate) fn layout(id: &str, iso: bool) -> Layout {
    let c = cstr(id);
    let mut keys = vec![[Typed::default(); STATES.len()]; 128];
    let mut name = [0 as c_char; 256];
    // SAFETY: a C string and three buffers with their lengths, all outliving the call; `keys` is as
    // many rows of `STATES.len()` as it is told. Main thread, as this function asks of its caller.
    let read = unsafe {
        so_ty_layout(
            c.as_ptr(),
            STATES.as_ptr(),
            STATES.len(),
            keys.as_mut_ptr() as *mut Typed,
            keys.len(),
            name.as_mut_ptr(),
            name.len(),
        )
    } == 1;
    let mut of = |code: u16, state: usize| {
        let t = keys[code as usize][state];
        let len = (t.len as usize).min(t.units.len());
        // Half a character counts as none.
        let s = String::from_utf16(&t.units[..len]).unwrap_or_default();
        (s, t.dead != 0)
    };
    let mut l = Layout::new(id, iso, if read { Some(&mut of) } else { None });
    // A layout without a name in the Mac's menu is called by the end of its id.
    let named = |name: &[c_char], or: &str| {
        // SAFETY: zeroed before the call, which ends what it writes with a NUL.
        let s = unsafe { text(name.as_ptr()) }.into_owned();
        if s.is_empty() {
            or.to_string()
        } else {
            s
        }
    };
    l.name = named(&name, id.rsplit('.').next().unwrap_or(id));
    name.fill(0);
    // The name of the layout that is used when a Space cannot follow this one.
    let us = cstr(INSTEAD);
    // SAFETY: as above; with no states and no keys it writes the name alone.
    unsafe {
        so_ty_layout(
            us.as_ptr(),
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            0,
            name.as_mut_ptr(),
            name.len(),
        )
    };
    l.instead = named(&name, "US");
    l
}

// SAFETY: these are `typing.m`'s, with its types. A `safe` one takes no pointer it could use
// wrongly, and goes to the main thread itself when it needs it.
unsafe extern "C" {
    fn so_ty_init(calls: *const Calls);
    fn so_ty_source(method: *mut i32, accents: *mut i32);
    fn so_ty_discard(window: u32);
    fn so_ty_show(window: u32, text: *const c_char);
    safe fn so_ty_fields_soon();
    fn so_ty_field_is(window: u32, opened: i32);
    fn so_ty_layout(
        id: *const c_char,
        states: *const u8,
        states_len: usize,
        out: *mut Typed,
        keys: usize,
        name: *mut c_char,
        name_len: usize,
    ) -> i32;
}
