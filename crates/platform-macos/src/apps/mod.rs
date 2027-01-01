// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Gives every app in every Space a process of its own on the Mac, and sends each window's commands
//! to the right one.
//!
//! The Dock, ⌘Tab and Mission Control show one entry for each process. So each app of each Space
//! draws its windows in a process of its own ([`crate::helper`]), with the name and icon of that
//! app in that Space. This module is SealedOff's side of it, and has the same functions as
//! [`crate::windowhost`]: a caller need not know which process draws a window.
//!
//! - **SealedOff decides, the process draws.** An event counts only for a window that SealedOff
//!   gave to the process it came from. A ⌘V, a copy, the keyboard's layout and the claim to have
//!   the keyboard count only from the app that macOS says is in front.
//! - **Handing on the front.** macOS lets only the app in front give its place away. So before a
//!   window comes forward, whichever of our processes is in front is asked to yield. A Space's app
//!   cannot take the front by itself.
//! - **Nothing waits for a window process.** Commands go into a queue, and a window's newer frame
//!   replaces an older one that still waits. A process that stops reading is ended.
//! - **A process that crashes** has its windows opened again in a new one. When the user ends one
//!   with Force Quit, its windows count as closed. Where no process can be started, SealedOff draws
//!   the windows itself.
//!
//! How it works:
//! 1. [`start`] names the program to run. [`add_memory`] brings a Space's display memory.
//! 2. [`prepare`] starts an app's process as soon as the user starts the app; otherwise [`open`]
//!    starts it with the first window.
//! 3. [`present`], [`resize`], [`close`] and the like are sent to the process that has the window.
//! 4. A moment after its last window closed the process is let go. [`remove_memory`] ends every
//!    process of a Space that stops.
//!
//! Where it fits:
//! - `crates/desktop-macos` calls it for everything a Space shows. The app's questions come through
//!   it too ([`ask`], [`tell`]), so that they appear in front of the app they are about.
//! - The messages are in `wire.rs`, and the other side of the socket is `helper.rs`.
//!
//! The files:
//! - `mod.rs`: which windows and processes there are, and the functions others call.
//! - `process.rs`: one process: starting it, telling it what to draw, hearing its events, and what
//!   happens when it ends.
//! - `front.rs`: bringing an app or a question to the front.
//! - `simulate.rs`: key presses and clicks for self-tests.

mod front;
mod process;
#[cfg(feature = "self-test")]
mod simulate;

use crate::windowhost;
use crate::wire::{self, Down, Hello, Identity};
use process::{linger, spawn, Process};
use sealedoff_window_core::TextField;
use std::collections::{HashMap, HashSet};
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

#[cfg(feature = "self-test")]
pub use crate::alerts::ask_ticks_picture;
pub use crate::alerts::{end_questions, show_question, Tick, TickWords, Ticked};
pub use crate::clipboard::{pasteboard_count, pasteboard_text};
pub use crate::files::trash;
pub use crate::wire::Chip;
pub use front::{answer, ask, ask_ticks, come_forward, tell};
use front::{bring, Target};
#[cfg(feature = "self-test")]
pub use simulate::*;
pub use windowhost::{in_slot, slot_of};
pub use windowhost::{
    init_host, key_window, layout, on_chip, on_closed, on_keyboard, on_paste, scale, send_keys,
    set_keys, set_pointer, set_resized, set_text, Focus, Layout, Look, PointerEvent, PASTE_CHORD,
};

/// The longest app name that is shown, in characters, so that the Space's name after it stays in
/// sight.
const MAX_APP_NAME: usize = 40;

/// An app's icon in the Dock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Picture {
    /// The app has none: the Space's own symbol is drawn.
    Space,
    /// The name of an SF Symbol.
    Symbol(&'static str),
    /// 64×64 RGBA pixels.
    Pixels(Vec<u8>),
}

/// Which app a window belongs to, as SealedOff recorded it, and how that app looks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Face {
    /// The app's id in the Space. Empty for a window that SealedOff could not match to an app.
    pub id: String,
    /// The app's name. When it is empty, the Space's name stands alone.
    pub name: String,
    pub picture: Picture,
}

impl Face {
    /// Returns the face of a window that belongs to no known app: that of the Space itself.
    pub fn space() -> Face {
        Face {
            id: String::new(),
            name: String::new(),
            picture: Picture::Space,
        }
    }
}

/// The titles of the menu items, in this order: hide, hide others, show all, quit, Window,
/// minimize, zoom, bring all to front. `{app}` in them stands for the app's name.
pub type Words = [String; 8];

