// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Shows a Space's app windows on the Mac, and passes on what the user does in them.
//!
//! This is the Rust half. `windowhost.m` makes the windows and draws them; this file keeps the
//! display memory they are drawn from, turns the Mac's keys into the guest's
//! ([`sealedoff_window_core::keys`], AP-3), and hands every event to the handler that was set for
//! it.
//!
//! How it works:
//! 1. [`init_host`] starts it, and each Space brings its display memory with [`add_memory`].
//! 2. The caller opens windows, shows frames in them and closes them: [`open`], [`present`],
//!    [`resize`], [`close`].
//! 3. Keys, the pointer, new sizes, pastes and closes come back through the handlers: [`set_keys`],
//!    [`set_pointer`], [`set_resized`], [`on_paste`], [`on_closed`].
//!
//! A window's number carries the display slot of its Space in the top 8 bits ([`in_slot`],
//! [`slot_of`]), so one number names a window among all Spaces.
//!
//! Where it fits:
//! - `apps/` has the same functions, and gives each app a process of its own to draw in. It calls
//!   this file for windows that SealedOff draws itself. `crates/desktop-macos` calls `apps/`; the
//!   CLI's `show` command calls this file.
//! - `helper.rs` uses this file inside such a process, through [`init_raw`].
//! - `typing.rs` decides about input methods, and `front.m` about which app is in front.
//!
//! # What this guarantees, and what it does not
//!
//! The user knows which Space a window belongs to by its frame: the border in the Space's colour,
//! and the tag with its symbol and name.
//!
//! - **The Mac draws the frame**, from the engine's record of the Space. The guest's picture goes
//!   into a view inside the frame and nowhere else. The guest sends a size, a title and frames; it
//!   has no message about the frame or the order of windows, and the place of a new window comes
//!   from a count that the Mac keeps.
//! - **The tag always has room** for the symbol, the chips and at least 110 points of the Space's
//!   name, which is some 14 letters (`kNameLeast`). A Space that asks for a smaller window gets its
//!   picture in the corner of a frame of that size. A longer name is cut at its end.
//! - **The Space's name comes first in the title bar** and the guest's title after it. Each keeps
//!   its place when one of them runs right to left (`so_window_title`).
//! - **A Space never takes the keyboard by itself.** A new window gets it only when the user opened
//!   that window, or when its Space had the keyboard already ([`Focus`]). This is checked again on
//!   the main thread at the last moment. The test
//!   `a_space_never_takes_the_keyboard_from_another_space_or_the_mac` in `crates/desktop-macos`
//!   proves the rule, and `scripts/apps-test.sh` tries it on real windows.
//! - **A window shows only its own Space's memory.** Every frame is checked against that memory
//!   (`so_wh_present`), which is mapped for reading only.
//! - **In full screen the frame stays**, because it is inside the window.
//!
//! What it cannot do:
//!
//! - A Space can draw a picture of a frame inside its own view, even another Space's. The real
//!   frame is still around it: the outermost border and tag are the ones that count.
//! - Another program on the Mac can draw a window that looks like one of these. SealedOff protects
//!   from what is in a Space, not from what runs on the Mac beside it.

use crate::cstr::cstr;
use crate::memory::Mapped;
use crate::typing;
pub use crate::wire::Chip;
use sealedoff_protocol::MAX_WINDOW_ID;
pub use sealedoff_window_core::compose::Do;
pub use sealedoff_window_core::keys::{evdev_from_mac, PASTE_CHORD};
use sealedoff_window_core::keys::{HostAction, Keyboard, MacKey, Out};
pub use sealedoff_window_core::layout::Layout;
use sealedoff_window_core::TextField;
use std::collections::BTreeMap;
use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex};

/// The kinds of key and pointer events, with the numbers `windowhost.m` gives them.
pub(crate) mod kind {
    /// A key went down.
    pub const DOWN: i32 = 0;
    /// A key went up.
    pub const UP: i32 = 1;
    /// Shift, Control, Option, Command or Caps Lock changed.
    pub const MODIFIER: i32 = 2;
    /// A key was pressed and released at once.
    pub const TAP: i32 = 4;
    /// A scroll. This and the next one are kinds of pointer event.
    pub const SCROLL: i32 = 1;
    /// A pinch on the trackpad.
    pub const PINCH: i32 = 2;
}

