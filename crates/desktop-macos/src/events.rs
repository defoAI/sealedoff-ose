// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Carries events between the windows on the Mac and the Spaces they belong to.
//!
//! Input goes one way: keys, the pointer, new sizes and closed windows. What a Space reports goes
//! the other way: windows that open, change, draw or close, and text that was copied. A window's
//! number on the Mac contains the display slot of its Space, so input can't reach another Space,
//! and a Space can't touch the windows of another.
//!
//! How it works:
//! 1. [`Desktop::hook_input`] sets the window host's callbacks once. Each finds the Space by the
//!    window's number and sends the Space a message.
//! 2. [`Desktop::read`] runs a thread for each Space, which reads the messages of its compositor. A
//!    Space that sends too many has the rest dropped.
//! 3. [`Desktop::guest_msg`] checks each message against the Space's window model, and then opens,
//!    redraws, resizes or closes the window on the Mac.
//!
//! Where it fits:
//! - `lib.rs` calls `hook_input` when the session starts; `opening.rs` calls `read` for each Space
//!   that opens.
//! - The window model that checks a Space's messages is the crate `window-core`.
//! - ⌘V is handled in `paste.rs`, composed text and keyboard layouts in `typing.rs`.

use crate::paste::use_copy_gesture;
use crate::view::{global, split, SpaceView};
use crate::Desktop;
use sealedoff_engine::throwaways::Ended;
use sealedoff_platform_macos::apps as windowhost;
use sealedoff_policy::Endpoint;
use sealedoff_protocol::{Decoder, GuestMsg, HostMsg, KeyState, RateLimiter, RateLimits};
use sealedoff_window_core::Change;
use std::io::Read;
use std::os::unix::net::UnixStream;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Decides whether a new window of the Space in display slot `slot` may take the keyboard.
///
/// It may only if the user just opened something in that Space, or if that Space already has the
/// keyboard (the window is an app's second window or its dialog). A Space never takes the keyboard
/// from another Space or from a Mac app. `key_window` is the window that has the keyboard now.
fn focus_for(user_opened: bool, key_window: Option<u32>, slot: u8) -> windowhost::Focus {
    if user_opened {
        windowhost::Focus::UserOpened
    } else if key_window.is_some_and(|k| split(k).0 == slot) {
        windowhost::Focus::SameSpace
    } else {
        windowhost::Focus::Behind
    }
}

impl Desktop {
    /// Connects the window host to the Spaces: from now on, input in any window goes to the Space
    /// that has the window. Called once, before the first window opens.
    pub(crate) fn hook_input(self: &Arc<Self>) {
        // When the Mac's keyboard layout changes, every Space is told.
        let d = self.clone();
        windowhost::init_host(move |layout| {
            for v in d.all() {
                d.types_as(&v, layout);
            }
        });
        self.hook_typing();
        // Keys. The copy keys are noted too, since a copy counts only after one of them.
        let d = self.clone();
        windowhost::set_keys(move |window, code, pressed| {
            let (slot, w) = split(window);
            if let Some(v) = d.view(slot) {
                v.key(code, pressed, || windowhost::is_used(window));
                let state = if pressed {
                    KeyState::Pressed
                } else {
                    KeyState::Released
                };
                v.send(&HostMsg::Key {
                    window: w,
                    code,
                    state,
                });
            }
        });
        // The pointer. A press of a button is noted as a click, for a copy from a menu.
        let d = self.clone();
        windowhost::set_pointer(move |window, ev| {
            let (slot, w) = split(window);
            let Some(v) = d.view(slot) else { return };
            if matches!(ev, windowhost::PointerEvent::Move { buttons, .. } if buttons != 0)
                && windowhost::is_used(window)
            {
                v.clicked();
            }
            v.send(&match ev {
                windowhost::PointerEvent::Move { x, y, buttons } => HostMsg::Pointer {
                    window: w,
                    x,
                    y,
                    buttons,
                },
                windowhost::PointerEvent::Scroll { dx, dy } => {
                    HostMsg::Scroll { window: w, dx, dy }
                }
                windowhost::PointerEvent::Pinch { phase, scale } => HostMsg::Pinch {
                    window: w,
                    phase: match phase {
                        0 => sealedoff_protocol::PinchPhase::Begin,
                        1 => sealedoff_protocol::PinchPhase::Update,
                        2 => sealedoff_protocol::PinchPhase::End,
                        _ => sealedoff_protocol::PinchPhase::Cancel,
                    },
                    scale,
                },
            });
        });
        // New sizes, kept within what the protocol allows.
        let d = self.clone();
        windowhost::set_resized(move |window, width, height| {
            let (slot, w) = split(window);
            if let Some(v) = d.view(slot) {
                v.send(&HostMsg::Resize {
                    window: w,
                    width: width.clamp(1, sealedoff_protocol::MAX_SIDE),
                    height: height.clamp(1, sealedoff_protocol::MAX_SIDE),
                });
            }
        });
        // ⌘V, which the engine decides before the Space sees anything of it.
        let d = self.clone();
        windowhost::on_paste(move |window| d.paste(window));
        // A window that the user closed on the Mac. The Space is told, and the window counts as
        // gone at once.
        let d = self.clone();
        windowhost::on_closed(move |window| {
            let (slot, w) = split(window);
            if let Some(v) = d.view(slot) {
                v.send(&HostMsg::Close { window: w });
                let d = d.clone();
                std::thread::spawn(move || d.window_gone(&v, w, Ended::Closed));
            }
        });
    }

