// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Pastes text into a Space, and takes the text that was copied in one.
//!
//! A Space must not be able to read what was copied elsewhere, or to slip its own text into another
//! Space. So the host holds the copied text, the engine decides about every paste before the target
//! sees anything, and a copy counts only right after the user pressed a copy key or clicked.
//!
//! How it works:
//! 1. When something is copied in a Space, [`Desktop::take_copy`] asks for the text at once and
//!    gives it to the engine, so that nothing in the Space can replace it later.
//! 2. When the user presses ⌘V in a Space, [`Desktop::paste`] asks the engine what to do: paste,
//!    refuse, or ask the user.
//! 3. If the user is to be asked, the menu bar panel shows the question, and `to_mac.rs` carries
//!    out the answer.
//! 4. [`Desktop::deliver`] puts the text on the target's clipboard and presses Ctrl+V there.
//!
//! Where it fits:
//! - `events.rs` calls this for each copy and each ⌘V.
//! - `clipboard.rs` collects the text that a Space sends. The rules are in
//!   `crates/engine/src/crossings.rs` and the crate `policy`.

use crate::view::{split, SpaceView};
use crate::{Desktop, DESKTOP};
use sealedoff_engine::crossings;
use sealedoff_engine::crossings::{Held, Paste, Text, TEXT_TYPES};
use sealedoff_platform_macos::apps as windowhost;
use sealedoff_policy::Endpoint;
use sealedoff_protocol::{HostMsg, MAX_CLIPBOARD_CHUNK};
use std::sync::Arc;
use std::time::{Duration, Instant};
use zeroize::{Zeroize, Zeroizing};

/// How long a copy in a Space counts after the user pressed a copy key: Ctrl+C, Ctrl+X or
/// Ctrl+Insert, or ⌘C on the Mac's keyboard.
const COPY_GESTURE: Duration = Duration::from_secs(5);

/// How long a copy counts after a click, such as on *Copy* in a menu.
const CLICK_GESTURE: Duration = Duration::from_secs(2);

/// A paste that takes longer than this is noted in the development log.
const QUICK: Duration = Duration::from_millis(100);

/// How long a Space may take to send the text that was copied in it.
const COPY_WAIT: Duration = Duration::from_secs(2);

/// Returns whether a copy made at `now` counts, given when the user last pressed a copy key and
/// last clicked in that Space. Typing alone never makes a copy count.
fn copy_gesture(copy_key_at: Option<Instant>, click_at: Option<Instant>, now: Instant) -> bool {
    let within = |at: Option<Instant>, d: Duration| {
        at.is_some_and(|at| now.saturating_duration_since(at) <= d)
    };
    within(copy_key_at, COPY_GESTURE) || within(click_at, CLICK_GESTURE)
}

/// Returns whether a copy counts, as [`copy_gesture`] does, and uses up the key press or click: the
/// next copy needs another one.
pub(crate) fn use_copy_gesture(
    copy_key_at: &mut Option<Instant>,
    click_at: &mut Option<Instant>,
    now: Instant,
) -> bool {
    let ok = copy_gesture(*copy_key_at, *click_at, now);
    if ok {
        (*copy_key_at, *click_at) = (None, None);
    }
    ok
}

impl Desktop {
    /// Asks Space `v` for the text it just copied, and gives it to the engine when it arrives.
    /// `take` comes from the engine, and says in which format the text is wanted and after how long
    /// it is to be forgotten.
    pub(crate) fn take_copy(&self, v: &SpaceView, take: crossings::Take) {
        let (request, rx) = self.pending.ask(&v.id);
        v.send(&HostMsg::ClipboardRequest {
            request,
            mime: take.mime,
        });
        // The answer is read by the thread that runs this function, so another thread waits for it.
        std::thread::spawn(move || {
            let Some(d) = DESKTOP.get() else { return };
            let text = rx.recv_timeout(COPY_WAIT).unwrap_or_default();
            d.pending.forget(request);
            d.engine.lock().unwrap().clipboard_hold(take.seq, text);
            d.to_mac.tell(crate::to_mac::Ev::Held);
            if let Some(secs) = take.clears_after {
                std::thread::sleep(Duration::from_secs(secs.into()));
                d.engine.lock().unwrap().clipboard_expire(take.seq);
            }
        });
    }