/// Returns a handler, taken out of its lock before it is called.
///
/// Window processes report from threads of their own. If the lock were held during the call, one
/// Space's slow guest would hold up all others.
fn sink<T: ?Sized>(of: &Mutex<Option<Arc<T>>>) -> Option<Arc<T>> {
    of.lock().unwrap().clone()
}

/// Which keys are held in the windows this process draws, for their translation. Window processes
/// have a state each.
static KEYBOARD: Mutex<Option<Keyboard>> = Mutex::new(None);

/// The handler of [`set_keys`].
type KeySink = Arc<dyn Fn(u32, u32, bool) + Send + Sync>;

static KEYS: Mutex<Option<KeySink>> = Mutex::new(None);

/// What the pointer did in a guest window, in guest pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PointerEvent {
    /// The pointer moved, or a button changed. `buttons` is a mask: 1 left, 2 right, 4 middle.
    Move {
        x: u32,
        y: u32,
        buttons: u32,
    },
    Scroll {
        dx: i32,
        dy: i32,
    },
    /// A pinch on the trackpad. `phase` is 0 begin, 1 update, 2 end, 3 cancel; `scale` is the scale
    /// since its start, times 1000.
    Pinch {
        phase: u32,
        scale: u32,
    },
}

/// The handler of [`set_pointer`].
type PointerSink = Arc<dyn Fn(u32, PointerEvent) + Send + Sync>;

static POINTER: Mutex<Option<PointerSink>> = Mutex::new(None);

/// The handler of [`on_paste`].
type PasteSink = Arc<dyn Fn(u32) + Send + Sync>;

static PASTE: Mutex<Option<PasteSink>> = Mutex::new(None);

/// Sets the handler that decides about each ⌘V before the guest sees it (PO-1).
///
/// `f(window)` lets the paste happen by calling [`send_keys`] with [`PASTE_CHORD`], or does
/// nothing. Without a handler ⌘V is an ordinary Ctrl+V. `f` runs on the main thread for a window
/// drawn here, and for a window process on the thread that handles its events.
pub fn on_paste(f: impl Fn(u32) + Send + Sync + 'static) {
    *PASTE.lock().unwrap() = Some(Arc::new(f));
}

/// Presses `keys` (evdev codes) in a guest window in order, and releases them in reverse order.
pub fn send_keys(window: u32, keys: &[u32]) {
    if let Some(f) = sink(&KEYS) {
        for &k in keys {
            f(window, k, true);
        }
        for &k in keys.iter().rev() {
            f(window, k, false);
        }
    }
}

/// Sets the handler for every key typed into a guest window: `f(window, evdev code, pressed)`.
pub fn set_keys(f: impl Fn(u32, u32, bool) + Send + Sync + 'static) {
    *KEYS.lock().unwrap() = Some(Arc::new(f));
}

/// The handler of [`set_text`].
type TextSink = Arc<dyn Fn(u32, Do) + Send + Sync>;

static TEXT: Mutex<Option<TextSink>> = Mutex::new(None);

/// Sets the handler for text from the Mac's input methods: `f(window, what)`, where `what` is a
/// [`Do::Preedit`] while the text is being composed, and a [`Do::Commit`] once it is final.
///
/// The handler must give the text only to the Space of that window.
pub fn set_text(f: impl Fn(u32, Do) + Send + Sync + 'static) {
    *TEXT.lock().unwrap() = Some(Arc::new(f));
}

/// Passes text from an input method to the handler of [`set_text`].
pub(crate) fn text(window: u32, what: Do) {
    if let Some(f) = sink(&TEXT) {
        f(window, what);
    }
}

/// The handler of [`on_keyboard`].
type KeyboardSink = Arc<dyn Fn(u32) + Send + Sync>;

static KEYBOARD_IN: Mutex<Option<KeyboardSink>> = Mutex::new(None);

/// Passes a report from `windowhost.m` to the handler of [`on_keyboard`].
extern "C" fn has_keyboard(window: u32) {
    if let Some(f) = sink(&KEYBOARD_IN) {
        f(window);
    }
}

/// Sets the handler that is called when a guest window takes the keyboard: `f(window)`, on any
/// thread.
pub fn on_keyboard(f: impl Fn(u32) + Send + Sync + 'static) {
    *KEYBOARD_IN.lock().unwrap() = Some(Arc::new(f));
    so_wh_on_has_keyboard(has_keyboard)
}

/// Sets where composed text goes in `window` now ([`sealedoff_window_core::Window::field`]).
pub fn field(window: u32, field: TextField) {
    typing::field(window, field)
}

