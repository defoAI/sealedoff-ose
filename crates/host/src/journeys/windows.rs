// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Presses keys and buttons in a Space's windows, and reads what they show, for the journeys.
//!
//! Input goes through AppKit, the same way as a user's. What an app in a Space received is read
//! from its window: the check app (`crates/guest-check`) draws its counters as the colours of its
//! first pixels.
//!
//! Where it fits:
//! - The commands are called by nearly all journeys (the Mac app's journeys).
//! - `crates/platform-macos/src/apps` sends the input, and `crates/desktop-macos` knows each
//!   Space's windows.

use super::quiet::quiet;
use crate::shell::Shared;
use sealedoff_command::command;
use sealedoff_desktop_macos::Desktop;
use sealedoff_platform_macos::apps::{self as windowhost};

/// Returns the number of Space `id`'s first window. Fails if it has none.
pub(super) fn first_window(d: &Desktop, id: &str) -> Result<u32, String> {
    d.space(id)
        .and_then(|v| v.windows().first().copied())
        .ok_or_else(|| format!("{id} has no window"))
}

/// Presses ⌘ and the key with the macOS key code `key` in Space `id`'s first window.
#[command]
pub fn test_shortcut(app: Shared<'_>, id: String, key: u16) -> Result<(), String> {
    windowhost::simulate_shortcut(first_window(&app.desktop, &id)?, key);
    Ok(())
}

/// Returns the counters of the check app in Space `id`: the keys it saw, and the length and hash of
/// the last paste. After them come the length and hash that a paste of the check text must have.
#[command]
pub fn test_pixels(app: Shared<'_>, id: String) -> Option<[u32; 5]> {
    let (_, px) = app.desktop.space(&id)?.first_pixels()?;
    Some([
        px[0],
        px[1],
        px[2],
        sealedoff_guest_check::CHECK_TEXT.len() as u32,
        sealedoff_guest_check::fnv1a(sealedoff_guest_check::CHECK_TEXT.as_bytes()),
    ])
}

/// Returns Space `id`'s apps that are in the Dock, as macOS lists them: each app's id and the name
/// it shows.
///
/// In a quiet run no app is in the Dock. Then all running apps of the Space are returned, with the
/// name macOS has for them.
#[command]
pub fn test_dock(app: Shared<'_>, id: String) -> Vec<(String, String)> {
    let Some(v) = app.desktop.space(&id) else {
        return Vec::new();
    };
    windowhost::processes(v.slot)
        .into_iter()
        .filter_map(|(app, pid)| {
            let out = std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(format!(
                    "lsappinfo info -only name,ApplicationType $(lsappinfo find pid={pid})"
                ))
                .output()
                .ok()?;
            let out = String::from_utf8_lossy(&out.stdout).into_owned();
            let name = out.split('"').nth(1)?.to_string();
            (quiet() || out.contains("Foreground")).then_some((app, name))
        })
        .collect()
}

/// Returns how many windows Space `id` has open on the Mac.
#[command]
pub fn test_windows(app: Shared<'_>, id: String) -> usize {
    app.desktop
        .space(&id)
        .map(|v| v.windows().len())
        .unwrap_or(0)
}

/// Closes Space `id`'s first window with its close button.
#[command]
pub fn test_close(app: Shared<'_>, id: String) -> Result<(), String> {
    windowhost::simulate_close(first_window(&app.desktop, &id)?);
    Ok(())
}

/// Closes Space `id`'s newest window with its close button, such as Files opened after the check
/// app.
#[command]
pub fn test_close_last(app: Shared<'_>, id: String) -> Result<(), String> {
    let w = app
        .desktop
        .space(&id)
        .and_then(|v| v.windows().into_iter().max())
        .ok_or_else(|| format!("{id} has no window"))?;
    windowhost::simulate_close(w);
    Ok(())
}

/// Presses ⇧⌘ and the key with the macOS key code `key` in Space `id`'s newest window, such as
/// *Copy to…* in Files.
#[command]
pub fn test_shift_shortcut_last(app: Shared<'_>, id: String, key: u16) -> Result<(), String> {
    let w = app
        .desktop
        .space(&id)
        .and_then(|v| v.windows().into_iter().max())
        .ok_or_else(|| format!("{id} has no window"))?;
    windowhost::simulate_shift_shortcut(w, key);
    Ok(())
}

/// Returns the length and hash that the check app must report for the check file.
#[command]
pub fn test_check_file() -> [u32; 2] {
    let t = sealedoff_guest_check::CHECK_FILE_TEXT.as_bytes();
    [t.len() as u32, sealedoff_guest_check::fnv1a(t)]
}

/// The text in many scripts that the check app copies, and what a journey compares it with.
#[derive(serde::Serialize)]
pub struct Scripts {
    text: &'static str,
    /// The length and hash that a paste of the text must have.
    bytes: u32,
    hash: u32,
    /// The names of the files that the check app sends, in other scripts.
    files: Vec<&'static str>,
}

/// Returns the text and the file names in many scripts.
#[command]
pub fn test_scripts() -> Scripts {
    use sealedoff_guest_check::{fnv1a, CHECK_SCRIPTS, NAMED_FILES};
    Scripts {
        text: CHECK_SCRIPTS,
        bytes: CHECK_SCRIPTS.len() as u32,
        hash: fnv1a(CHECK_SCRIPTS.as_bytes()),
        files: NAMED_FILES.iter().map(|(name, _)| *name).collect(),
    }
}

/// Returns the length and hash that the check app must report when it was started in the language
/// `tag`.
#[command]
pub fn test_language(tag: String) -> [u32; 2] {
    [
        tag.len() as u32,
        sealedoff_guest_check::fnv1a(tag.as_bytes()),
    ]
}

/// Presses the key with the macOS key code `key` in Space `id`'s first window.
#[command]
pub fn test_key(app: Shared<'_>, id: String, key: u16) -> Result<(), String> {
    windowhost::simulate_key(first_window(&app.desktop, &id)?, key);
    Ok(())
}

/// Clicks at pixel (x, y) of Space `id`'s first window, with the right button if `right`.
#[command]
pub fn test_click(app: Shared<'_>, id: String, x: i32, y: i32, right: bool) -> Result<(), String> {
    windowhost::simulate_click(first_window(&app.desktop, &id)?, x, y, right);
    Ok(())
}

/// Returns the colour at pixel (x, y) of Space `id`'s first window that has drawn, and then the
/// colours of the check app's menu and submenu to compare it with.
#[command]
pub fn test_pixel_at(app: Shared<'_>, id: String, x: u32, y: u32) -> Option<[u32; 3]> {
    Some([
        app.desktop.space(&id)?.pixel_at(x, y)?,
        sealedoff_guest_check::MENU_COLOR,
        sealedoff_guest_check::SUBMENU_COLOR,
    ])
}

/// Returns how Space `id`'s windows are framed on the Mac now: its name, colour and symbol, and
/// whether it forgets.
#[command]
pub fn test_frame(
    app: Shared<'_>,
    id: String,
) -> Option<(String, &'static str, &'static str, bool)> {
    let f = app.desktop.space(&id)?.frame();
    Some((f.name, f.color.key(), f.symbol.key(), f.forgets))
}

/// Returns the tag on Space `id`'s windows: its name, and how it reaches the internet if that is
/// not simply through the Mac.
#[command]
pub fn test_frame_tag(app: Shared<'_>, id: String) -> Option<String> {
    let d = &app.desktop;
    Some(d.space(&id)?.frame().tag(&d.strings))
}
