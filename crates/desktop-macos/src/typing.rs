// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes typing in a Space work as it does on the Mac.
//!
//! A Space has a keyboard layout of its own, so the Mac's layout is sent to it. Text that is not
//! typed key by key, such as Japanese or an accented letter, is composed by the Mac's input methods
//! and sent as text. Text goes to the Space whose window it was typed in, and is not kept here.
//!
//! How it works:
//! 1. When a Space's compositor says that it can take text, it is sent the Mac's layout.
//! 2. When the Mac's layout changes, every Space is sent the new one.
//! 3. If the layout is not known, the Space types with another one, and a button on its windows
//!    says so.
//!
//! Where it fits:
//! - `events.rs` sets the callbacks up and passes on what the compositor says; plain keys are
//!   handled there too.
//! - The Mac's side is `crates/platform-macos/src/typing.rs`; the rules for composed text are in
//!   `crates/window-core/src/compose.rs`.

use crate::{split, windowhost, Desktop, SpaceView};
use sealedoff_protocol::HostMsg;
use sealedoff_window_core::compose::Do;
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// The key of the button about an unknown keyboard layout.
pub(crate) const LAYOUT: &str = "layout";

impl Desktop {
    /// Sends text composed on the Mac to the Space whose window it was typed in, from now on. Only
    /// a Space whose compositor takes text gets any.
    pub(crate) fn hook_typing(self: &Arc<Self>) {
        let d = self.clone();
        windowhost::set_text(move |window, what| {
            let (slot, window) = split(window);
            let Some(v) = d.view(slot).filter(|v| v.takes_text()) else {
                return;
            };
            v.send(&match what {
                Do::Preedit { text, from, to } => HostMsg::Preedit {
                    window,
                    text,
                    from,
                    to,
                },
                Do::Commit { text, replace } => HostMsg::Commit {
                    window,
                    text,
                    replace,
                },
                _ => return,
            });
        });
        // When a window gets the keyboard, its Space is told which window that is.
        let d = self.clone();
        windowhost::on_keyboard(move |window| {
            let (slot, window) = split(window);
            if let Some(v) = d.view(slot).filter(|v| v.takes_text()) {
                v.send(&HostMsg::Focus { window });
            }
        });
    }

    /// Gives Space `v` the keyboard layout `layout`, and updates the button that says when the
    /// layout is not known.
    pub(crate) fn types_as(self: &Arc<Self>, v: &Arc<SpaceView>, layout: &windowhost::Layout) {
        for m in layout.messages(v.takes_text()) {
            v.send(&m);
        }
        // The buttons need the engine's lock, which another thread may hold while it waits for the
        // main thread. This may be the main thread, so the update runs on a thread of its own.
        let (d, id) = (self.clone(), v.id.clone());
        std::thread::spawn(move || d.chips_shown(&id));
    }

    /// Notes that Space `v`'s compositor takes text and layouts, and sends it the layout and the
    /// window that has the keyboard. Does nothing the second time.
    pub(crate) fn takes_text(&self, v: &SpaceView) {
        if v.takes_text.swap(true, Ordering::SeqCst) {
            return;
        }
        for m in windowhost::layout().messages(true) {
            v.send(&m);
        }
        if let Some((slot, window)) = windowhost::key_window().map(split) {
            if slot == v.slot {
                v.send(&HostMsg::Focus { window });
            }
        }
        self.chips_shown(&v.id);
    }

    /// Returns the button that says that the Mac's keyboard layout is not known, and with which one
    /// Space `v` types. Returns `None` if the layout is known, or the user has pressed the button
    /// for it already.
    pub(crate) fn layout_chip(&self, v: &SpaceView) -> Option<windowhost::Chip> {
        let l = windowhost::layout();
        if !l.unknown(v.takes_text()) || *v.layout_read.lock().unwrap() == l.id {
            return None;
        }
        Some(windowhost::Chip {
            key: LAYOUT.into(),
            symbol: "keyboard".into(),
            text: self.strings.t(
                "keyboard.unknown",
                &[("name", &l.name), ("other", &l.instead)],
            ),
            say: self.strings.t("keyboard.unknown.say", &[]),
        })
    }

    /// Removes the button about the keyboard layout, since the user pressed it and so has read it.
    pub(crate) fn layout_chip_pressed(&self, v: &SpaceView) {
        *v.layout_read.lock().unwrap() = windowhost::layout().id.clone();
        self.chips_shown(&v.id);
    }
}

impl SpaceView {
    /// Returns whether the Space's compositor takes composed text.
    fn takes_text(&self) -> bool {
        self.takes_text.load(Ordering::SeqCst)
    }
}
