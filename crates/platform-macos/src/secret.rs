// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Shows the window in which the user types or reads a secret, and reports what they do in it.
//!
//! This is the Rust half of `secret.m`, which draws it.
//!
//! How it works:
//! 1. [`open`] takes the one place there is for such a window. A second one is refused.
//! 2. [`Window::show`] says what is in it. It is called again whenever something changes.
//! 3. [`Window::next`] waits for what the user does. The fields' texts come along, and are wiped when
//!    they are dropped.
//! 4. The window goes away when the [`Window`] is dropped, or with [`take_down`] when the Mac locks.
//!
//! Where it fits:
//! - `crates/host/src/secrets/` has the windows there are, and what each does.

use crate::cstr::cstr;
use serde::Serialize;
use std::collections::BTreeMap;
use std::ffi::{c_char, CStr};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Mutex;
use zeroize::{Zeroize, Zeroizing};

/// One row of the window. Each has an id of its own. A text that is empty takes no room.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Row {
    Title {
        id: &'static str,
        text: String,
    },
    Text {
        id: &'static str,
        text: String,
    },
    Note {
        id: &'static str,
        text: String,
    },
    Error {
        id: &'static str,
        text: String,
    },
    /// A recovery key, in large letters.
    Key {
        id: &'static str,
        text: String,
    },
    Field {
        id: &'static str,
        label: String,
        /// It shows dots, unless `shown` is set.
        secret: bool,
        shown: bool,
        mono: bool,
        /// A text to put into it.
        #[serde(skip_serializing_if = "Option::is_none")]
        value: Option<String>,
    },
    Link {
        id: &'static str,
        text: String,
    },
    /// One of several answers, each with its value and its words.
    Choice {
        id: &'static str,
        label: String,
        of: Vec<(String, String)>,
        on: String,
    },
}

/// What is in the window.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Looks {
    pub rows: Vec<Row>,
    /// The words of the main button; empty for none.
    pub ok: String,
    pub ok_on: bool,
    pub cancel: String,
    /// The engine works on it: nothing can be typed or set.
    pub busy: bool,
}

/// What the user did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Did {
    Typed,
    Ok,
    /// The window was closed, or taken down because the Mac locked.
    Cancel,
    Link(String),
    Choice(String, String),
}

/// What is in the fields, by their ids. It is wiped when it is dropped.
#[derive(Default)]
pub struct Fields(BTreeMap<String, String>);

impl Fields {
    /// Returns the text of the field `id`.
    pub fn get(&self, id: &str) -> Zeroizing<String> {
        Zeroizing::new(self.0.get(id).cloned().unwrap_or_default())
    }
}

impl Drop for Fields {
    fn drop(&mut self) {
        self.0.values_mut().for_each(Zeroize::zeroize);
    }
}

/// Where what the user does goes to. `None` while there is no window.
static TO: Mutex<Option<Sender<(Did, Fields)>>> = Mutex::new(None);

/// Reads what `secret.m` calls what was done.
fn did(what: &str) -> Did {
    match what.split_once(':') {
        Some(("link", id)) => Did::Link(id.into()),
        Some(("choice", rest)) => {
            let (id, v) = rest.split_once(':').unwrap_or((rest, ""));
            Did::Choice(id.into(), v.into())
        }
        _ if what == "ok" => Did::Ok,
        _ if what == "cancel" => Did::Cancel,
        _ => Did::Typed,
    }
}

/// Called by `secret.m` on the main thread.
extern "C" fn told(what: *const c_char, fields: *const c_char, len: usize) {
    // SAFETY: a C string and `len` bytes that live to the end of this call.
    let (what, fields) = unsafe {
        (
            CStr::from_ptr(what).to_string_lossy(),
            std::slice::from_raw_parts(fields.cast::<u8>(), len),
        )
    };
    let fields = Fields(serde_json::from_slice(fields).unwrap_or_default());
    if let Some(to) = TO.lock().unwrap().as_ref() {
        let _ = to.send((did(&what), fields));
    }
}

/// The window, for as long as this lives.
pub struct Window(Receiver<(Did, Fields)>);

