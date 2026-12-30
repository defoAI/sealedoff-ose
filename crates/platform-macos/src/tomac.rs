// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Shows the line and the panel under the menu bar icon, in which the user decides whether a
//! Space's copied text goes to the Mac's clipboard (PO-10).
//!
//! This is the Rust half of `card.m`, which draws the window. This file also names the menu bar
//! icon, and re-exports `panel.rs` (the sections around the card) and `clipboard.rs` (the Mac's
//! clipboard), so that a caller finds everything about the panel here. Nothing in it knows what a
//! Space may do.
//!
//! How it works:
//! 1. [`listen`] sets the handlers for presses and for another app coming to the front.
//! 2. [`show`] opens a [`Card`], in place of the one that is open. [`say`] changes its words, and
//!    [`close`] closes it.
//! 3. A [`Press`] comes back with the number of the card. What it does is up to the caller.
//!
//! Where it fits:
//! - `crates/desktop-macos/src/to_mac.rs` is the caller: it asks the engine, shows the card, and
//!   writes and clears the clipboard. A question before a paste into another Space uses the same
//!   panel.
//! - The app names the menu bar icon from its `alwayson.rs`, with [`name_icon`].
//!
//! # What this guarantees, and what it does not
//!
//! A yes here lets a Space's text out. So it must come from the user, and be about what is on the
//! screen.
//!
//! - **No stray press answers.** Return never does, and Escape closes. A press is dropped for 0.3 s
//!   after the user opened the panel or after its rows moved (`kGuard` in `card.m`; the test
//!   program `apps` tries this on the real panel). When the panel opened by itself
//!   ([`Card::quiet`]), that is a whole second, as for every question that comes unexpectedly
//!   ([`crate::question`]).
//! - **The text in question is shown whole**, or the panel says what is not visible: how many lines
//!   there are, and a line break at the end ([`lines_past_view`]). The text can't be selected, and
//!   ⌘C copies nothing.
//! - **It is SealedOff's own window**, drawn from the engine's record of the Space. It never makes
//!   SealedOff the app in front.
//! - **An old yes counts for nothing.** The engine is asked again when the yes arrives, and before
//!   a paste the window it goes to is checked again (`answer` in `to_mac.rs`).
//!
//! What it cannot do: tell the user's press from one that another program makes with the user's
//! permission to control the Mac (*Accessibility*), or keep the clipboard's text from any program
//! that reads it. That is why the text is taken off the clipboard again.

pub use crate::clipboard::*;
use crate::cstr::cstr;
#[cfg(feature = "self-test")]
use crate::cstr::taken;
pub use crate::panel::*;
use crate::windowhost::Look;
use std::ffi::c_char;
use std::sync::Mutex;

/// What the user pressed on a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    /// *Show*, on the line.
    Open,
    Yes,
    No,
    /// Escape, or a click elsewhere.
    Closed,
    /// The button that shows a newer copy.
    Newer,
    /// The button that clears the Mac's clipboard at once.
    ClearNow,
}

impl Press {
    /// Each press with its number in `card.m` (`SOPressShow` and so on).
    const ALL: [(i32, Press); 6] = [
        (1, Press::Open),
        (2, Press::Yes),
        (3, Press::No),
        (4, Press::Closed),
        (5, Press::Newer),
        (6, Press::ClearNow),
    ];
}

/// The handler for a press: what was pressed, and the number of the card.
type Pressed = Box<dyn Fn(Press, u64) + Send>;

static PRESSED: Mutex<Option<Pressed>> = Mutex::new(None);

/// The handler for another app coming to the front: the process IDs of the app before and after.
type Moved = Box<dyn Fn(i32, i32) + Send>;

static MOVED: Mutex<Option<Moved>> = Mutex::new(None);

/// Called by `card.m` on the main thread for each press.
extern "C" fn pressed(what: i32, id: u64) {
    let Some((_, p)) = Press::ALL.iter().find(|(n, _)| *n == what) else {
        return;
    };
    if let Some(f) = PRESSED.lock().unwrap().as_ref() {
        f(*p, id);
    }
}

