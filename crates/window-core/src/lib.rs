// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Models the windows of a Linux Space and the user's keys, without any platform API.
//!
//! A Space's compositor draws every window into memory that the engine made, and tells the Mac
//! where each window lies in it and what has changed. None of that is trusted. A window must fit
//! into that memory and must not overlap another, and a message must name a window that exists. The
//! title is shown inside the Mac's own frame, and the Space's name and colour around it never come
//! from the guest.
//!
//! How it works:
//! 1. The compositor gives each window two slots of the same size, one after the other. It draws
//!    into one while the other is shown.
//! 2. [`Windows::apply`] checks each message against the memory and the other windows, and returns
//!    what has changed.
//! 3. The window host draws the current slot ([`Window::frame`]), and takes the changed parts with
//!    [`Windows::take_damage`].
//!
//! The files beside this one:
//! - `keys.rs`: the Mac's keys as Linux keys, with the Mac's shortcuts.
//! - `layout.rs`: the Mac's keyboard layout, as a Space is told of it.
//! - `compose.rs`: text composed with the Mac's input methods.
//! - `picture.rs`: a small picture of a window.
//!
//! Where it fits:
//! - `crates/desktop-macos` keeps one [`Windows`] for each open Space, and applies the guest's
//!   messages to it. The developer's CLI does the same.
//! - `crates/platform-macos` draws the windows and uses the files for keys and text.

#![forbid(unsafe_code)]

pub mod compose;
pub mod keys;
pub mod layout;
pub mod picture;

/// The most changed rectangles kept for a window until they are read.
pub const MAX_DAMAGE: usize = 64;

pub use sealedoff_protocol::TextField;
use sealedoff_protocol::{GuestMsg, Rect};
use std::collections::BTreeMap;

/// Why a guest's message about a window was refused.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum WindowError {
    #[error("window {0}: its slots fall outside the display memory")]
    OutOfBounds(u32),
    #[error("window {0}: its slots overlap window {1}")]
    Overlap(u32, u32),
    #[error("window {0} does not exist")]
    Unknown(u32),
    #[error("window {0} already exists")]
    Exists(u32),
    #[error("too many windows")]
    TooMany,
}

/// The most windows one Space may have open.
pub const MAX_WINDOWS: usize = 64;

/// One window of a Space. Its place has been checked against the display memory and the other
/// windows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Window {
    pub id: u32,
    pub width: u32,
    pub height: u32,
    /// The guest's text, which is shown inside the Mac's frame.
    pub title: String,
    /// Where the first slot begins in the display memory, in bytes.
    offset: u64,
    /// The slot (0 or 1) with the latest finished frame.
    pub slot: u32,
    /// What has changed since the Mac last drew, in the window's pixels.
    pub damage: Vec<Rect>,
    /// How many frames the guest has finished.
    pub frames: u64,
    /// Where composed text goes, as the guest says. Read it with [`Window::field`].
    field: TextField,
}

impl Window {
    /// Returns where composed text goes in this window. The text cursor is kept inside the window,
    /// because the Mac's candidate window opens beside it and the guest must not be able to place
    /// that elsewhere.
    pub fn field(&self) -> TextField {
        let mut field = self.field;
        if let TextField::Text {
            cursor: Some(r), ..
        } = &mut field
        {
            r.x = r.x.min(self.width);
            r.y = r.y.min(self.height);
            r.w = r.w.min(self.width - r.x);
            r.h = r.h.min(self.height - r.y);
        }
        field
    }

    /// Returns the size of one frame, in bytes: four for each pixel.
    fn frame_bytes(&self) -> u64 {
        self.width as u64 * self.height as u64 * 4
    }

    /// Returns where the window's two slots begin and end in the display memory.
    fn span(&self) -> (u64, u64) {
        (
            self.offset,
            self.offset.saturating_add(2 * self.frame_bytes()),
        )
    }

    /// Returns where the current frame is: its offset in the display memory, and the length of a
    /// row, both in bytes.
    pub fn frame(&self) -> (u64, u32) {
        (
            self.offset + self.slot as u64 * self.frame_bytes(),
            self.width * 4,
        )
    }
}

/// What a message has changed, for the platform's window host. Each holds the window's id.
#[derive(Debug, PartialEq, Eq)]
pub enum Change {
    Opened(u32),
    /// The window has a new size, and its frames come from new slots.
    Resized(u32),
    Damaged(u32),
    Closed(u32),
    /// Composed text goes to another place ([`Window::field`]).
    Field(u32),
}

/// The open windows of one Space. It holds only what passed the checks.
pub struct Windows {
    memory_len: u64,
    windows: BTreeMap<u32, Window>,
}

