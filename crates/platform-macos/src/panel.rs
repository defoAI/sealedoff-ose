// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Describes the sections of the menu bar panel around the clipboard's card, and reports which of
//! their buttons was pressed.
//!
//! This is the Rust half. `panel.m` draws a [`Panel`], which it gets as JSON with every word
//! already in the user's language. Neither half knows what a Space may do: the caller decides what
//! the panel says and what a button does.
//!
//! How it works:
//! 1. The caller fills a [`Panel`]. It is shown together with the card, by [`crate::tomac::show`],
//!    and brought up to date with [`more`].
//! 2. Each update carries its [shape](Panel::shape). While the shape stays the same, `panel.m`
//!    changes words and numbers in place, and no row moves under the pointer.
//! 3. A press comes back by the button's name, to the handler set with [`listen_more`].
//!
//! Where it fits:
//! - The app builds the panel in `crates/host/src/menubar/panel.rs`. The USB and microphone rows
//!   come from the app's `devices.rs` and `microphone.rs`.
//! - `crates/desktop-macos/src/to_mac.rs` shows it and passes the presses on.
//! - `tomac.rs` has the card in the middle of the panel, and re-exports everything public here.

use crate::cstr::cstr;
#[cfg(feature = "self-test")]
use crate::cstr::taken;
use serde::Serialize;
use std::ffi::{c_char, CStr, CString};
use std::sync::Mutex;

/// A colour as the panel draws it: red, green and blue, each 0 to 1.
pub(crate) type Shade = [f64; 3];

/// Converts a colour with parts of 0 to 255 into a [`Shade`].
pub fn shade(v: [u8; 3]) -> Shade {
    v.map(|x| f64::from(x) / 255.0)
}

/// The content of the panel around the clipboard's card, with every word in it.
///
/// The panel is short each time it opens; the rest of it is behind *More*. A button is known by its
/// name:
///
/// | Name | What it is or does |
/// | --- | --- |
/// | `go:<space>` | The Space's row itself |
/// | `open:<space>`, `act:<space>` | Opens a Space, starts a Space |
/// | `start` | Opens or closes the list of Spaces to start |
/// | `win:<space>:<window>` | Brings a window to the front |
/// | `see:<space>` | Opens the app's page about what is running |
/// | `sound:<space>` | The speaker button of one Space |
/// | `vol:<space>:<0 to 100>:<0 or 1>` | A volume; 1 when the user has let go of the slider |
/// | `sound-toggle`, `sound-undo`, `sound-here` | The sound of all Spaces |
/// | `today`, `updates`, `open-app` | Activity, the Updates page, the app itself |
/// | `stop-all`, `more` | *Stop all*, *More* |
/// | `quit`, `quit-yes`, `quit-no` | Quit, and the answers to its question |
/// | `dev:…`, `mic:…` | The buttons of the USB and the microphone rows |
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Panel {
    /// SealedOff's name.
    pub name: String,
    /// What is open, beside the name.
    pub status: String,
    /// The part behind *More* is shown: every Space, *Stop all* and Activity.
    pub more: bool,
    /// Who uses the microphone and who asks to, below the open Spaces; and which microphone, under
    /// Sound.
    pub microphone: Microphone,
    pub running: Running,
    /// The devices plugged into the Mac.
    pub devices: Devices,
    /// The line shown while an update waits for the user. It names no Space, and a press
    /// (`updates`) opens the Updates page. Empty: there is no such line.
    pub updates: String,
    pub today: Today,
    pub foot: Foot,
}

/// The panel's microphone rows. They are drawn like the USB rows, and their buttons start with
/// `mic:`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Microphone {
    pub title: String,
    pub rows: Vec<DeviceRow>,
    /// The number of the question that is being asked in these rows, if there is one.
    pub asks: Option<u64>,
    /// What VoiceOver reads aloud when it changes.
    pub say: String,
    /// Which microphone is used, as one line under Sound. `None` when no Space can have a
    /// microphone.
    pub picker: Option<DeviceRow>,
}

/// The panel's USB section: one row for each device that can go to a Space or is in one. Its
/// buttons start with `dev:`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Devices {
    pub title: String,
    pub rows: Vec<DeviceRow>,
    /// The text shown behind *More* when there are no rows. With no rows and no text the section is
    /// left out.
    pub empty: String,
}

/// One row of the USB section or of the microphone.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct DeviceRow {
    /// What tells the row from the others. For a USB device, the port of the Mac it is in.
    pub id: String,
    pub name: String,
    /// Where the device is, or what is being waited for.
    pub sub: String,
    /// What is asked, or what the user has to do next, one line each.
    pub body: Vec<String>,
    pub buttons: Vec<DeviceButton>,
    /// The buttons are a list to choose from, such as the Spaces the device could go to. They are
    /// drawn one under another.
    pub list: bool,
    /// What went wrong; empty when nothing did.
    pub note: String,
    /// A label beside the name, such as *New* for a device plugged in since the panel was last
    /// open. Empty: none.
    pub badge: String,
}