/// Called by `front.m` when another app came to the front.
extern "C" fn moved(from: i32, to: i32) {
    if let Some(f) = MOVED.lock().unwrap().as_ref() {
        f(from, to);
    }
}

/// Sets the two handlers: `pressed_` gets a press and the number of its card, `moved_` the process
/// IDs of the app that was in front and of the one that is now. Both are called on the main thread
/// and must return at once.
pub fn listen(
    pressed_: impl Fn(Press, u64) + Send + 'static,
    moved_: impl Fn(i32, i32) + Send + 'static,
) {
    *PRESSED.lock().unwrap() = Some(Box::new(pressed_));
    *MOVED.lock().unwrap() = Some(Box::new(moved_));
    so_card_on(pressed);
    so_front_on(moved);
    crate::windowhost::watch_front_from_any_thread();
}

/// What kind of card is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// One line with one button. It never takes the keyboard.
    Line = 1,
    /// A text and a question about it.
    Question = 2,
    /// A message, with one button or none.
    Said = 3,
}

/// What the line or the panel says, with every word in it.
pub struct Card<'a> {
    /// The caller's number for this card. Presses come back with it.
    pub id: u64,
    pub kind: Kind,
    /// The colour and symbol of the Space the text comes from.
    pub look: Look<'a>,
    pub title: &'a str,
    /// The copied text; `None` when the card is not about one.
    pub text: Option<&'a str>,
    /// The line under the text: what is not visible at once (its length, its lines, a break at its
    /// end).
    pub count: &'a str,
    /// The text is hidden behind dots until the user shows it.
    pub hidden: bool,
    /// What is asked or told, below the text.
    pub body: &'a str,
    /// The titles of the two answers. An empty one leaves its button out.
    pub yes: &'a str,
    pub no: &'a str,
    /// The titles of the button that shows or hides a hidden text, and what VoiceOver reads in
    /// place of such a text.
    pub show: &'a str,
    pub hide: &'a str,
    pub hidden_label: &'a str,
    /// What VoiceOver reads when the card appears. It never contains the text.
    pub spoken: &'a str,
    /// Opens on the screen the pointer is on, because the user clicked the icon.
    pub at_mouse: bool,
    /// The panel opened by itself, so the keyboard stays where it is.
    pub quiet: bool,
    /// Nothing is copied: only the sections of the panel are shown, without a card.
    pub bare: bool,
    /// The panel's sections; `None` for the line.
    pub more: Option<&'a Panel>,
}

/// A [`Card`] as C reads it. The layout is the same as `so_card` in `card.m`.
#[repr(C)]
struct Raw {
    id: u64,
    kind: i32,
    hidden: i32,
    at_mouse: i32,
    quiet: i32,
    bare: i32,
    title: *const c_char,
    text: *const c_char,
    count: *const c_char,
    body: *const c_char,
    yes: *const c_char,
    no: *const c_char,
    show: *const c_char,
    hide: *const c_char,
    hidden_label: *const c_char,
    spoken: *const c_char,
    symbol: *const c_char,
    light: [f64; 3],
    dark: [f64; 3],
    more: *const c_char,
}

/// Shows `card` in place of the one that is open, and wipes its own copy of the text afterwards.
/// Any thread that holds nothing the main thread waits for; the same goes for the functions below,
/// except where they say otherwise.
pub fn show(card: &Card) {
    // Everything as C strings, which must live until the call returns.
    let words = [
        card.title,
        card.count,
        card.body,
        card.yes,
        card.no,
        card.show,
        card.hide,
        card.hidden_label,
        card.spoken,
        card.look.symbol,
    ]
    .map(cstr);
    let text = card.text.map(cstr);
    let more = card.more.map(Panel::json);
    let raw = Raw {
        id: card.id,
        kind: card.kind as i32,
        hidden: card.hidden.into(),
        at_mouse: card.at_mouse.into(),
        quiet: card.quiet.into(),
        bare: card.bare.into(),
        title: words[0].as_ptr(),
        text: text.as_ref().map_or(std::ptr::null(), |t| t.as_ptr()),
        count: words[1].as_ptr(),
        body: words[2].as_ptr(),
        yes: words[3].as_ptr(),
        no: words[4].as_ptr(),
        show: words[5].as_ptr(),
        hide: words[6].as_ptr(),
        hidden_label: words[7].as_ptr(),
        spoken: words[8].as_ptr(),
        symbol: words[9].as_ptr(),
        light: shade(card.look.light),
        dark: shade(card.look.dark),
        more: more.as_ref().map_or(std::ptr::null(), |m| m.as_ptr()),
    };
    // SAFETY: `raw` is laid out as `so_card`, and everything it points to outlives the call, which
    // copies what it keeps.
    unsafe { so_card_show(&raw) }
    if let Some(t) = text {
        drop(zeroize::Zeroizing::new(t.into_bytes()));
    }
}

