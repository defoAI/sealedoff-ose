// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps what the host knows about one running Space.
//!
//! A Space's own word is not enough for anything that matters, so what it reports about its windows
//! is kept here only after the window model (`window-core`) has checked it. What the host has seen
//! itself is kept beside it: which windows are on the screen, when the user last pressed a copy
//! key, whether a new window may take the keyboard.
//!
//! How it works:
//! - [`SpaceView`] holds the connections, the windows and that state, each behind a lock or an
//!   atomic of its own.
//! - [`Glimpse`] maps one frame of the display memory, to make a small picture of a window.
//! - [`global`] and [`split`] translate between a window's number on the Mac and its number in its
//!   Space.
//!
//! Where it fits:
//! - `opening.rs` makes one for each Space that opens, and `ending.rs` drops it.
//! - `events.rs` keeps the windows up to date; the rest of this crate and the app read them.

use crate::frame::Frame;
use sealedoff_engine::session::Session;
use sealedoff_platform_macos::apps as windowhost;
use sealedoff_platform_macos::apps::Face;
use sealedoff_protocol::evdev::{KEY_C, KEY_LEFTCTRL, KEY_RIGHTCTRL};
use sealedoff_protocol::{HostMsg, MAX_WINDOW_ID};
use sealedoff_window_core::Windows;
use std::collections::{HashMap, HashSet};
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A Space that is open on this Mac: its connections, its windows, and what the user did in it
/// lately.
pub struct SpaceView {
    pub id: String,
    /// Its display slot, which is part of the number of each of its windows on the Mac.
    pub slot: u8,
    /// How its windows look. The name, colour and symbol can change while the Space runs.
    pub(crate) frame: Mutex<Frame>,
    /// The apps that were launched since it opened, oldest first.
    pub(crate) launched: Mutex<Vec<String>>,
    /// Which app each window belongs to, and the app that is opening now.
    pub(crate) launches: crate::launches::Launches,
    /// The name and icon for the Dock of each app that was opened.
    pub(crate) faces: Mutex<HashMap<String, Face>>,
    /// The queue of messages to its compositor.
    pub(crate) writer: crate::outbox::Outbox,
    /// Its windows, as the window model has checked them.
    pub(crate) windows: Arc<Mutex<Windows>>,
    /// The size of its display memory in bytes.
    pub(crate) memory: u64,
    /// A read-only handle to the display memory. Each small picture of a window maps the memory for
    /// itself, so it does not depend on how long the windows' own mapping lives.
    pub(crate) look_only: Option<OwnedFd>,
    /// The session with its agent. The lock is held while an answer is waited for.
    pub(crate) session: Mutex<Session>,
    /// The windows that the Mac shows now, as the host counts them.
    pub(crate) shown: Mutex<HashSet<u32>>,
    /// Whether it has shown a window since it opened.
    pub(crate) ever_shown: AtomicBool,
    /// Whether it is ending, so that it is not ended twice.
    pub(crate) ending: AtomicBool,
    /// Whether its start-up script still runs. No app is opened until it has ended.
    pub(crate) setting_up: AtomicBool,
    /// Until when its next window may take the keyboard, because the user just opened something.
    pub(crate) focus_grant: Mutex<Option<Instant>>,
    /// When the user last refused to let a file out to a throwaway.
    pub(crate) said_no_at: Mutex<Option<Instant>>,
    /// When the user last pressed a copy key in one of its windows, and last clicked there. A copy
    /// counts only soon after one of these.
    pub(crate) copy_key_at: Mutex<Option<Instant>>,
    pub(crate) click_at: Mutex<Option<Instant>>,
    /// Whether Ctrl is held down in it, to recognise the copy keys.
    pub(crate) ctrl: AtomicBool,
    /// The buttons its windows show beside their tag.
    pub(crate) chips: Mutex<Vec<windowhost::Chip>>,
    /// Whether its compositor takes composed text, and the Mac's keyboard layout key by key.
    pub(crate) takes_text: AtomicBool,
    /// The keyboard layout whose notice the user has read. The notice says that the Space types
    /// with another layout.
    pub(crate) layout_read: Mutex<String>,
}