/// Sets the handler for the pointer's moves, clicks, scrolls and pinches in a guest window.
pub fn set_pointer(f: impl Fn(u32, PointerEvent) + Send + Sync + 'static) {
    *POINTER.lock().unwrap() = Some(Arc::new(f));
}

/// Sets the handler that is called when the user resizes a guest window: `f(window, width,
/// height)`, in pixels.
pub fn set_resized(f: impl Fn(u32, u32, u32) + Send + Sync + 'static) {
    *RESIZE.lock().unwrap() = Some(Arc::new(f));
}

/// Starts the window host in SealedOff itself. Main thread, once.
///
/// `keymap(layout)` is called now, and whenever the Mac's keyboard layout changes. An app that runs
/// AppKit itself, as an app framework does, needs no [`run`].
pub fn init_host(keymap: impl Fn(&Layout) + Send + Sync + 'static) {
    *KEYMAP.lock().unwrap() = Some(Arc::new(keymap));
    // Read here on the main thread, so that other threads have a copy (see [`layout`]).
    scale();
    // SAFETY: main thread, as this function asks of its caller. The callbacks are functions of this
    // program.
    unsafe { so_wh_init(on_key, on_pointer, on_resize, on_keymap) };
    typing::init(typing::Out { key: on_key, text });
    on_keymap();
}

/// Brings a guest window to the front and gives it the keyboard. Any thread.
pub fn focus(window: u32) {
    so_wh_focus(window)
}

/// The display memory of each Space, by display slot.
static MEMORIES: Mutex<BTreeMap<u8, Mapped>> = Mutex::new(BTreeMap::new());

/// Forgets a Space's display memory, once its windows are closed.
///
/// Waits until nothing on the screen or on the GPU reads the memory. Call it without holding
/// anything that the main thread may wait for.
pub fn remove_memory(slot: u8) {
    so_wh_remove_memory(slot as u32);
    MEMORIES.lock().unwrap().remove(&slot);
}

/// Maps the first `length` bytes of a Space's display memory, for the windows whose number carries
/// `slot` ([`in_slot`]). They draw from it until [`remove_memory`].
///
/// The mapping is for reading only and is kept here, so the caller may close `memory`. Fails when
/// the memory is shorter than `length`. Call it without holding anything that the main thread may
/// wait for.
pub fn add_memory(slot: u8, memory: &OwnedFd, length: usize) -> std::io::Result<()> {
    let mapped = Mapped::of(memory, length)?;
    if MEMORIES.lock().unwrap().contains_key(&slot) {
        remove_memory(slot);
    }
    // SAFETY: whole pages, mapped until `mapped` is dropped. It is kept in `MEMORIES`, which lets
    // go of it only after `so_wh_remove_memory` waited for its last reader.
    unsafe { so_wh_add_memory(slot as u32, mapped.at(), mapped.len() as u64) }
    MEMORIES.lock().unwrap().insert(slot, mapped);
    Ok(())
}

/// The position of the display slot in a window's number: above the 24 bits of the guest's own
/// number.
const SLOT_SHIFT: u32 = 24;

/// Returns the display slot of the Space that `window` belongs to.
pub fn slot_of(window: u32) -> u8 {
    (window >> SLOT_SHIFT) as u8
}

/// Returns the Mac's number for a window: `window` is its number inside the Space at `slot`.
pub fn in_slot(slot: u8, window: u32) -> u32 {
    (slot as u32) << SLOT_SHIFT | (window & MAX_WINDOW_ID)
}

/// The handler given to [`init_host`].
type KeymapSink = Arc<dyn Fn(&Layout) + Send + Sync>;

static KEYMAP: Mutex<Option<KeymapSink>> = Mutex::new(None);

/// The keyboard layout as the main thread last read it. macOS 27 ends an app that calls its
/// input-source functions on another thread, so other threads read this copy.
static LAYOUT_NOW: Mutex<Option<Arc<Layout>>> = Mutex::new(None);

/// The main screen's pixels per point, as the main thread last read it.
static SCALE_NOW: Mutex<Option<u32>> = Mutex::new(None);

/// Returns whether this is the main thread.
fn on_main_thread() -> bool {
    so_wh_is_main_thread() == 1
}

/// Returns the keyboard layout the user types with, as the main thread last read it. Any thread.
pub fn layout() -> Arc<Layout> {
    LAYOUT_NOW.lock().unwrap().clone().unwrap_or_default()
}