/// Returns how many lines `text` takes in the panel, if they are not all visible at once.
pub fn lines_past_view(text: &str) -> Option<u64> {
    let text = cstr(text);
    // SAFETY: a C string that outlives the call, which copies it.
    let n = unsafe { so_card_lines(text.as_ptr()) };
    drop(zeroize::Zeroizing::new(text.into_bytes()));
    (n > 0).then_some(n)
}

/// The handler for a press on the menu bar icon.
type IconPressed = std::sync::Arc<dyn Fn() + Send + Sync>;

static ICON: Mutex<Option<IconPressed>> = Mutex::new(None);

/// Called by `statusicon.m` on the main thread when the icon is pressed.
extern "C" fn icon_pressed() {
    // The handler runs without the lock: it may open a menu, and [`name_icon`] may be called
    // meanwhile.
    let f = ICON.lock().unwrap().clone();
    if let Some(f) = f {
        f();
    }
}

/// Gives the menu bar icon its name for VoiceOver, and sets `pressed` as the handler for a press
/// with the keyboard or VoiceOver. Main thread only. Returns whether the icon was found.
pub fn name_icon(says: &str, pressed: impl Fn() + Send + Sync + 'static) -> bool {
    *ICON.lock().unwrap() = Some(std::sync::Arc::new(pressed));
    let says = cstr(says);
    // SAFETY: a C string that outlives the call, which copies it.
    unsafe { so_icon_name(says.as_ptr(), icon_pressed) != 0 }
}

/// Closes card `id`, if it is the one that is open.
pub fn close(id: u64) {
    so_card_close(id)
}

/// Changes what card `id` says, if it is still open: its body, and a note with the title of the
/// note's button. `None` leaves each as it is; an empty title leaves the button out. `may` says
/// whether a question can still be answered with yes.
pub fn say(id: u64, body: Option<&str>, note: Option<(&str, &str)>, may: bool) {
    let body = body.map(cstr);
    let note = note.map(|(n, a)| (cstr(n), cstr(a)));
    let null = std::ptr::null();
    // SAFETY: C strings that outlive the call, which copies them, or null for what stays as it is.
    unsafe {
        so_card_say(
            id,
            body.as_ref().map_or(null, |b| b.as_ptr()),
            note.as_ref().map_or(null, |n| n.0.as_ptr()),
            note.as_ref().map_or(null, |n| n.1.as_ptr()),
            may.into(),
        )
    }
}

/// What the window shows, for tests.
#[cfg(feature = "self-test")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    pub kind: Kind,
    pub title: String,
    pub text: String,
    /// The line under the text.
    pub count: String,
    pub body: String,
    pub note: String,
    pub yes: String,
    pub no: String,
    /// The yes button is enabled.
    pub may: bool,
    pub has_keyboard: bool,
}

/// Reads what the window shows from its own views. `None` when no window is open. For tests.
#[cfg(feature = "self-test")]
pub fn seen() -> Option<Seen> {
    // SAFETY: a string made for this call, or null; it is copied and freed once.
    let s = unsafe { taken(so_card_seen()) }?;
    let v: Vec<&str> = s.split('\u{1f}').collect();
    let [kind, title, text, body, note, yes, no, may, key, count] = v[..] else {
        return None;
    };
    Some(Seen {
        kind: match kind {
            "1" => Kind::Line,
            "2" => Kind::Question,
            _ => Kind::Said,
        },
        title: title.into(),
        text: text.into(),
        count: count.into(),
        body: body.into(),
        note: note.into(),
        yes: yes.into(),
        no: no.into(),
        may: may == "1",
        has_keyboard: key == "1",
    })
}

