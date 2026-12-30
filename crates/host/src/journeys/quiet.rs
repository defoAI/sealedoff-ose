// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps a run of the journeys off the screen and silent.
//!
//! The journeys take many minutes, and somebody may be using the Mac meanwhile. So windows are made
//! and drawn but not shown, and each Space's sound is played by the real program with the sound
//! turned off. With `SEALEDOFF_UI_SCREEN=1` a run can be watched and heard.
//!
//! Where it fits:
//! - `../engine/mod.rs` calls [`before_the_app`] first of all, and `../engine/paths.rs` gives the
//!   engine what [`heard`] returns.
//! - `crates/platform-macos/src/quiet.rs` keeps the windows off the screen.

use super::enabled;
use sealedoff_command::command;
use sealedoff_hypervisor::{Loudness, PlatformError, Player, SoundHost};
use std::os::fd::OwnedFd;
use std::sync::Arc;

/// Returns whether nobody at this Mac sees or hears this run. That is so for every run, unless it
/// was started with `SEALEDOFF_UI_SCREEN=1`.
pub fn quiet() -> bool {
    enabled() && std::env::var("SEALEDOFF_UI_SCREEN").as_deref() != Ok("1")
}

/// Makes the app quiet if this run is. It must be called before the app has a window.
pub fn before_the_app() {
    if quiet() {
        sealedoff_platform_macos::quiet::start();
    }
}

/// Tells the journeys whether the run is quiet. Those about the app in front, the Dock or the
/// pointer are then skipped by name.
#[command]
pub fn test_quiet() -> bool {
    quiet()
}

/// Returns what plays the Spaces' sound: `host` itself, or in a quiet run `host` with the sound
/// always off.
pub fn heard(host: sealedoff_sound_macos::PlayHost) -> Arc<dyn SoundHost> {
    match quiet() {
        true => Arc::new(Unheard(host)),
        false => Arc::new(host),
    }
}

/// Starts the real player for each Space, but always with the sound off.
struct Unheard(sealedoff_sound_macos::PlayHost);

/// The real player of one Space, whose sound can't be turned on.
struct PlaysNothing(Box<dyn Player>);

/// Returns `loud` with the sound turned off.
fn off(loud: Loudness) -> Loudness {
    Loudness { on: false, ..loud }
}

impl SoundHost for Unheard {
    fn play(&self, link: OwnedFd, loud: Loudness) -> Result<Box<dyn Player>, PlatformError> {
        let it = self.0.play(link, off(loud))?;
        Ok(Box::new(PlaysNothing(it)))
    }
}

impl Player for PlaysNothing {
    fn set(&mut self, loud: Loudness) {
        self.0.set(off(loud))
    }
    fn alive(&mut self) -> bool {
        self.0.alive()
    }
}