/// Returns the id of the Mac's keyboard layout (`com.apple.keylayout.German`), and whether the
/// keyboard is an ISO one. Main thread only.
pub(crate) fn layout_id() -> (String, bool) {
    let mut buf = [0u8; 256];
    // SAFETY: a buffer with its length; main thread, as this function asks of its caller.
    let iso = unsafe { so_wh_keyboard(buf.as_mut_ptr() as *mut std::ffi::c_char, buf.len()) } == 1;
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    (String::from_utf8_lossy(&buf[..end]).into_owned(), iso)
}

/// Takes over the keyboard layout that a window process reports, since macOS may keep one for each
/// app. Every Space then gets it, if it is another one than before.
///
/// Any thread: what the layout's keys type is read later, on the main thread.
pub(crate) fn layout_seen(id: &str, iso: bool) {
    let now = layout();
    let new = (now.id != id || now.iso != iso).then(|| (id.to_string(), iso));
    let read = new.is_some();
    *LAYOUT_SEEN.lock().unwrap() = new;
    if read {
        so_wh_on_main(read_seen)
    }
}

/// The layout that waits to be read by [`read_seen`]. A newer one replaces it.
static LAYOUT_SEEN: Mutex<Option<(String, bool)>> = Mutex::new(None);

/// Reads the layout that was reported last. Main thread.
extern "C" fn read_seen() {
    let seen = LAYOUT_SEEN.lock().unwrap().take();
    if let Some((id, iso)) = seen {
        layout_is(&id, iso);
    }
}

/// Reads what the keys of layout `id` type, and calls the keymap handler when anything changed.
/// Main thread.
fn layout_is(id: &str, iso: bool) {
    let now = Arc::new(typing::layout(id, iso));
    if LAYOUT_NOW.lock().unwrap().replace(now.clone()).as_ref() == Some(&now) {
        return;
    }
    if let Some(f) = sink(&KEYMAP) {
        f(&now);
    }
}

/// Reads the Mac's keyboard layout anew. `windowhost.m` calls it when the user switches layouts.
extern "C" fn on_keymap() {
    let (id, iso) = layout_id();
    KEYBOARD
        .lock()
        .unwrap()
        .get_or_insert_with(Keyboard::new)
        .set_iso(iso);
    typing::source_changed();
    layout_is(&id, iso);
}

/// The handler of [`set_resized`].
type ResizeSink = Arc<dyn Fn(u32, u32, u32) + Send + Sync>;

static RESIZE: Mutex<Option<ResizeSink>> = Mutex::new(None);

/// Passes a new size to the handler of [`set_resized`].
pub(crate) extern "C" fn on_resize(window: u32, width: u32, height: u32) {
    if let Some(f) = sink(&RESIZE) {
        f(window, width, height);
    }
}

/// Passes a move, a scroll or a pinch to the handler of [`set_pointer`]. `what` is a pointer
/// [`kind`]. Numbers outside their range are brought into it, since they may come from a window
/// process.
pub(crate) extern "C" fn on_pointer(window: u32, what: i32, x: i32, y: i32, buttons: u32) {
    let event = match what {
        kind::SCROLL => PointerEvent::Scroll { dx: x, dy: y },
        kind::PINCH => PointerEvent::Pinch {
            phase: x.clamp(0, 3) as u32,
            scale: y.clamp(10, 100_000) as u32,
        },
        _ => PointerEvent::Move {
            x: x.max(0) as u32,
            y: y.max(0) as u32,
            buttons,
        },
    };
    if let Some(f) = sink(&POINTER) {
        f(window, event);
    }
}

/// Handles a key in a window that this process draws. AppKit gave it to the window with the
/// keyboard, so a ⌘V needs no further check.
extern "C" fn on_key(window: u32, kind: i32, keycode: u16) -> i32 {
    key_event(&KEYBOARD, window, kind, keycode, &|| true)
}