/// Takes the place for a window. Returns `None` if one is open already.
pub fn open() -> Option<Window> {
    let mut to = TO.lock().unwrap();
    if to.is_some() {
        return None;
    }
    let (tx, rx) = channel();
    *to = Some(tx);
    Some(Window(rx))
}

impl Window {
    /// Shows `looks`. Any thread; the window follows soon.
    pub fn show(&self, looks: &Looks) {
        #[cfg(feature = "self-test")]
        {
            *SHOWN.lock().unwrap() = Some(looks.clone());
        }
        let json = Zeroizing::new(serde_json::to_string(looks).unwrap_or_default());
        crate::run::on_main(move || {
            // The window may have been taken down meanwhile.
            if TO.lock().unwrap().is_none() {
                return;
            }
            let mut json = cstr(&json).into_bytes_with_nul();
            // SAFETY: the main thread, and a C string that outlives the call, which copies it.
            unsafe { so_secret_show(json.as_ptr().cast(), told) }
            json.zeroize();
        });
    }

    /// Waits for what the user does next. Must not be called on the main thread.
    pub fn next(&self) -> (Did, Fields) {
        self.0.recv().unwrap_or((Did::Cancel, Fields::default()))
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        *TO.lock().unwrap() = None;
        #[cfg(feature = "self-test")]
        {
            *SHOWN.lock().unwrap() = None;
        }
        // SAFETY: the main thread.
        crate::run::on_main(|| unsafe { so_secret_close() });
    }
}

/// Ends the window that is open, as if the user had cancelled it. Any thread.
pub fn take_down() {
    if let Some(to) = TO.lock().unwrap().as_ref() {
        let _ = to.send((Did::Cancel, Fields::default()));
    }
}

/// What the window shows, for the self-tests.
#[cfg(feature = "self-test")]
static SHOWN: Mutex<Option<Looks>> = Mutex::new(None);

/// Returns what the window shows, or `None` while there is none.
#[cfg(feature = "self-test")]
pub fn seen() -> Option<Looks> {
    SHOWN.lock().unwrap().clone()
}

/// Types `text` into the field `id`. Main thread only.
#[cfg(feature = "self-test")]
pub fn type_in(id: &str, text: &str) -> bool {
    let (id, text) = (cstr(id), cstr(text));
    // SAFETY: C strings that outlive the call.
    unsafe { so_secret_type(id.as_ptr(), text.as_ptr()) != 0 }
}

/// Presses a button: `ok`, `cancel`, `link:<id>` or `choice:<id>:<value>`. Main thread only.
#[cfg(feature = "self-test")]
pub fn press(what: &str) -> bool {
    let what = cstr(what);
    // SAFETY: a C string that outlives the call.
    unsafe { so_secret_press(what.as_ptr()) != 0 }
}

/// Draws the window into a PNG at `path` without showing it. Main thread only.
#[cfg(feature = "self-test")]
pub fn picture(looks: &Looks, path: &std::path::Path) -> bool {
    let json = cstr(&serde_json::to_string(looks).unwrap_or_default());
    let path = cstr(&path.to_string_lossy());
    // SAFETY: C strings that outlive the call.
    unsafe { so_secret_picture(json.as_ptr(), path.as_ptr(), told) != 0 }
}

// SAFETY: these functions are in `secret.m`, with the same types.
unsafe extern "C" {
    fn so_secret_show(
        json: *const c_char,
        told: extern "C" fn(*const c_char, *const c_char, usize),
    );
    fn so_secret_close();
    #[cfg(feature = "self-test")]
    fn so_secret_type(id: *const c_char, text: *const c_char) -> i32;
    #[cfg(feature = "self-test")]
    fn so_secret_press(what: *const c_char) -> i32;
    #[cfg(feature = "self-test")]
    fn so_secret_picture(
        json: *const c_char,
        path: *const c_char,
        told: extern "C" fn(*const c_char, *const c_char, usize),
    ) -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_done_is_read_from_its_name() {
        assert_eq!(did("ok"), Did::Ok);
        assert_eq!(did("link:suggest"), Did::Link("suggest".into()));
        assert_eq!(
            did("choice:period:day"),
            Did::Choice("period".into(), "day".into())
        );
        assert_eq!(did("typed"), Did::Typed);
    }
}