/// Names a process: the display slot of its Space, and the app's id in that Space.
type Key = (u8, String);

/// A window that a process draws, with all that is needed to open it again in another process.
struct Window {
    /// The process that draws it.
    key: Key,
    /// The command that opens the window, with its present size and look.
    open: Down,
    /// The command that shows the last frame.
    frame: Option<Down>,
    /// The command that says where composed text goes.
    field: Option<Down>,
}

/// Who a process is: its app, and the name and look of its Space.
struct Who {
    face: Face,
    look: wire::Look,
    space: String,
}

/// A Space's display memory, for the processes that draw from it.
struct Memory {
    len: usize,
    /// A descriptor that can only read it.
    view: OwnedFd,
}

/// Everything this module knows: the windows, the processes, and what a process started later must
/// be told.
#[derive(Default)]
struct Router {
    /// `sealedoff-window`, or `None` before [`start`]. SealedOff then draws every window itself.
    program: Option<PathBuf>,
    words: Words,
    memories: HashMap<u8, Memory>,
    processes: HashMap<Key, Arc<Process>>,
    windows: HashMap<u32, Window>,
    /// When each app's process crashed lately.
    crashes: HashMap<Key, Vec<Instant>>,
    /// Who each process is, to name the one that replaces it, and to compare with a Space's new
    /// look.
    faces: HashMap<Key, Who>,
    /// The chips beside the tag, by display slot.
    chips: HashMap<u8, Vec<Chip>>,
    /// The Spaces that are paused behind a lock. None of their windows is shown, not even one that
    /// opens meanwhile.
    hidden: HashSet<u8>,
}

/// The one [`Router`].
static ROUTER: OnceLock<Mutex<Router>> = OnceLock::new();

/// Locks the router. Nothing may wait for the main thread while it is held.
fn router() -> std::sync::MutexGuard<'static, Router> {
    ROUTER.get_or_init(Default::default).lock().unwrap()
}

/// Returns the name for the Dock: the app's name, then the Space's.
///
/// The app's name comes from inside the Space. It is put on one line, cleaned of hidden characters
/// and cut short, so that the Space's name always shows.
fn full_name(app: &str, space: &str) -> String {
    let app: String = app.chars().filter(|c| !c.is_control()).collect();
    // Hidden characters could turn the text around, and with it the Space's name.
    let app = sealedoff_protocol::without_hidden(&app);
    let app = app.trim();
    if app.is_empty() {
        return space.to_string();
    }
    let short = if sealedoff_protocol::seen(app) > MAX_APP_NAME {
        let cut = sealedoff_protocol::first_seen(app, MAX_APP_NAME - 1);
        format!("{}…", cut.trim_end())
    } else {
        app.to_string()
    };
    // With a name that runs right to left, isolate marks keep the order: the app's name, then the
    // Space's.
    match short
        .chars()
        .chain(space.chars())
        .any(sealedoff_words::runs_right_to_left)
    {
        true => format!("\u{2068}{short}\u{2069} – \u{2068}{space}\u{2069}"),
        false => format!("{short} – {space}"),
    }
}

/// Returns how the process of an app appears on the Mac: its name, its icon and its menus.
fn identity(face: &Face, look: Look<'_>, space: &str, words: &Words) -> Identity {
    let name = full_name(&face.name, space);
    let (rgba, glyph) = match &face.picture {
        Picture::Space => (None, String::new()),
        Picture::Symbol(s) => (None, s.to_string()),
        Picture::Pixels(p) => (Some(wire::hex(p)), String::new()),
    };
    Identity {
        menu: words
            .clone()
            .map(|w| sealedoff_words::Words::load().fill(&w, &[("app", &name)])),
        name,
        rgba,
        glyph,
        look: look.into(),
    }
}

/// Makes each app draw in a process of its own from now on. `program` is `sealedoff-window` in its
/// signed bundle. Main thread, after the window host was started.
pub fn start(program: PathBuf, words: Words) {
    windowhost::on_front(came);
    windowhost::watch_front();
    let mut r = router();
    r.program = Some(program);
    r.words = words;
}

/// Handles process `pid` coming to the front: what it claimed about the keyboard before macOS
/// reported the change counts from now on.
extern "C" fn came(pid: i32) {
    // On a thread of its own, because the main thread must not wait for a lock here.
    let _ = std::thread::Builder::new().spawn(move || {
        let p = router().processes.values().find(|p| p.pid == pid).cloned();
        if let Some(p) = p {
            p.heed_claims(windowhost::front());
        }
    });
}