/// Translates a key for the guest and sends it on.
///
/// `what` and `keycode` are as AppKit gave them: a key [`kind`] and a macOS key code. `kb` holds
/// the keys that are down; each process with windows has its own. `may_paste` is asked before a ⌘V
/// counts. Returns what the Mac has to do itself: 0 nothing, 1 hide the app, 2 minimize the window.
pub(crate) fn key_event(
    kb: &Mutex<Option<Keyboard>>,
    window: u32,
    what: i32,
    keycode: u16,
    may_paste: &dyn Fn() -> bool,
) -> i32 {
    // Translate the Mac's key into the guest's keys, and into what the Mac does itself.
    let ev = match what {
        kind::DOWN => MacKey::Down(keycode),
        kind::UP => MacKey::Up(keycode),
        kind::MODIFIER => MacKey::Modifier(keycode),
        kind::TAP => MacKey::Tap(keycode),
        _ => MacKey::FocusLost,
    };
    let out = kb
        .lock()
        .unwrap()
        .get_or_insert_with(Keyboard::new)
        .event(ev);
    let mut action = 0;
    let mut paste = false;
    let keys = sink(&KEYS);
    for o in out {
        match o {
            Out::Key(code, pressed) => {
                if let Some(f) = &keys {
                    f(window, code, pressed);
                }
            }
            Out::Host(HostAction::Hide) => action = 1,
            Out::Host(HostAction::Minimize) => action = 2,
            Out::Host(HostAction::Paste) => paste = true,
        }
    }
    // A paste comes last, after the keys are sent: the handler may ask the user a question.
    if paste && may_paste() {
        match sink(&PASTE) {
            Some(f) => f(window),
            None => send_keys(window, &PASTE_CHORD),
        }
    }
    action
}

/// For self-tests: presses ⌘ and a key (a macOS key code) as AppKit would report it. The guest sees
/// Ctrl and the key.
#[cfg(feature = "self-test")]
pub fn simulate_shortcut(window: u32, mac_keycode: u16) {
    so_wh_simulate_shortcut(window, mac_keycode)
}

/// For self-tests: presses Shift, ⌘ and a key (a macOS key code) as AppKit would report it.
#[cfg(feature = "self-test")]
pub fn simulate_shift_shortcut(window: u32, mac_keycode: u16) {
    so_wh_simulate_shift_shortcut(window, mac_keycode)
}

/// For self-tests: clicks at the guest pixel (x, y), with the right button when `right` is true.
#[cfg(feature = "self-test")]
pub fn simulate_click(window: u32, x: i32, y: i32, right: bool) {
    so_wh_simulate_click(window, x, y, right as i32)
}

/// Returns the main screen's pixels per point.
///
/// On another thread than the main one it returns what was last read there, or 2, a Retina
/// display's value, when nothing was read yet.
pub fn scale() -> u32 {
    if !on_main_thread() {
        return SCALE_NOW.lock().unwrap().unwrap_or(2);
    }
    // SAFETY: on the main thread, by the check above.
    let s = unsafe { so_wh_scale() };
    *SCALE_NOW.lock().unwrap() = Some(s);
    s
}

/// Runs AppKit's event loop, which returns only after [`quit`]. Main thread.
pub fn run() {
    // SAFETY: main thread, as this function asks of its caller.
    unsafe { so_wh_run() }
}

/// Ends the program as Quit in its menu does. Any thread.
pub fn quit() {
    so_wh_quit()
}

/// How the frame of a Space's windows looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Look<'a> {
    /// The Space's colour on a Mac in light mode, as red, green and blue.
    pub light: [u8; 3],
    /// Its shade in dark mode.
    pub dark: [u8; 3],
    /// The name of an SF Symbol.
    pub symbol: &'a str,
    /// The Space forgets its files when it closes, so its frame is dashed (SP-11).
    pub forgets: bool,
}

/// The handler of [`on_closed`].
type ClosedSink = Arc<dyn Fn(u32) + Send + Sync>;

static CLOSED: Mutex<Option<ClosedSink>> = Mutex::new(None);

/// Handles a window that the user closed: ends its text input, and calls the handler of
/// [`on_closed`].
pub(crate) extern "C" fn closed_cb(window: u32) {
    typing::gone(window);
    if let Some(f) = sink(&CLOSED) {
        f(window);
    }
}

/// Sets the handler that is called after the user closed a guest window: `f(window)`, on the same
/// threads as [`on_paste`]. A close made with [`close`] is not reported.
pub fn on_closed(f: impl Fn(u32) + Send + Sync + 'static) {
    *CLOSED.lock().unwrap() = Some(Arc::new(f));
    so_wh_on_closed(closed_cb)
}

/// The handler of [`on_chip`].
type ChipSink = Arc<dyn Fn(u32, &str) + Send + Sync>;

static CHIP: Mutex<Option<ChipSink>> = Mutex::new(None);