impl SpaceView {
    /// Lets the next window take the keyboard, because the user opened something here.
    pub(crate) fn grant_focus(&self) {
        *self.focus_grant.lock().unwrap() = Some(Instant::now() + FOCUS_GRANT);
    }

    /// Uses up the permission given by [`Self::grant_focus`]. Returns whether there was one that
    /// had not run out.
    pub(crate) fn take_focus_grant(&self) -> bool {
        self.focus_grant
            .lock()
            .unwrap()
            .take()
            .is_some_and(|until| Instant::now() < until)
    }

    /// Notes a key that went down or up in one of its windows, to recognise a copy. `used` says
    /// whether the user really pressed it there, and is asked only for a copy key.
    pub(crate) fn key(&self, code: u32, pressed: bool, used: impl FnOnce() -> bool) {
        if code == KEY_LEFTCTRL || code == KEY_RIGHTCTRL {
            self.ctrl.store(pressed, Ordering::SeqCst);
        } else if pressed && COPY_KEYS.contains(&code) && self.ctrl.load(Ordering::SeqCst) && used()
        {
            *self.copy_key_at.lock().unwrap() = Some(Instant::now());
        }
    }

    /// Notes that the user clicked in one of its windows just now.
    pub(crate) fn clicked(&self) {
        *self.click_at.lock().unwrap() = Some(Instant::now());
    }

    /// Returns whether one of its windows has the keyboard, which means that the user is working in
    /// it.
    pub(crate) fn has_keyboard(&self) -> bool {
        windowhost::key_window().is_some_and(|k| split(k).0 == self.slot)
    }

    /// Sends `msg` to its compositor, without waiting.
    pub(crate) fn send(&self, msg: &HostMsg) {
        self.writer.send(msg);
    }

    /// Returns how the app of window `w` appears in the Dock. If the host does not know the app,
    /// that is the Space itself.
    pub(crate) fn face(&self, w: u32) -> Face {
        self.launches
            .owner(w)
            .and_then(|app| self.faces.lock().unwrap().get(&app).cloned())
            .unwrap_or_else(Face::space)
    }

    /// Returns its name.
    pub fn name(&self) -> String {
        self.frame.lock().unwrap().name.clone()
    }

    /// Returns how its windows look.
    pub fn frame(&self) -> Frame {
        self.frame.lock().unwrap().clone()
    }

    /// Returns the titles of its open windows. They are the guest's own text, and must only be
    /// shown as such.
    pub fn window_titles(&self) -> Vec<String> {
        self.windows
            .lock()
            .unwrap()
            .iter()
            .map(|w| w.title.clone())
            .collect()
    }

    /// Returns its open windows, oldest first: the app each belongs to (empty if the host does not
    /// know) and its title, which is the guest's own text.
    pub fn open_items(&self) -> Vec<(String, String)> {
        self.windows
            .lock()
            .unwrap()
            .iter()
            .map(|w| {
                (
                    self.launches.owner(w.id).unwrap_or_default(),
                    w.title.clone(),
                )
            })
            .collect()
    }

    /// Returns its open windows for the Space's page in the app, oldest first.
    pub fn open_windows(&self) -> Vec<OpenWindow> {
        self.windows
            .lock()
            .unwrap()
            .iter()
            .map(|w| OpenWindow {
                id: w.id,
                app: self.launches.owner(w.id).unwrap_or_default(),
                title: w.title.clone(),
                frame: w.frames,
            })
            .collect()
    }

    /// Makes a small picture of `window` from its last whole frame.
    ///
    /// Returns `None` for a window that is gone or has drawn nothing. The caller decides whether a
    /// picture of this Space may be made at all.
    pub fn picture(&self, window: u32) -> Option<sealedoff_window_core::picture::Picture> {
        let (at, width, height) = {
            let windows = self.windows.lock().unwrap();
            let w = windows.get(window).filter(|w| w.frames > 0)?;
            (w.frame().0, w.width, w.height)
        };
        let seen = self.frame_at(at, width, height)?;
        sealedoff_window_core::picture::shrink(width, height, |x, y| {
            seen.pixel(y as usize * width as usize + x as usize)
        })
    }

