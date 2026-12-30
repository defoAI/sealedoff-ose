// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Reads and presses the signs for sound on a Space's windows, for the journeys.
//!
//! Where it fits:
//! - The commands are called by the Mac app's journeys.
//! - The signs are made in `crates/desktop-macos/src/sound.rs` and `listening.rs`.

use super::windows::first_window;
use crate::shell::Shared;
use sealedoff_command::command;
use sealedoff_platform_macos::apps::{self as windowhost};

/// Returns what the speaker button on Space `id`'s windows says, or `None` if there is none.
#[command]
pub fn test_speaker(app: Shared<'_>, id: String) -> Option<String> {
    app.desktop.speaker_seen(&id)
}

/// Clicks the speaker button on Space `id`'s first window.
#[command]
pub fn test_speaker_press(app: Shared<'_>, id: String) -> Result<(), String> {
    windowhost::simulate_chip(first_window(&app.desktop, &id)?);
    Ok(())
}

/// Returns what the signs about the microphone on Space `id`'s windows say.
#[command]
pub fn test_mic_chips(app: Shared<'_>, id: String) -> Vec<String> {
    app.desktop.mic_seen(&id)
}