/// Passes a press on a chip to the handler of [`on_chip`].
pub(crate) fn chip_pressed(window: u32, key: &str) {
    if let Some(f) = sink(&CHIP) {
        f(window, key);
    }
}

/// Receives a press on a chip from `windowhost.m`.
extern "C" fn chip_cb(window: u32, key: *const std::ffi::c_char) {
    // SAFETY: a C string that lives to the end of this call (`windowhost.m`).
    let key = unsafe { std::ffi::CStr::from_ptr(key) };
    chip_pressed(window, &key.to_string_lossy());
}

/// Sets the handler for a press on a [`Chip`]: `f(window, the chip's key)`. It runs on any thread
/// and must return at once.
pub fn on_chip(f: impl Fn(u32, &str) + Send + Sync + 'static) {
    *CHIP.lock().unwrap() = Some(Arc::new(f));
    so_wh_on_chip(chip_cb)
}

/// Sets the chips beside the tag, on every window at display slot `slot` and on those that open
/// later.
pub fn chips(slot: u8, chips: &[Chip]) {
    let json = cstr(&serde_json::to_string(chips).unwrap_or_default());
    // SAFETY: a C string that outlives the call, which copies it.
    unsafe { so_wh_chips(slot as u32, json.as_ptr()) }
}

/// For self-tests: presses the first chip of `window`.
#[cfg(feature = "self-test")]
pub fn simulate_chip(window: u32) {
    so_wh_simulate_chip(window)
}

/// For self-tests: returns how many windows this process has in memory, closed ones too.
#[cfg(feature = "self-test")]
pub fn alive() -> i32 {
    so_wh_alive()
}

/// For self-tests: where a window is and how large, in points.
#[cfg(feature = "self-test")]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Measure {
    pub x: f64,
    pub width: f64,
    pub height: f64,
    /// The width that the Space's name has.
    pub name: f64,
    /// Whether the window is shown.
    pub shown: bool,
}

/// For self-tests: measures a window that this process draws. Returns `None` when there is no such
/// window.
#[cfg(feature = "self-test")]
pub fn measure(window: u32) -> Option<Measure> {
    let (mut m, mut shown) = (Measure::default(), 0);
    let (x, width, height) = (&mut m.x, &mut m.width, &mut m.height);
    // SAFETY: five numbers to write to, which outlive the call: it waits for the main thread.
    let there = unsafe { so_wh_measure(window, x, width, height, &mut m.name, &mut shown) };
    m.shown = shown != 0;
    (there != 0).then_some(m)
}

/// For self-tests: closes a window with its close button, as the user would.
#[cfg(feature = "self-test")]
pub fn simulate_close(window: u32) {
    so_wh_simulate_close(window)
}

/// Hides every window at display slot `slot`, or shows them again. Used while a Space is paused
/// behind a lock.
pub fn set_hidden(slot: u8, hidden: bool) {
    so_wh_set_hidden(slot as u32, hidden as i32)
}

/// Turns a colour's numbers from 0–255 into 0–1.
fn unit(c: [u8; 3]) -> [f64; 3] {
    c.map(|v| v as f64 / 255.0)
}

/// Whether a new guest window may take the keyboard. A Space never takes it by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Focus {
    /// The window opens behind the one the user types in, and the Dock icon bounces once.
    Behind,
    /// The Space has the keyboard already, so its new window may take it: an app's second window,
    /// or a dialog.
    SameSpace,
    /// The user has just opened it: started an app, opened Files, or said yes to opening a file.
    UserOpened,
}

/// Returns the guest window that has the keyboard, or `None` when none of ours has it.
pub fn key_window() -> Option<u32> {
    u32::try_from(so_wh_key_window()).ok()
}

/// Opens a guest window of `width` by `height` pixels. Any thread.
///
/// `look` and `space`, the text of the tag, make the frame around it. The guest's `title` is shown
/// after the tag's text and never in place of it.
pub fn open(
    window: u32,
    width: u32,
    height: u32,
    look: Look<'_>,
    space: &str,
    title: &str,
    focus: Focus,
) {
    let (s, t, sym) = (cstr(space), cstr(title), cstr(look.symbol));
    let (light, dark) = (unit(look.light), unit(look.dark));
    // SAFETY: two shades of three numbers and three C strings; the call copies them all.
    unsafe {
        so_wh_open(
            window,
            width,
            height,
            light.as_ptr(),
            dark.as_ptr(),
            sym.as_ptr(),
            s.as_ptr(),
            t.as_ptr(),
            look.forgets as i32,
            match focus {
                Focus::Behind => 0,
                Focus::SameSpace => 1,
                Focus::UserOpened => 2,
            },
        )
    }
}