/// Returns whether a click or a copy key in `window` came from the user: its app must be in front.
/// For a window that SealedOff draws itself this is always true.
pub fn is_used(window: u32) -> bool {
    let p = {
        let r = router();
        let key = r.windows.get(&window).map(|w| &w.key);
        key.and_then(|k| r.processes.get(k)).cloned()
    };
    p.is_none_or(|p| p.is_used())
}

/// Does the same as [`windowhost::add_memory`], and keeps `view` for the Space's window processes.
/// They get it as it is, so it must be a descriptor that can only read.
pub fn add_memory(slot: u8, view: OwnedFd, len: usize) -> std::io::Result<()> {
    windowhost::add_memory(slot, &view, len)?;
    router().memories.insert(slot, Memory { len, view });
    Ok(())
}

/// Ends the Space's window processes, then does the same as [`windowhost::remove_memory`].
pub fn remove_memory(slot: u8) {
    // Forget all that belongs to the Space.
    let ended: Vec<Arc<Process>> = {
        let mut r = router();
        r.memories.remove(&slot);
        r.windows.retain(|w, _| slot_of(*w) != slot);
        r.crashes.retain(|k, _| k.0 != slot);
        r.chips.remove(&slot);
        r.hidden.remove(&slot);
        r.faces.retain(|k, _| k.0 != slot);
        let keys: Vec<Key> = r
            .processes
            .keys()
            .filter(|k| k.0 == slot)
            .cloned()
            .collect();
        keys.iter().filter_map(|k| r.processes.remove(k)).collect()
    };
    // Tell all of them first, so that they end at the same time, and then wait for each.
    for p in &ended {
        p.release();
    }
    for p in &ended {
        p.end();
    }
    awake();
    windowhost::chips(slot, &[]);
    windowhost::remove_memory(slot);
}

/// Turns App Nap off while there is a window process, and on again after the last one.
fn awake() {
    let any = !router().processes.is_empty();
    windowhost::stay_awake(any);
}

/// Returns the process of app `face` in the Space at `slot`, and starts it if there is none.
///
/// Returns `None` when it cannot be started: SealedOff then draws the window itself.
fn process(
    r: &mut Router,
    slot: u8,
    face: &Face,
    look: Look<'_>,
    space: &str,
) -> Option<Arc<Process>> {
    let key = (slot, face.id.clone());
    if let Some(p) = r.processes.get(&key) {
        return Some(p.clone());
    }
    let program = r.program.as_ref()?;
    let memory = r.memories.get(&slot)?;
    let hello = Hello {
        slot,
        memory: memory.len,
        identity: identity(face, look, space, &r.words),
    };
    match spawn(program, key.clone(), &hello, &memory.view) {
        Ok(p) => {
            // Sent before any window, so that none appears while the Space is paused.
            if r.hidden.contains(&slot) {
                p.send(Down::Hidden { hidden: true });
            }
            if let Some(chips) = r.chips.get(&slot).filter(|c| !c.is_empty()) {
                p.send(Down::Chips {
                    chips: chips.clone(),
                });
            }
            r.processes.insert(key, p.clone());
            windowhost::stay_awake(true);
            Some(p)
        }
        Err(e) => {
            sealedoff_devlog::event!(
                Error,
                "window",
                "-",
                "no window process ({e}): SealedOff draws the window itself"
            );
            None
        }
    }
}

/// Starts app `face`'s process before its first window comes, so that the window need not wait for
/// it.
///
/// Until then the process shows nothing and is not in the Dock. Call [`let_go`] when the launch is
/// over.
pub fn prepare(slot: u8, face: &Face, look: Look<'_>, space: &str) {
    let mut r = router();
    r.faces.insert(
        (slot, face.id.clone()),
        Who {
            face: face.clone(),
            look: look.into(),
            space: space.into(),
        },
    );
    if let Some(p) = process(&mut r, slot, face, look, space) {
        p.held.store(true, Ordering::SeqCst);
    }
}

/// Ends what [`prepare`] began: the launch is over, with a window or without. A process without a
/// window ends soon.
pub fn let_go(slot: u8, app: &str) {
    let p = router().processes.get(&(slot, app.to_string())).cloned();
    if let Some(p) = p {
        p.held.store(false, Ordering::SeqCst);
        linger(&p);
    }
}