/// Presses a button of the card as the user would. Returns false if it is not there or can't be
/// pressed.
#[cfg(feature = "self-test")]
pub fn press(what: Press) -> bool {
    let n = Press::ALL.iter().find(|(_, p)| *p == what).unwrap().0;
    so_card_press(n) != 0
}

/// The number of the button that shows or hides the text (`SOPressEye` in `card.m`). `card.m`
/// handles that button itself, so it is not a [`Press`].
#[cfg(feature = "self-test")]
const SHOW_OR_HIDE: i32 = 7;

/// Presses the button that shows or hides the text.
#[cfg(feature = "self-test")]
pub fn press_show() -> bool {
    so_card_press(SHOW_OR_HIDE) != 0
}

/// Keeps the panel open when the real mouse is clicked elsewhere, so that somebody who uses the Mac
/// during a test does not close what the test looks at. The test's own clicks still count.
#[cfg(feature = "self-test")]
pub fn no_hands(on: bool) {
    so_card_no_hands(on.into())
}

/// Draws the card into a PNG at `path`, for a look by eye. Returns whether the file was written.
#[cfg(feature = "self-test")]
pub fn picture(path: &str) -> bool {
    let path = cstr(path);
    // SAFETY: a C string that outlives the call, which copies it.
    unsafe { so_card_picture(path.as_ptr()) == 0 }
}

// SAFETY: these functions are in `card.m`, with the same types. A `safe` one takes no pointer it
// could use wrongly, and goes to the main thread itself when it needs it.
unsafe extern "C" {
    safe fn so_card_on(cb: extern "C" fn(i32, u64));
    fn so_card_show(card: *const Raw);
    fn so_card_lines(text: *const c_char) -> u64;
    safe fn so_card_close(id: u64);
    fn so_card_say(
        id: u64,
        body: *const c_char,
        note: *const c_char,
        action: *const c_char,
        may: i32,
    );
    #[cfg(feature = "self-test")]
    safe fn so_card_seen() -> *mut c_char;
    #[cfg(feature = "self-test")]
    safe fn so_card_press(what: i32) -> i32;
    #[cfg(feature = "self-test")]
    fn so_card_picture(path: *const c_char) -> i32;
    #[cfg(feature = "self-test")]
    safe fn so_card_no_hands(on: i32);
}

// SAFETY: this function is in `front.m`, with the same types. It takes no pointer to data.
unsafe extern "C" {
    safe fn so_front_on(cb: extern "C" fn(i32, i32));
}