    /// Starts the thread that reads what Space `v`'s compositor sends on `events`. The thread ends
    /// with the Space.
    pub(crate) fn read(self: &Arc<Self>, v: Arc<SpaceView>, mut events: UnixStream) {
        let d = self.clone();
        std::thread::spawn(move || {
            let mut decoder = Decoder::<GuestMsg>::new();
            // Messages beyond a Space's rate are dropped (VM-3), so a flood of redraws can't keep
            // the main thread from the other Spaces.
            let mut limiter = RateLimiter::new(RateLimits::default());
            let mut buf = vec![0u8; 65536];
            // When dropped messages were last logged, and how many there were then: the log gets a
            // line at most once a second.
            let (mut said, mut dropped) = (Instant::now(), 0);
            loop {
                while let Ok(Some(msg)) = decoder.next_msg() {
                    // If the Space has closed here, its display memory is gone. Messages it sent
                    // before that must not open a window.
                    if d.view(v.slot).is_none_or(|x| !Arc::ptr_eq(&x, &v)) {
                        return;
                    }
                    if limiter.allow(&msg) {
                        d.guest_msg(&v, msg);
                    }
                }
                if limiter.dropped > dropped && said.elapsed() > Duration::from_secs(1) {
                    let n = limiter.dropped - dropped;
                    sealedoff_devlog::event!(Warn, "window", &v.id, "{n} messages over its rate");
                    (said, dropped) = (Instant::now(), limiter.dropped);
                }
                // When the Space has closed here, this thread ends too.
                if d.view(v.slot).is_none_or(|x| !Arc::ptr_eq(&x, &v)) {
                    return;
                }
                match events.read(&mut buf) {
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) => {}
                    Ok(0) | Err(_) => {
                        // The connection ended. If that was because the Space stopped reading, the
                        // Space is closed.
                        let here = d.view(v.slot).is_some_and(|x| Arc::ptr_eq(&x, &v));
                        if here && v.writer.stalled() {
                            sealedoff_devlog::event!(
                                Warn,
                                "space",
                                &v.id,
                                "stopped answering: closed"
                            );
                            if let Err(e) = d.end(&v.id, Ended::Forgotten) {
                                eprintln!("SealedOff: {} did not close: {}", v.id, e.for_log());
                            }
                        }
                        return;
                    }
                    Ok(n) => decoder.push(&buf[..n]),
                }
            }
        });
    }

    /// Handles one message from Space `v`'s compositor: something copied, a piece of copied text,
    /// or a change of its windows.
    fn guest_msg(&self, v: &SpaceView, msg: GuestMsg) {
        match &msg {
            GuestMsg::ClipboardOffer { mime_types, .. } => {
                // A copy counts only right after the user's key or click in that Space, so a Space
                // can't make itself "the latest copy" from the background. Each key or click allows
                // one copy, so a second offer can't replace the first.
                if !use_copy_gesture(
                    &mut v.copy_key_at.lock().unwrap(),
                    &mut v.click_at.lock().unwrap(),
                    Instant::now(),
                ) {
                    return;
                }
                let take = {
                    let mut eng = self.engine.lock().unwrap();
                    // The engine first notes anything copied on the Mac until now, so that this
                    // copy counts as the later one.
                    self.note_mac_copy(&mut eng);
                    eng.clipboard_offer(Endpoint::Space(v.id.clone()), mime_types.clone());
                    eng.clipboard_take()
                };
                match take {
                    Some(take) => self.take_copy(v, take),
                    // The Space lets no text out, or it copied a picture. The menu bar icon still
                    // has to show it.
                    None => self.to_mac.tell(crate::to_mac::Ev::Held),
                }
                return;
            }
            GuestMsg::ClipboardData {
                request,
                data,
                last,
            } => {
                // The text counts only as the answer to a request that the host sent to this Space.
                // So a Space can neither push text nor answer for another.
                self.pending.answer(&v.id, *request, data, *last);
                return;
            }
            GuestMsg::TakesText => return self.takes_text(v),
            _ => {}
        }
        // Everything else is about windows. The window model checks the message; only a change it
        // accepts reaches the Mac's windows.
        let mut windows = v.windows.lock().unwrap();
        match windows.apply(&msg) {
            Ok(Some(Change::Opened(w))) => {
                let win = windows.get(w).unwrap();
                let frame = v.frame();
                let keyboard = windowhost::key_window()
                    .map(split)
                    .filter(|(slot, _)| *slot == v.slot)
                    .map(|(_, k)| k);
                v.launches.opened(w, keyboard);
                // The window's title is never logged, since it may name a file or a website.
                let (wide, high) = (win.width, win.height);
                sealedoff_devlog::event!(Info, "window", &v.id, "{w} opened {wide}x{high}");
                v.shown.lock().unwrap().insert(w);
                v.ever_shown.store(true, Ordering::SeqCst);
                windowhost::open(
                    global(v.slot, w),
                    win.width,
                    win.height,
                    frame.look(),
                    &frame.tag(&self.strings),
                    &win.title,
                    focus_for(v.take_focus_grant(), windowhost::key_window(), v.slot),
                    &v.face(w),
                    &frame.name,
                );
            }
            Ok(Some(Change::Damaged(w))) => {
                let win = windows.get(w).unwrap();
                let (at, stride) = win.frame();
                windowhost::present(global(v.slot, w), at, win.width, win.height, stride);
                v.launches.drew(w);
            }
            Ok(Some(Change::Resized(w))) => {
                let win = windows.get(w).unwrap();
                windowhost::resize(global(v.slot, w), win.width, win.height);
            }
            Ok(Some(Change::Field(w))) => {
                let field = windows.get(w).unwrap().field();
                windowhost::field(global(v.slot, w), field);
            }
            Ok(Some(Change::Closed(w))) => {
                windowhost::close(global(v.slot, w));
                sealedoff_devlog::event!(Info, "window", &v.id, "{w} closed");
                drop(windows);
                // The app closed the window, quit or crashed.
                self.window_gone(v, w, Ended::AppQuit);
            }
            Ok(None) => {}
            Err(e) => sealedoff_devlog::event!(Warn, "window", &v.id, "a message refused: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windowhost::Focus;

    #[test]
    fn a_space_never_takes_the_keyboard_from_another_space_or_the_mac() {
        // The user types in Work (slot 1), and Incognito (slot 2) opens a window by itself.
        assert_eq!(focus_for(false, Some(global(1, 7)), 2), Focus::Behind);
        // The user is in a Mac app, so none of SealedOff's windows has the keyboard.
        assert_eq!(focus_for(false, None, 2), Focus::Behind);
        // Work's own second window or dialog may take it.
        assert_eq!(focus_for(false, Some(global(1, 7)), 1), Focus::SameSpace);
        // A window that the user just opened comes to the front.
        assert_eq!(focus_for(true, Some(global(1, 7)), 2), Focus::UserOpened);
        assert_eq!(focus_for(true, None, 2), Focus::UserOpened);
    }
}