/// Gives the open windows at display slot `slot` the Space's new name, colour and symbol.
pub fn restyle(slot: u8, look: Look<'_>, space: &str) {
    let (s, sym) = (cstr(space), cstr(look.symbol));
    let (light, dark) = (unit(look.light), unit(look.dark));
    // SAFETY: as in [`open`].
    unsafe {
        so_wh_restyle(
            slot as u32,
            light.as_ptr(),
            dark.as_ptr(),
            sym.as_ptr(),
            s.as_ptr(),
            look.forgets as i32,
        )
    }
}

/// Draws a frame into `window`: it starts at `offset` in the Space's display memory and has
/// `stride` bytes to a row. A frame that does not lie wholly in that memory is not drawn. Any
/// thread.
pub fn present(window: u32, offset: u64, width: u32, height: u32, stride: u32) {
    so_wh_present(window, offset, width, height, stride)
}

/// Takes over a new size of the guest's picture: from now on its frames have `width` x `height`
/// pixels.
pub fn resize(window: u32, width: u32, height: u32) {
    so_wh_resize(window, width, height)
}

/// For self-tests: resizes a window as the user would, in pixels.
#[cfg(feature = "self-test")]
pub fn simulate_resize(window: u32, width: u32, height: u32) {
    so_wh_simulate_resize(window, width, height)
}

/// Closes a guest window, without a report to [`on_closed`]. Any thread.
pub fn close(window: u32) {
    typing::gone(window);
    so_wh_close(window)
}

/// For self-tests: presses and releases a key (a macOS key code) in a guest window.
#[cfg(feature = "self-test")]
pub fn simulate_key(window: u32, mac_keycode: u16) {
    so_wh_simulate_key(window, mac_keycode)
}

/// Starts the window host in an app's window process. Main thread.
///
/// The callbacks get every event as AppKit gave it. The process sends them to SealedOff, which
/// decides what they mean.
pub(crate) fn init_raw(
    keys: extern "C" fn(u32, i32, u16) -> i32,
    pointer: extern "C" fn(u32, i32, i32, i32, u32),
    resize: extern "C" fn(u32, u32, u32),
    keymap: extern "C" fn(),
    closed: extern "C" fn(u32),
    key_moved: extern "C" fn(u32, i32),
    text: fn(u32, Do),
) {
    so_wh_on_closed(closed);
    so_wh_on_key_moved(key_moved);
    // SAFETY: main thread, as this function asks of its caller. The callbacks are functions of this
    // program.
    unsafe { so_wh_init(keys, pointer, resize, keymap) };
    typing::init(typing::Out { key: keys, text });
}

/// Records that a window took or lost the keyboard, so that [`key_window`] is right for windows in
/// other processes too.
pub(crate) fn key_moved(window: u32, has: bool) {
    so_wh_key_moved(window, has as i32)
}

/// Starts to follow which app is in front. Main thread; only the first call counts.
pub(crate) fn watch_front() {
    // SAFETY: main thread, as this function asks of its caller.
    unsafe { so_wh_watch_front() }
}

/// Does the same as [`watch_front`], from any thread.
pub(crate) fn watch_front_from_any_thread() {
    so_front_watch_soon()
}

/// Sets the function that is called on the main thread with the process of each app that comes to
/// the front. It must return at once.
pub(crate) fn on_front(came: extern "C" fn(i32)) {
    so_front_came_on(came)
}

/// Returns the process in front, as macOS last reported it.
pub fn front() -> i32 {
    so_wh_front()
}

/// Asks macOS now which process is in front. Returns -1 when the main thread is too busy to answer.
pub(crate) fn front_now() -> i32 {
    so_wh_front_now()
}

/// Lets process `pid` take the front from this app, which has it. Waits up to a second until that
/// is done.
pub(crate) fn yield_to(pid: i32) {
    so_wh_yield_to(pid)
}

/// Asks macOS to bring this app to the front.
pub(crate) fn activate() {
    so_wh_activate()
}

/// Hides this app, as ⌘H does.
pub(crate) fn hide_app() {
    so_wh_hide_app()
}

/// Minimizes a window into the Dock.
pub(crate) fn minimize(window: u32) {
    so_wh_minimize(window)
}