    /// Returns the text of copy `seq`: the one its Space sent, or what is on the Mac's pasteboard.
    fn text_of(&self, from: &Endpoint, seq: u64) -> Held {
        if *from == Endpoint::Mac {
            return match windowhost::pasteboard_text() {
                Some(t) if t.len() >= sealedoff_protocol::MAX_CLIPBOARD => {
                    drop(Zeroizing::new(t));
                    Held::TooLong
                }
                Some(t) if !t.is_empty() => Held::Text(Arc::new(Zeroizing::new(t.into_bytes()))),
                _ => Held::Nothing,
            };
        }
        // When ⌘V follows at once on ⌘C, the text may still be on its way.
        let until = Instant::now() + COPY_WAIT;
        loop {
            match self.engine.lock().unwrap().clipboard_held(seq) {
                Held::Coming if Instant::now() < until => {}
                Held::Coming => return Held::Nothing,
                held => return held,
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// Returns the text for a paste. If it is too long, the user is told so, and no part of it is
    /// pasted.
    fn text_to_paste(&self, from: &Endpoint, seq: u64) -> Option<Text> {
        match self.text_of(from, seq) {
            Held::Text(t) => Some(t),
            Held::TooLong => {
                if self.auto_answer().is_none() {
                    windowhost::tell(
                        &self.strings.t("paste.tooLong.title", &[]),
                        &self.strings.t("paste.tooLong.body", &[]),
                        &self.strings.t("close", &[]),
                    );
                }
                None
            }
            Held::Nothing | Held::Coming => None,
        }
    }

    /// Puts `text` on Space `v`'s clipboard, and then presses Ctrl+V in `window`. The pieces are
    /// wiped once they are sent.
    pub(crate) fn deliver(v: &SpaceView, window: u32, text: &[u8]) {
        let request = crate::clipboard::random_u32();
        let types: Vec<String> = TEXT_TYPES.iter().map(|t| t.to_string()).collect();
        let chunks: Vec<&[u8]> = text.chunks(MAX_CLIPBOARD_CHUNK).collect();
        for (i, c) in chunks.iter().enumerate() {
            let mut msg = HostMsg::ClipboardSet {
                request,
                mime_types: types.clone(),
                data: c.to_vec(),
                last: i + 1 == chunks.len(),
            };
            v.send(&msg);
            if let HostMsg::ClipboardSet { data, .. } = &mut msg {
                data.zeroize();
            }
        }
        // The text is the Space's own, or there is none, so the app there gets a plain Ctrl+V.
        windowhost::send_keys(window, &windowhost::PASTE_CHORD);
    }

    /// Returns what the user calls `e`: the Mac, or the Space's name. A Space that is gone is
    /// called by its id.
    pub fn name_of(&self, e: &Endpoint) -> String {
        match e {
            Endpoint::Mac => self.strings.t("feed.mac", &[]),
            Endpoint::Space(id) => self
                .engine
                .lock()
                .unwrap()
                .space(id)
                .map(|r| r.name.clone())
                .unwrap_or_else(|| id.clone()),
        }
    }

    /// Carries out ⌘V in `window`: asks the engine, and then pastes, refuses or asks the user.
    pub(crate) fn paste(&self, window: u32) {
        let (slot, _) = split(window);
        let Some(v) = self.view(slot) else { return };
        let into = Endpoint::Space(v.id.clone());
        let plan = {
            let mut eng = self.engine.lock().unwrap();
            // macOS sends no event when something is copied, so a copy made on the Mac is noticed
            // here at the latest.
            self.note_mac_copy(&mut eng);
            eng.paste(&into)
        };
        let started = Instant::now();
        match plan {
            Ok(Paste::Nothing | Paste::Local) => {
                windowhost::send_keys(window, &windowhost::PASTE_CHORD)
            }
            Ok(Paste::Refused { from }) => {
                sealedoff_devlog::event!(Info, "paste", &v.id, "refused, from {from:?}");
            }
            Ok(Paste::Deliver { from, seq, feed }) => {
                // The text may go across without a question. It is pasted, and recorded in the
                // Audit log.
                if let Some(text) = self.text_to_paste(&from, seq) {
                    Self::deliver(&v, window, &text);
                    let given = self
                        .engine
                        .lock()
                        .unwrap()
                        .paste_given(feed, from.clone(), &into);
                    if let Err(e) = given {
                        sealedoff_devlog::event!(Error, "paste", &v.id, "not in Activity: {e}");
                    }
                    sealedoff_devlog::took("paste", &v.id, started, QUICK, || {
                        format!("allowed, from {from:?}: {} bytes", text.len())
                    });
                }
            }
            Ok(Paste::Ask { from, seq }) => {
                // The user has to be asked. The text is fetched first, since the question shows it.
                let Some(text) = self.text_to_paste(&from, seq) else {
                    return;
                };
                let from_name = self.name_of(&from);
                // Between two personas, the question also says why it is asked.
                let personas = self.engine.lock().unwrap().between_personas(&from, &into);
                let names = [("from", from_name.as_str()), ("to", &v.name())];
                let (title, body) = if personas {
                    (
                        self.strings.t("paste.personas.title", &names),
                        self.strings.t("paste.personas.why", &[]),
                    )
                } else {
                    (self.strings.t("paste.title", &names), String::new())
                };
                sealedoff_devlog::event!(Info, "paste", &v.id, "asking, from {from:?}");
                // The menu bar panel asks. The answer comes later, and nothing here waits for it.
                let Some(yes) = self.auto_answer() else {
                    self.to_mac
                        .tell(crate::to_mac::Ev::Ask(crate::to_mac::Question {
                            seq,
                            from,
                            into,
                            window,
                            text,
                            title,
                            body,
                        }));
                    return;
                };
                // A self-test answers in the user's place.
                let deliver = self
                    .engine
                    .lock()
                    .unwrap()
                    .paste_answer(seq, &into, yes)
                    .unwrap_or(false);
                if deliver {
                    Self::deliver(&v, window, &text);
                    sealedoff_devlog::event!(
                        Info,
                        "paste",
                        &v.id,
                        "the self-test's yes: {} bytes",
                        text.len()
                    );
                }
            }
            Err(e) => sealedoff_devlog::event!(Error, "paste", &v.id, "{e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An app can't copy again on the same ⌘C and so replace what the user copied.
    #[test]
    fn one_gesture_makes_one_copy() {
        let now = Instant::now();
        let (mut key, mut click) = (Some(now), Some(now));
        assert!(use_copy_gesture(&mut key, &mut click, now));
        assert!(!use_copy_gesture(&mut key, &mut click, now));
        key = Some(now);
        assert!(use_copy_gesture(&mut key, &mut click, now));
    }

    #[test]
    fn a_copy_counts_only_right_after_the_copy_key_or_a_click() {
        let now = Instant::now();
        let ago = |s| Some(now - Duration::from_secs(s));
        assert!(!copy_gesture(None, None, now), "typing alone never counts");
        assert!(copy_gesture(ago(4), None, now), "the copy key, just now");
        assert!(!copy_gesture(ago(6), None, now));
        assert!(copy_gesture(None, ago(1), now), "a click (a menu's Copy)");
        assert!(!copy_gesture(None, ago(3), now));
    }
}