    /// Maps the frame that starts at `at` in the display memory. Returns `None` unless all of it
    /// lies inside.
    fn frame_at(&self, at: u64, width: u32, height: u32) -> Option<Glimpse> {
        let bytes = width as u64 * height as u64 * 4;
        if at.checked_add(bytes)? > self.memory {
            return None;
        }
        Glimpse::of(self.look_only.as_ref()?, at, bytes as usize)
    }

    /// Returns the apps that were launched since it opened, oldest first.
    pub fn launched(&self) -> Vec<String> {
        self.launched.lock().unwrap().clone()
    }

    /// Returns how many windows each app has open, in the order in which the apps were launched.
    pub fn app_windows(&self) -> Vec<(String, usize)> {
        let open: Vec<u32> = self.windows.lock().unwrap().iter().map(|w| w.id).collect();
        self.launches.counts(&open, &self.launched())
    }

    /// Returns the app that is opening now, if there is one.
    pub fn opening(&self) -> Option<String> {
        self.launches.waiting_for()
    }

    /// Returns the numbers that its open windows have on the Mac.
    pub fn windows(&self) -> Vec<u32> {
        let w = self.windows.lock().unwrap();
        w.iter().map(|x| global(self.slot, x.id)).collect()
    }

    /// Returns its first window that has drawn: the window's number on the Mac, its width and
    /// height, and its frame.
    #[cfg(feature = "self-test")]
    fn first_drawn(&self) -> Option<(u32, u32, u32, Glimpse)> {
        let (id, at, width, height) = {
            let windows = self.windows.lock().unwrap();
            let w = windows.iter().find(|w| w.frames > 0)?;
            (w.id, w.frame().0, w.width, w.height)
        };
        let seen = self.frame_at(at, width, height)?;
        Some((global(self.slot, id), width, height, seen))
    }

    /// Returns one pixel of its first window that has drawn. Self-tests look for a menu there.
    #[cfg(feature = "self-test")]
    pub fn pixel_at(&self, x: u32, y: u32) -> Option<u32> {
        let (_, width, height, seen) = self.first_drawn()?;
        (x < width && y < height).then(|| seen.pixel(y as usize * width as usize + x as usize))
    }

    /// Returns its first window that has drawn: the width, the height, and each pixel as
    /// 0xAARRGGBB. The developer's CLI makes pictures of it, to check fonts and languages in a
    /// Space.
    #[cfg(feature = "self-test")]
    pub fn first_picture(&self) -> Option<(u32, u32, Vec<u32>)> {
        let (_, width, height, seen) = self.first_drawn()?;
        let all = width as usize * height as usize;
        Some((width, height, (0..all).map(|i| seen.pixel(i)).collect()))
    }

    /// Returns the first three pixels of its first window that has drawn. The test app shows its
    /// counters there.
    #[cfg(feature = "self-test")]
    pub fn first_pixels(&self) -> Option<(u32, [u32; 3])> {
        let (window, _, _, seen) = self.first_drawn()?;
        (seen.pixels >= 3).then(|| (window, [0, 1, 2].map(|i| seen.pixel(i))))
    }
}

/// One open window, for the Space's page in the app.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenWindow {
    /// The Space's number for the window.
    pub id: u32,
    /// The app that the window belongs to, or empty if the host does not know.
    pub app: String,
    /// The window's title, which is the guest's own text.
    pub title: String,
    /// How many frames the window has drawn. At 0 there is nothing to show yet.
    pub frame: u64,
}

/// One frame of the display memory, mapped for reading. Dropping it removes the mapping. The guest
/// may go on drawing in the frame while it is read.
struct Glimpse {
    map: *mut libc::c_void,
    /// The length of the mapping in bytes.
    len: usize,
    /// Where the frame starts inside the mapping, which itself has to start at a page.
    skip: usize,
    /// How many pixels the frame has.
    pixels: usize,
}