/// Opens a window in the process of app `face`, as [`windowhost::open`] does.
///
/// `tag` is the text on the frame. `space` is the Space's name alone, for the Dock.
#[allow(clippy::too_many_arguments)] // each is a part of what is shown
pub fn open(
    window: u32,
    width: u32,
    height: u32,
    look: Look<'_>,
    tag: &str,
    title: &str,
    focus: Focus,
    face: &Face,
    space: &str,
) {
    let slot = slot_of(window);
    let command = Down::Open {
        window,
        width,
        height,
        look: look.into(),
        tag: tag.into(),
        title: title.into(),
        focus: match focus {
            Focus::Behind => 0,
            Focus::SameSpace => 1,
            Focus::UserOpened => 2,
        },
    };
    let p = {
        let mut r = router();
        // The Space has just closed, so there is nothing to draw.
        if r.program.is_some() && !r.memories.contains_key(&slot) {
            return;
        }
        r.faces.insert(
            (slot, face.id.clone()),
            Who {
                face: face.clone(),
                look: look.into(),
                space: space.into(),
            },
        );
        let p = process(&mut r, slot, face, look, space);
        if let Some(p) = &p {
            // A window that is opened again after a crash takes the keyboard from nobody.
            let mut kept = command.clone();
            if let Down::Open { focus, .. } = &mut kept {
                *focus = 0;
            }
            r.windows.insert(
                window,
                Window {
                    key: p.key.clone(),
                    open: kept,
                    frame: None,
                    field: None,
                },
            );
            p.send(command);
        }
        p
    };
    // A window the user opened comes to the front. One without a process is drawn here.
    match p {
        Some(p) if focus == Focus::UserOpened => bring(Target::App(p), None),
        Some(_) => {}
        None => windowhost::open(window, width, height, look, tag, title, focus),
    }
}

/// Sends `d` to the process that draws `window`, and keeps what a new process would need. Returns
/// false when SealedOff draws the window itself.
fn route(window: u32, d: Down) -> bool {
    let mut r = router();
    let Some(w) = r.windows.get_mut(&window) else {
        return false;
    };
    match (&d, &mut w.open) {
        (Down::Present { .. }, _) => w.frame = Some(d.clone()),
        (Down::Field { .. }, _) => w.field = Some(d.clone()),
        (
            Down::Resize { width, height, .. },
            Down::Open {
                width: w0,
                height: h0,
                ..
            },
        ) => {
            (*w0, *h0) = (*width, *height);
            w.frame = None;
        }
        _ => {}
    }
    let key = w.key.clone();
    if let Some(p) = r.processes.get(&key) {
        p.send(d);
    }
    true
}

/// Does the same as [`windowhost::present`], and keeps the frame in case the process is replaced.
pub fn present(window: u32, offset: u64, width: u32, height: u32, stride: u32) {
    let d = Down::Present {
        window,
        offset,
        width,
        height,
        stride,
    };
    if !route(window, d) {
        windowhost::present(window, offset, width, height, stride)
    }
}

/// Does the same as [`windowhost::field`].
pub fn field(window: u32, field: TextField) {
    if !route(window, Down::Field { window, field }) {
        windowhost::field(window, field)
    }
}

/// Does the same as [`windowhost::resize`].
pub fn resize(window: u32, width: u32, height: u32) {
    let d = Down::Resize {
        window,
        width,
        height,
    };
    if !route(window, d) {
        windowhost::resize(window, width, height)
    }
}

/// Does the same as [`windowhost::close`]. The process ends a moment after its last window.
pub fn close(window: u32) {
    if !route(window, Down::Close { window }) {
        return windowhost::close(window);
    }
    windowhost::key_moved(window, false);
    let p = {
        let mut r = router();
        let key = r.windows.remove(&window).map(|w| w.key);
        key.and_then(|k| r.processes.get(&k).cloned())
    };
    if let Some(p) = p {
        linger(&p);
    }
}

/// Gives a Space's windows, and its apps in the Dock, the Space's new name, colour and symbol.
pub fn restyle(slot: u8, look: Look<'_>, tag: &str, space: &str) {
    windowhost::restyle(slot, look, tag);
    let mut r = router();
    // Change what would open each window again.
    for (id, w) in r.windows.iter_mut() {
        if slot_of(*id) == slot {
            if let Down::Open {
                look: l, tag: t, ..
            } = &mut w.open
            {
                (*l, *t) = (look.into(), tag.into());
            }
        }
    }
    let Router {
        processes,
        faces,
        words,
        ..
    } = &mut *r;
    for (key, p) in processes.iter().filter(|(k, _)| k.0 == slot) {
        p.send(Down::Restyle {
            look: look.into(),
            tag: tag.into(),
        });
        // The tag can change alone, when the state of the network does. The Dock changes only with
        // the Space's name and look.
        if let Some(w) = faces
            .get_mut(key)
            .filter(|w| w.look != look.into() || w.space != space)
        {
            (w.look, w.space) = (look.into(), space.into());
            p.send(Down::Identity {
                identity: Box::new(identity(&w.face, look, space, words)),
            });
        }
    }
}