// SAFETY: this function is in `statusicon.m`, with the same types.
unsafe extern "C" {
    fn so_icon_name(says: *const c_char, pressed: extern "C" fn()) -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    /// Copies `text` to the test clipboard `name` from another process, as a Mac app would.
    fn copied_by_another_program(name: &str, text: &str) {
        let js = format!(
            "ObjC.import('AppKit'); var p = $.NSPasteboard.pasteboardWithName('{name}'); \
             p.clearContents; p.setStringForType('{text}', 'public.utf8-plain-text');"
        );
        let ok = Command::new("osascript")
            .args(["-l", "JavaScript", "-e", &js])
            .status()
            .unwrap();
        assert!(ok.success());
    }

    /// New numbers and words keep the panel's shape. A Space that stops, a line that appears, or
    /// *More* changes it.
    #[test]
    fn the_panel_is_built_again_only_when_its_shape_changes() {
        let row = Row {
            id: "work".into(),
            sub: "Quiet, 1 window open".into(),
            meter: 1,
            button: "Open".into(),
            enabled: true,
            ..Default::default()
        };
        let mut p = Panel::default();
        p.running.rows = vec![row];
        p.running.sound = Some(SoundAll {
            on: true,
            ..Default::default()
        });
        p.today.at = Some(1);
        let was = p.shape();
        p.running.rows[0].sub = "Busy, 1 window open".into();
        p.running.rows[0].meter = 5;
        p.running.load = "a lot".into();
        p.status = "2 Spaces open".into();
        p.today.at = Some(2);
        p.running.sound.as_mut().unwrap().on = false;
        assert_eq!(p.shape(), was);
        // A line that appears under the switch moves what is below it. Other words in that line
        // don't.
        p.running.sound.as_mut().unwrap().how = "Off in Work".into();
        let with_line = p.shape();
        assert_ne!(with_line, was);
        p.running.sound.as_mut().unwrap().how = "Off in Money".into();
        assert_eq!(p.shape(), with_line);
        p.running.rows[0].button = "Start".into();
        assert_ne!(p.shape(), with_line);
        p.more = true;
        assert_ne!(p.shape(), with_line);
    }

    /// A text that does not fit into the panel is recognised, whether by its line breaks, by long
    /// lines that wrap, or by tabs.
    #[test]
    fn text_taller_than_the_panel_has_its_lines_counted() {
        for all_in_view in ["", "a", "a\nb\nc\nd\ne\nf", "a\nb\nc\nd\ne\nf\n"] {
            assert_eq!(lines_past_view(all_in_view), None, "{all_in_view:?}");
        }
        assert_eq!(lines_past_view("a\nb\nc\nd\ne\nf\nrm -r x"), Some(7));
        assert_eq!(lines_past_view(&"\n".repeat(20)), Some(20));
        // Few line breaks and few characters, but a line that wraps.
        let wraps = format!("{}\nb\nc\nd\ne\nend", "9".repeat(60));
        assert_eq!(lines_past_view(&wraps), Some(7));
        assert!(lines_past_view(&"\t".repeat(100)).is_some());
    }

    /// SealedOff's own text is recognised and cleared; whatever else is on the clipboard stays.
    /// This is one test because the clipboard is chosen for the whole process.
    #[test]
    fn our_text_is_put_known_and_taken_off_and_nothing_else_is() {
        let name = format!("com.defoai.sealedoff.test.{}", std::process::id());
        use_test_clipboard(&name);
        let w = put("GB00 TËST".as_bytes(), 7).unwrap();
        assert_eq!(pasteboard_text().as_deref(), Some("GB00 TËST"));
        assert_eq!(pasteboard_count(), w.count);
        assert!(w.is_there());
        assert!(!Written { mark: 8, ..w }.is_there(), "another mark");
        assert!(has_text());
        assert_eq!(w.clear(), Some(pasteboard_count()));
        assert!(!has_text());
        assert_eq!(pasteboard_text(), None);
        assert_eq!(w.clear(), None, "once");
        // A copy made on the Mac in the meantime belongs to the user, and stays.
        let w = put(b"ours", 9).unwrap();
        copied_by_another_program(&name, "theirs");
        assert!(!w.is_there() && w.clear().is_none() && !clear_left());
        assert_eq!(pasteboard_text().as_deref(), Some("theirs"));
        // Bytes that are not text are not written, and the user's copy stays.
        assert_eq!(put(&[0xff, 0xfe], 1), None);
        assert_eq!(pasteboard_text().as_deref(), Some("theirs"));
        // A text left by a run that ended without clearing is cleared at the next start.
        put(b"left", 11).unwrap();
        assert!(clear_left());
        assert_eq!(pasteboard_text(), None);
        assert!(!clear_left());
        // One thread reads the clipboard while others watch it and another writes. macOS gives
        // every thread the same clipboard object, and using it from two threads at once can crash
        // the app.
        let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let more = || std::time::Instant::now() < until;
        std::thread::scope(|t| {
            t.spawn(|| {
                while more() {
                    if let Some(w) = put(b"again", 13) {
                        w.is_there();
                        w.clear();
                    }
                }
            });
            for _ in 0..2 {
                t.spawn(|| {
                    while more() {
                        pasteboard_count();
                        has_text();
                    }
                });
            }
            while more() {
                assert!(matches!(pasteboard_text().as_deref(), None | Some("again")));
            }
        });
    }
}
