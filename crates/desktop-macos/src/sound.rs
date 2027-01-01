// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Shows a Space's sound on the Mac, and puts together the buttons on its windows.
//!
//! The user should see which Space plays, and be able to silence it there. So the windows of a
//! Space that plays have a speaker button. The engine holds each Space's sound settings; this file
//! shows them and passes on what the user presses.
//!
//! How it works:
//! 1. [`Desktop::watch_sound`] is told by the engine when a Space begins or stops playing, and by
//!    the window host when a button is pressed.
//! 2. [`Desktop::chips_shown`] works out which buttons a Space's windows should have: the speaker,
//!    the microphone, the notice of older apps, the keyboard layout. It gives them to the window
//!    host if they changed.
//!
//! Where it fits:
//! - The menu bar panel uses the functions for all Spaces, such as *All off* and the volume.
//! - The microphone's buttons come from `listening.rs`, the layout's from `typing.rs`.
//! - The sound itself is mixed in the crate `sound` and played by `sound-macos`.

use crate::listening::mic_chips;
use crate::{split, windowhost, Desktop};
use sealedoff_engine::sound::{OutputNow, SoundBefore, SoundNow};
use sealedoff_engine::EngineError;
use std::sync::Arc;
use std::time::Duration;

/// How long the speaker button stays after the last sound, so that one short sound doesn't make it
/// flash.
const SPEAKER_STAYS: Duration = Duration::from_secs(2);

/// Stands for ⌥⌘., which the Mac's window reports in the same way as a press on one of its buttons.
const EVERYTHING: &str = "stop-everything";
/// The key of the speaker button.
pub(crate) const SPEAKER: &str = "sound";
/// The key of the button on a Space that runs with older apps than its template has now.
pub(crate) const UPDATE: &str = "update";

/// Returns whether a Space with this sound can be heard. Its sound may be off, held back because
/// headphones were unplugged, or quieted while another Space listens; or its volume may be 0.
pub fn heard(s: &SoundNow) -> bool {
    s.on && !s.held && !s.quieted && s.volume > 0
}

/// Returns the SF Symbol of the speaker button, which is crossed out when the Space can't be heard.
pub fn speaker(heard: bool) -> &'static str {
    if heard {
        "speaker.wave.2.fill"
    } else {
        "speaker.slash.fill"
    }
}

/// Returns what a press on the speaker button does, as a key in words/en.js.
pub fn speaker_does(heard: bool) -> &'static str {
    if heard {
        "sound.turnOff"
    } else {
        "sound.turnOn"
    }
}

impl Desktop {
    /// Keeps the buttons up to date when a Space begins or stops playing, and acts on a press.
    /// Called once, when the session starts.
    pub(crate) fn watch_sound(self: &Arc<Self>) {
        let d = self.clone();
        self.engine
            .lock()
            .unwrap()
            .on_sound(Arc::new(move |id: &str| {
                d.hearing_changed();
                let playing = d.sound_now(id).is_some_and(|s| s.playing);
                if playing {
                    return d.chips_shown(id);
                }
                // A Space that has stopped keeps its speaker button for a moment.
                let (d, id) = (d.clone(), id.to_string());
                std::thread::spawn(move || {
                    std::thread::sleep(SPEAKER_STAYS);
                    d.chips_shown(&id);
                });
            }));
        // A press on a button may need the engine's lock, so it is handled on a thread of its own.
        let d = self.clone();
        windowhost::on_chip(move |window, key| {
            if key == EVERYTHING {
                let pressed = d.everything_pressed.lock().unwrap().clone();
                if let Some(f) = pressed {
                    f();
                }
                return;
            }
            let Some(v) = d.view(split(window).0) else {
                return;
            };
            let (d, key) = (d.clone(), key.to_string());
            std::thread::spawn(move || match key.as_str() {
                SPEAKER => d.toggle_sound(std::slice::from_ref(&v.id)),
                // The app opens its Updates page at this Space. The press itself restarts nothing.
                UPDATE => {
                    let pressed = d.update_pressed.lock().unwrap().clone();
                    if let Some(f) = pressed {
                        f(&v.id);
                    }
                }
                crate::typing::LAYOUT => d.layout_chip_pressed(&v),
                _ => d.mic_chip_pressed(&v.id, &key),
            });
        });
    }

    /// Returns the sound of Space `id`, or `None` if the engine has none for it.
    fn sound_now(&self, id: &str) -> Option<SoundNow> {
        self.engine.lock().unwrap().sound_now(id)
    }