/// Sets the chips beside the tag on every window of the Space at `slot`, and on those that open
/// later.
pub fn chips(slot: u8, chips: &[Chip]) {
    windowhost::chips(slot, chips);
    let mut r = router();
    for (_, p) in r.processes.iter().filter(|(k, _)| k.0 == slot) {
        p.send(Down::Chips {
            chips: chips.into(),
        });
    }
    r.chips.insert(slot, chips.into());
}

/// Does the same as [`windowhost::set_hidden`]. While they are hidden, the Space's apps leave the
/// Dock too.
pub fn set_hidden(slot: u8, hidden: bool) {
    windowhost::set_hidden(slot, hidden);
    let mut r = router();
    match hidden {
        true => r.hidden.insert(slot),
        false => r.hidden.remove(&slot),
    };
    for (_, p) in r.processes.iter().filter(|(k, _)| k.0 == slot) {
        p.send(Down::Hidden { hidden });
    }
}

/// Brings a window to the front and gives it the keyboard.
pub fn focus(window: u32) {
    let p = {
        let r = router();
        r.windows
            .get(&window)
            .and_then(|w| r.processes.get(&w.key).cloned())
    };
    match p {
        Some(p) => {
            p.send(Down::Focus { window });
            bring(Target::App(p), None);
        }
        None => {
            bring(Target::Host, None);
            windowhost::focus(window);
        }
    }
}

/// For self-tests: returns the apps of the Space at `slot` that have a process now, each with its
/// process number.
#[cfg(feature = "self-test")]
pub fn processes(slot: u8) -> Vec<(String, i32)> {
    let mut v: Vec<(String, i32)> = router()
        .processes
        .iter()
        .filter(|(k, _)| k.0 == slot)
        .map(|(k, p)| (k.1.clone(), p.pid))
        .collect();
    v.sort();
    v
}

/// For self-tests: asks macOS now which process is in front. Returns -1 when the main thread is too
/// busy to answer.
#[cfg(feature = "self-test")]
pub fn front_now() -> i32 {
    windowhost::front_now()
}

/// Returns whether process `pid` is SealedOff or the app of one of its Spaces.
pub fn is_ours(pid: i32) -> bool {
    pid == std::process::id() as i32 || router().processes.values().any(|p| p.pid == pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spaces_name_always_shows_after_the_apps() {
        assert_eq!(full_name("Firefox", "Work"), "Firefox – Work");
        assert_eq!(full_name("", "Work"), "Work");
        assert_eq!(full_name(" \n", "Work"), "Work");
        let long = full_name(&"x".repeat(500), "Work");
        assert!(
            long.ends_with("… – Work") && long.chars().count() < 60,
            "{long}"
        );
        // Nothing in an app's name turns the Space's name around.
        assert_eq!(full_name("A\u{202e}b", "Work"), "Ab – Work");
        assert_eq!(
            full_name("Firefox", "العمل"),
            "\u{2068}Firefox\u{2069} – \u{2068}العمل\u{2069}"
        );
        assert_eq!(full_name("मेल", "仕事"), "मेल – 仕事");
        // A long name is cut between characters, never inside one.
        let long = full_name(&"👨‍👩‍👧".repeat(60), "עבודה");
        assert_eq!(
            long,
            format!(
                "\u{2068}{}…\u{2069} – \u{2068}עבודה\u{2069}",
                "👨‍👩‍👧".repeat(MAX_APP_NAME - 1)
            )
        );
    }

    #[test]
    fn an_icon_fits_in_a_line_and_comes_back_whole() {
        let pixels: Vec<u8> = (0..64 * 64 * 4).map(|i| i as u8).collect();
        let face = Face {
            id: "firefox".into(),
            name: "Firefox".into(),
            picture: Picture::Pixels(pixels.clone()),
        };
        let look = Look {
            light: [1, 2, 3],
            dark: [4, 5, 6],
            symbol: "globe",
            forgets: false,
        };
        let i = identity(&face, look, "Work", &Default::default());
        assert_eq!(wire::unhex(i.rgba.as_deref().unwrap()), Some(pixels));
        let l = wire::line(&Down::Identity {
            identity: Box::new(i),
        });
        assert!(l.len() < wire::MAX_DOWN, "{}", l.len());
    }
}