/// A button of such a row, or an entry in the list of Spaces to start.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct DeviceButton {
    /// The button's name, by which a press is reported.
    pub key: String,
    pub title: String,
    pub enabled: bool,
}

/// The panel's Spaces, and the sound of all of them.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Running {
    /// The heading behind *More*, and beside it how busy the Mac is.
    pub title: String,
    pub load: String,
    /// The title of *Stop all*. Empty when there is nothing to stop.
    pub stop_all: String,
    /// The sound of all Spaces together. `None` when no Space can play.
    pub sound: Option<SoundAll>,
    /// Every Space. Those with [`Row::top`] stand above the card, the others behind *More*.
    pub rows: Vec<Row>,
    /// The text shown above the card when the user has no Space at all; empty: none.
    pub empty: String,
    /// What SealedOff itself is doing, such as an update of a template. Empty when it does nothing.
    pub work: String,
    /// The button *Start a Space*, in the short panel while a Space can be started.
    pub start: Option<Start>,
}

/// The button *Start a Space*, with the list that a press on it opens.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Start {
    pub title: String,
    /// No Space is open, so this is the panel's main button and is drawn large.
    pub primary: bool,
    /// The list is open.
    pub open: bool,
    /// The Spaces to start, by name. Their buttons are `act:<space>`.
    pub list: Vec<DeviceButton>,
    /// What went wrong with the last start; empty when nothing did.
    pub note: String,
}

/// The sound of all Spaces, at one switch.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct SoundAll {
    /// The heading of the section.
    pub heading: String,
    /// The switch's own label.
    pub title: String,
    /// The switch is on: at least one Space can be heard.
    pub on: bool,
    /// What the switch alone does not tell, such as *Off in Work*. Empty: nothing.
    pub how: String,
    /// The title of the button beside that line (*Undo* or *Play on speakers*) and its name. Empty:
    /// no button.
    pub undo: String,
    pub undo_key: String,
}

/// Whether a Space is heard, as the speaker button on its row shows it.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct RowSound {
    /// The button's picture, an SF Symbol.
    pub symbol: String,
    /// What a press does, which VoiceOver reads aloud.
    pub say: String,
    /// How loud the Space is, 0 to 100, while it plays; its slider is shown only then.
    pub volume: Option<u8>,
    /// The slider's label for VoiceOver.
    pub volume_say: String,
}

/// One Space in the panel.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Row {
    pub id: String,
    pub name: String,
    /// The Space's state, in the line under its name.
    pub sub: String,
    /// The whole row in one sentence, which VoiceOver reads aloud.
    pub say: String,
    /// The Space's colour, in the Mac's light and dark appearance.
    pub light: Shade,
    pub dark: Shade,
    /// The Space's symbol, an SF Symbol.
    pub symbol: String,
    /// The tile is drawn in the Space's colour; otherwise it is grey.
    pub on: bool,
    /// How busy the Space is, 1 to 5; 0 shows no mark.
    pub meter: u8,
    /// The title of the row's button (*Open*, *Start*), its name, and its label for VoiceOver. An
    /// empty title: no button.
    pub button: String,
    pub button_key: String,
    pub button_say: String,
    /// The row and its button can be pressed.
    pub enabled: bool,
    /// The Space is open or starting, so its row stands above the card.
    pub top: bool,
    /// The speaker button; `None` leaves it out.
    pub sound: Option<RowSound>,
    /// What went wrong with the last press on this row; empty when nothing did.
    pub note: String,
    /// The row can be expanded in place, which it can with *Advanced* on.
    pub expands: bool,
    /// What the expanded row shows; `None` while it is closed.
    pub more: Option<RowMore>,
}

/// What an expanded row shows.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct RowMore {
    pub windows: Vec<RowWindow>,
    /// The Space's network and its processor use, as text.
    pub net: String,
    pub cpu: String,
    /// The processor use of the last minute, each value 0 to 100.
    pub graph: Vec<f32>,
    /// The title of the button `see:<space>`.
    pub see: String,
}

/// A window in an expanded row. A press brings it to the front.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct RowWindow {
    pub id: u32,
    pub text: String,
}

/// The Activity line.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Today {
    /// The line's label, *Activity*. Empty leaves the line out, as in the short panel.
    pub title: String,
    /// The text *Last at {time}*. `panel.m` puts the time in, written as the Mac writes times.
    pub last: String,
    /// When the newest activity was, in seconds since 1970; `None` when there is none yet.
    pub at: Option<u64>,
    /// The language and region the time is written in (such as `de-AT`), and whether on a 24-hour
    /// clock.
    pub locale: String,
    pub hour24: bool,
    /// The text shown when there is no activity yet.
    pub none: String,
}