impl Glimpse {
    /// Maps the `bytes` bytes at `at` in `memory`. The caller makes sure that they lie inside.
    /// Returns `None` if the frame is empty, does not start at a whole pixel, or can't be mapped.
    fn of(memory: &OwnedFd, at: u64, bytes: usize) -> Option<Self> {
        // SAFETY: this system call only returns a value.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as u64;
        let start = at - at % page;
        let skip = (at - start) as usize;
        // The guest chooses where its frames lie, so a start that is not at a whole pixel is
        // refused.
        if bytes == 0 || !skip.is_multiple_of(4) {
            return None;
        }
        let len = skip + bytes;
        // SAFETY: this makes a new mapping of an open descriptor at an address that the kernel
        // chooses, and the result is checked below. The caller keeps `at` and `bytes` within the
        // memory's size.
        let map = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_SHARED,
                memory.as_raw_fd(),
                start as libc::off_t,
            )
        };
        (map != libc::MAP_FAILED).then_some(Self {
            map,
            len,
            skip,
            pixels: bytes / 4,
        })
    }

    /// Returns pixel `i` of the frame as it is at this moment.
    fn pixel(&self, i: usize) -> u32 {
        assert!(i < self.pixels);
        // SAFETY: the address is inside the mapping, which lives as long as `self`, and it is
        // aligned, since `of` refuses a start that is not at a whole pixel. The read is volatile
        // because the guest may write there meanwhile.
        unsafe {
            std::ptr::read_volatile((self.map as *const u8).add(self.skip).cast::<u32>().add(i))
        }
    }
}

impl Drop for Glimpse {
    fn drop(&mut self) {
        // SAFETY: this removes the whole mapping made in `of`, once. No reference into it is ever
        // handed out.
        unsafe { libc::munmap(self.map, self.len) };
    }
}

/// How many Spaces can be open at once.
pub(crate) const SLOTS: usize = 32;

/// Returns the number on the Mac of window `window` of the Space in display slot `slot`.
pub fn global(slot: u8, window: u32) -> u32 {
    windowhost::in_slot(slot, window)
}

/// Splits a window's number on the Mac into the display slot of its Space and the window's own
/// number there.
pub(crate) fn split(global: u32) -> (u8, u32) {
    (windowhost::slot_of(global), global & MAX_WINDOW_ID)
}

/// How long the first window may take the keyboard after the user opened something in a Space. An
/// app that starts for the first time needs seconds.
const FOCUS_GRANT: Duration = Duration::from_secs(30);

/// The Linux key codes of X and Insert.
const KEY_X: u32 = 45;
const KEY_INSERT: u32 = 110;

/// The keys that copy while Ctrl is held down.
const COPY_KEYS: [u32; 3] = [KEY_C, KEY_X, KEY_INSERT];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_glimpse_reads_one_frame_wherever_it_starts_and_nothing_can_be_written_through_it() {
        // SAFETY: this system call only returns a value.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
        let m = sealedoff_hypervisor::process::DisplayMemory::create(page * 4).unwrap();
        let at = page + 40;
        for i in 0..8u32 {
            // SAFETY: the address is aligned, and inside the four pages made above.
            unsafe {
                (m.as_ptr().add(at) as *mut u32)
                    .add(i as usize)
                    .write(i + 1)
            };
        }
        let fd = m.read_only().unwrap();
        let g = Glimpse::of(&fd, at as u64, 32).unwrap();
        assert_eq!((g.pixel(0), g.pixel(7)), (1, 8));
        // A picture that is being made still works after the windows' own mapping is gone.
        drop(m);
        assert_eq!(g.pixel(3), 4);
        assert!(Glimpse::of(&fd, at as u64 + 1, 32).is_none(), "off a pixel");
        assert!(Glimpse::of(&fd, at as u64, 0).is_none());
    }
}