    /// Updates the buttons on Space `id`'s windows.
    pub(crate) fn chips_shown(&self, id: &str) {
        let Some(v) = self.space(id) else { return };
        let (s, now, unheard, older) = {
            let m = self.engine.lock().unwrap();
            (
                m.sound_now(id),
                m.listening_now(),
                m.unheard(id),
                m.is_behind(id),
            )
        };
        let mut chips = Vec::new();
        // The speaker shows while an app plays. If the Space is quiet because another one listens,
        // a button that says so takes its place. The microphone's buttons follow.
        if let Some(s) = &s {
            if let Some(c) = self.quieted_chip(&v.name(), s) {
                chips.push(c);
            } else if s.playing && s.can {
                let on = heard(s);
                chips.push(windowhost::Chip {
                    key: SPEAKER.into(),
                    symbol: speaker(on).into(),
                    text: String::new(),
                    say: self.strings.t(speaker_does(on), &[("name", &v.name())]),
                });
            }
            chips.extend(mic_chips(id, now.as_ref(), unheard, |key| {
                self.strings.t(key, &[("name", &v.name())])
            }));
        }
        // A Space that runs with older apps says so. The Mac draws the button, so a Space can't
        // hide or fake it.
        if older {
            chips.push(windowhost::Chip {
                key: UPDATE.into(),
                symbol: "arrow.triangle.2.circlepath".into(),
                text: String::new(),
                say: self.strings.t("updates.chip", &[("name", &v.name())]),
            });
        }
        chips.extend(self.layout_chip(&v));
        // The window host is called only if something changed.
        let mut now = v.chips.lock().unwrap();
        if *now != chips {
            windowhost::chips(v.slot, &chips);
            *now = chips;
        }
    }

    /// Turns the sound of Spaces `ids` off if any of them can be heard, and on otherwise. All
    /// throwaways are switched together, so there can be several.
    pub fn toggle_sound(&self, ids: &[String]) {
        let any = ids
            .iter()
            .any(|id| self.sound_now(id).is_some_and(|s| heard(&s)));
        for id in ids {
            if self.sound_now(id).is_some_and(|s| heard(&s) == any) {
                if let Err(e) = self.engine.lock().unwrap().toggle_sound(id) {
                    sealedoff_devlog::event!(Warn, "sound", &id, "not changed: {e}");
                }
            }
            self.chips_shown(id);
        }
    }

    /// Sets the volume of Spaces `ids`. `over` means that the user let go of the slider, so the
    /// volume is also saved.
    pub fn set_volume(&self, ids: &[String], volume: u8, over: bool) {
        for id in ids {
            let done = {
                let mut m = self.engine.lock().unwrap();
                match over {
                    true => m.set_volume(id, volume),
                    false => m.set_volume_unsaved(id, volume),
                }
            };
            if let Err(e) = done {
                sealedoff_devlog::event!(Warn, "sound", id, "its volume was not changed: {e}");
            }
            self.chips_shown(id);
        }
    }

    /// Turns the sound of all Spaces on or off. Returns what each was before, for *Undo*.
    pub fn sound_all(&self, on: bool) -> Result<SoundBefore, EngineError> {
        let was = self.engine.lock().unwrap().sound_all(on)?;
        self.chips_shown_everywhere();
        Ok(was)
    }

    /// Undoes [`Self::sound_all`]: gives each Space the sound it had before.
    pub fn sound_undo(&self, was: &SoundBefore) -> Result<(), EngineError> {
        self.engine.lock().unwrap().sound_as(was)?;
        self.chips_shown_everywhere();
        Ok(())
    }

    /// Tells the engine that the Mac now plays through `now`, or has no output.
    pub fn output_is(&self, now: Option<OutputNow>) {
        if self.engine.lock().unwrap().output_is(now) {
            self.chips_shown_everywhere();
        }
    }

    /// Lets Spaces be heard through the speakers after headphones were unplugged, because the user
    /// chose *Play on speakers*.
    pub fn play_here(&self) {
        self.engine.lock().unwrap().play_here();
        self.chips_shown_everywhere();
    }

    /// Sets what the keys that stop everything do when they are pressed in a Space's window. `f`
    /// has to return at once.
    pub fn on_stop_everything(&self, f: impl Fn() + Send + Sync + 'static) {
        *self.everything_pressed.lock().unwrap() = Some(Arc::new(f));
    }

    /// Sets what a press on the button about older apps does. The app sets it, since it has the
    /// Updates page.
    pub fn on_update_mark(&self, f: impl Fn(&str) + Send + Sync + 'static) {
        *self.update_pressed.lock().unwrap() = Some(Arc::new(f));
    }

    /// Returns whether Space `id`'s windows have the button about older apps, for the tests that
    /// click through the app.
    #[cfg(feature = "self-test")]
    pub fn update_mark_seen(&self, id: &str) -> bool {
        self.space(id)
            .is_some_and(|v| v.chips.lock().unwrap().iter().any(|c| c.key == UPDATE))
    }

    /// Updates the buttons of every running Space, after a change that concerns them all.
    pub fn chips_shown_everywhere(&self) {
        let ids = self.engine.lock().unwrap().running_ids();
        for id in ids {
            self.chips_shown(&id);
        }
    }

    /// Returns what the speaker button of Space `id` says, or `None` if there is none, for the
    /// tests that click through the app.
    #[cfg(feature = "self-test")]
    pub fn speaker_seen(&self, id: &str) -> Option<String> {
        let v = self.space(id)?;
        let chips = v.chips.lock().unwrap();
        chips
            .iter()
            .find(|c| c.key == SPEAKER)
            .map(|c| c.say.clone())
    }
}