/// The panel's last lines: *More*, *Open SealedOff* and *Quit*.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Foot {
    pub open: String,
    /// *More*, or *Less* while the rest of the panel is shown.
    pub more: String,
    pub quit: String,
    /// The question whether to quit, which takes the place of the buttons.
    pub ask: Option<Ask>,
}

/// A question inside the panel, shown in place of what it is about.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Ask {
    pub title: String,
    pub body: String,
    pub yes: String,
    pub no: String,
}

impl Panel {
    /// Returns the panel's layout as text: all of its content except the words and numbers that can
    /// change in place. `panel.m` builds its rows again only when this changes.
    pub(crate) fn shape(&self) -> String {
        let mut p = self.clone();
        p.running.load.clear();
        for r in &mut p.microphone.rows {
            r.sub.clear();
        }
        p.running.work.clear();
        p.status.clear();
        p.today.at = p.today.at.map(|_| 0);
        if let Some(s) = &mut p.running.sound {
            // Whether there is a line under the switch moves what is below it; the line's words
            // don't.
            s.how = if s.how.is_empty() { "" } else { "." }.into();
            s.on = false;
        }
        for r in &mut p.running.rows {
            r.sub.clear();
            r.say.clear();
            r.meter = r.meter.min(1);
            if let Some(v) = r.sound.as_mut().and_then(|s| s.volume.as_mut()) {
                *v = 0;
            }
            if let Some(m) = &mut r.more {
                m.net.clear();
                m.cpu.clear();
                m.graph.clear();
            }
        }
        serde_json::to_string(&p).unwrap_or_default()
    }

    /// Returns the panel as `panel.m` reads it: JSON, with the shape in it.
    pub(crate) fn json(&self) -> CString {
        let mut v = serde_json::to_value(self).unwrap_or_default();
        v["shape"] = self.shape().into();
        cstr(&v.to_string())
    }
}

/// The handler for a press: the button's name and the number of the card.
pub(crate) type MorePressed = Box<dyn Fn(&str, u64) + Send>;

/// The handler set with [`listen_more`].
pub(crate) static MORE: Mutex<Option<MorePressed>> = Mutex::new(None);

/// Called by `card.m` on the main thread for each press; passes it to the handler.
extern "C" fn more_pressed(key: *const c_char, id: u64) {
    // SAFETY: the panel gives a C string that lives to the end of this call.
    let key = unsafe { CStr::from_ptr(key) }.to_string_lossy();
    if let Some(f) = MORE.lock().unwrap().as_ref() {
        f(&key, id);
    }
}

/// Sets the handler for presses in the panel's sections. It gets the button's name and the number
/// of the card it was pressed on. It is called on the main thread and must return at once.
pub fn listen_more(pressed: impl Fn(&str, u64) + Send + 'static) {
    *MORE.lock().unwrap() = Some(Box::new(pressed));
    so_more_on(more_pressed)
}

/// Shows newer content in the sections around card `id`, if that card is still open. It waits for
/// the main thread.
pub fn more(id: u64, panel: &Panel) {
    let json = panel.json();
    // SAFETY: a C string that outlives the call, which copies it.
    unsafe { so_card_more(id, json.as_ptr()) }
}

/// Returns the texts and buttons that are on the screen, by name. For tests.
#[cfg(feature = "self-test")]
pub fn more_seen() -> Option<serde_json::Value> {
    // SAFETY: a string made for this call, or null; it is copied and freed once.
    let seen = unsafe { taken(so_more_seen()) }?;
    serde_json::from_str(&seen).ok()
}

/// Presses a button on the screen by its name. Returns false if it is not there or can't be
/// pressed.
#[cfg(feature = "self-test")]
pub fn press_more(key: &str) -> bool {
    let key = cstr(key);
    // SAFETY: a C string that outlives the call, which copies it.
    unsafe { so_more_press(key.as_ptr()) != 0 }
}

/// Moves the volume slider `key` (`vol:<space>`) to `to`, like a drag that ends there.
#[cfg(feature = "self-test")]
pub fn slide_more(key: &str, to: u8) -> bool {
    let key = cstr(key);
    // SAFETY: a C string that outlives the call, which copies it.
    unsafe { so_more_slide(key.as_ptr(), to.into()) != 0 }
}

// SAFETY: these functions are in `panel.m` and `card.m`, with the same types. A `safe` one takes no
// pointer it could use wrongly, and goes to the main thread itself when it needs it.
unsafe extern "C" {
    safe fn so_more_on(cb: extern "C" fn(*const c_char, u64));
    fn so_card_more(id: u64, json: *const c_char);
    #[cfg(feature = "self-test")]
    safe fn so_more_seen() -> *mut c_char;
    #[cfg(feature = "self-test")]
    fn so_more_press(key: *const c_char) -> i32;
    #[cfg(feature = "self-test")]
    fn so_more_slide(key: *const c_char, to: i32) -> i32;
}