/// Keeps macOS from slowing SealedOff down in the background (App Nap), while `on`. Needed as long
/// as apps' windows are open in processes of their own.
pub(crate) fn stay_awake(on: bool) {
    so_wh_stay_awake(on as i32)
}

// SAFETY: these are `windowhost.m`'s, with its types. A `safe` one takes no pointer it could use
// wrongly, and goes to the main thread itself when it needs it.
unsafe extern "C" {
    safe fn so_wh_on_key_moved(moved: extern "C" fn(u32, i32));
    safe fn so_front_came_on(came: extern "C" fn(i32));
    safe fn so_wh_key_moved(window: u32, has: i32);
    safe fn so_wh_on_has_keyboard(has: extern "C" fn(u32));
    safe fn so_wh_on_main(f: extern "C" fn());
    safe fn so_wh_minimize(window: u32);
    fn so_wh_init(
        keys: extern "C" fn(u32, i32, u16) -> i32,
        pointer: extern "C" fn(u32, i32, i32, i32, u32),
        resize: extern "C" fn(u32, u32, u32),
        keymap: extern "C" fn(),
    );
    safe fn so_wh_focus(window: u32);
    safe fn so_wh_is_main_thread() -> i32;
    safe fn so_wh_remove_memory(slot: u32);
    fn so_wh_add_memory(slot: u32, memory: *mut std::ffi::c_void, length: u64);
    fn so_wh_keyboard(out: *mut std::ffi::c_char, len: usize) -> i32;
    safe fn so_wh_resize(window: u32, width: u32, height: u32);
    #[cfg(feature = "self-test")]
    safe fn so_wh_simulate_resize(window: u32, width: u32, height: u32);
    #[cfg(feature = "self-test")]
    safe fn so_wh_alive() -> i32;
    #[cfg(feature = "self-test")]
    fn so_wh_measure(
        window: u32,
        x: *mut f64,
        width: *mut f64,
        height: *mut f64,
        name: *mut f64,
        shown: *mut i32,
    ) -> i32;
    #[cfg(feature = "self-test")]
    safe fn so_wh_simulate_click(window: u32, x: i32, y: i32, right: i32);
    fn so_wh_run();
    fn so_wh_scale() -> u32;
    safe fn so_wh_quit();
    fn so_wh_open(
        window: u32,
        width: u32,
        height: u32,
        light: *const f64,
        dark: *const f64,
        symbol: *const std::ffi::c_char,
        space: *const std::ffi::c_char,
        title: *const std::ffi::c_char,
        forgets: i32,
        focus: i32,
    );
    safe fn so_wh_key_window() -> i64;
    fn so_wh_restyle(
        slot: u32,
        light: *const f64,
        dark: *const f64,
        symbol: *const std::ffi::c_char,
        space: *const std::ffi::c_char,
        forgets: i32,
    );
    safe fn so_wh_on_chip(pressed: extern "C" fn(u32, *const std::ffi::c_char));
    fn so_wh_chips(slot: u32, json: *const std::ffi::c_char);
    #[cfg(feature = "self-test")]
    safe fn so_wh_simulate_chip(window: u32);
    safe fn so_wh_on_closed(closed: extern "C" fn(u32));
    #[cfg(feature = "self-test")]
    safe fn so_wh_simulate_close(window: u32);
    safe fn so_wh_set_hidden(slot: u32, hidden: i32);
    safe fn so_wh_present(window: u32, offset: u64, width: u32, height: u32, stride: u32);
    safe fn so_wh_close(window: u32);
    #[cfg(feature = "self-test")]
    safe fn so_wh_simulate_key(window: u32, keycode: u16);
    #[cfg(feature = "self-test")]
    safe fn so_wh_simulate_shortcut(window: u32, keycode: u16);
    #[cfg(feature = "self-test")]
    safe fn so_wh_simulate_shift_shortcut(window: u32, keycode: u16);
}

// SAFETY: these are `front.m`'s, with its types. A `safe` one takes no pointer, and goes to the
// main thread itself when it needs it.
unsafe extern "C" {
    fn so_wh_watch_front();
    safe fn so_front_watch_soon();
    safe fn so_wh_front() -> i32;
    safe fn so_wh_front_now() -> i32;
    safe fn so_wh_yield_to(pid: i32);
    safe fn so_wh_activate();
    safe fn so_wh_hide_app();
    safe fn so_wh_stay_awake(on: i32);
}