impl Windows {
    /// Makes an empty list. `memory_len` is the size in bytes of the display memory that the engine
    /// made, which no window may leave.
    pub fn new(memory_len: u64) -> Self {
        Self {
            memory_len,
            windows: BTreeMap::new(),
        }
    }

    /// Returns the window `id`.
    pub fn get(&self, id: u32) -> Option<&Window> {
        self.windows.get(&id)
    }

    /// Returns every window, in the order of their ids.
    pub fn iter(&self) -> impl Iterator<Item = &Window> {
        self.windows.values()
    }

    /// Applies a guest's message about a window, and returns what has changed. Any other message
    /// changes nothing and returns `None`. A message that is refused leaves everything as it was.
    pub fn apply(&mut self, msg: &GuestMsg) -> Result<Option<Change>, WindowError> {
        match msg {
            // A new window, whose id must not be in use.
            GuestMsg::WindowCreated {
                window,
                width,
                height,
                offset,
                title,
            } => {
                if self.windows.contains_key(window) {
                    return Err(WindowError::Exists(*window));
                }
                if self.windows.len() >= MAX_WINDOWS {
                    return Err(WindowError::TooMany);
                }
                let w = Window {
                    id: *window,
                    width: *width,
                    height: *height,
                    // Each hidden character, such as one that changes the direction of the text, is
                    // replaced by a visible mark.
                    title: sealedoff_protocol::shown(title),
                    offset: *offset,
                    slot: 0,
                    damage: Vec::new(),
                    frames: 0,
                    field: TextField::None,
                };
                self.check_place(&w)?;
                self.windows.insert(*window, w);
                Ok(Some(Change::Opened(*window)))
            }
            // A new size and new slots. The window keeps its title and its text field.
            GuestMsg::WindowResized {
                window,
                width,
                height,
                offset,
            } => {
                let old = self
                    .windows
                    .get(window)
                    .ok_or(WindowError::Unknown(*window))?;
                let w = Window {
                    width: *width,
                    height: *height,
                    offset: *offset,
                    slot: 0,
                    damage: Vec::new(),
                    ..old.clone()
                };
                self.check_place(&w)?;
                self.windows.insert(*window, w);
                Ok(Some(Change::Resized(*window)))
            }
            // A finished frame, and what is different in it.
            GuestMsg::WindowDamage {
                window,
                slot,
                rects,
            } => {
                let w = self
                    .windows
                    .get_mut(window)
                    .ok_or(WindowError::Unknown(*window))?;
                // The protocol has checked that the slot is 0 or 1. The rectangles are cut to this
                // window here.
                w.slot = *slot;
                w.frames += 1;
                for r in rects {
                    let x = r.x.min(w.width);
                    let y = r.y.min(w.height);
                    let cw = r.w.min(w.width - x);
                    let ch = r.h.min(w.height - y);
                    if cw > 0 && ch > 0 {
                        w.damage.push(Rect { x, y, w: cw, h: ch });
                    }
                }
                // If nobody reads the list it must not grow without end. Past the limit the whole
                // window counts as changed.
                if w.damage.len() > MAX_DAMAGE {
                    w.damage.clear();
                    w.damage.push(Rect {
                        x: 0,
                        y: 0,
                        w: w.width,
                        h: w.height,
                    });
                }
                Ok(Some(Change::Damaged(*window)))
            }
            GuestMsg::WindowClosed { window } => {
                self.windows
                    .remove(window)
                    .ok_or(WindowError::Unknown(*window))?;
                Ok(Some(Change::Closed(*window)))
            }
            GuestMsg::TextField { window, field } => {
                let w = self
                    .windows
                    .get_mut(window)
                    .ok_or(WindowError::Unknown(*window))?;
                w.field = *field;
                Ok(Some(Change::Field(*window)))
            }
            _ => Ok(None),
        }
    }

    /// Checks that the slots of `w` lie inside the display memory and do not overlap another
    /// window's.
    fn check_place(&self, w: &Window) -> Result<(), WindowError> {
        let (start, end) = w.span();
        if end > self.memory_len || end < start {
            return Err(WindowError::OutOfBounds(w.id));
        }
        if let Some(other) = self.windows.values().find(|o| {
            let (s, e) = o.span();
            o.id != w.id && start < e && s < end
        }) {
            return Err(WindowError::Overlap(w.id, other.id));
        }
        Ok(())
    }

    /// Returns what must be redrawn in the window `id`, and empties the list.
    pub fn take_damage(&mut self, id: u32) -> Vec<Rect> {
        self.windows
            .get_mut(&id)
            .map(|w| std::mem::take(&mut w.damage))
            .unwrap_or_default()
    }
}
