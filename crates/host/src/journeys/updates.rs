// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Pretends that updates were found, and answers the questions about them, for the journeys.
//!
//! Where it fits:
//! - The commands are called by the Mac app's journeys and `50-templates.js`.
//! - `../updates.rs` asks [`updates_answer`] before it shows one of the Mac's sheets.

use crate::shell::{Handle, Shared};
use sealedoff_command::command;
use sealedoff_platform_macos::apps::Ticked;
use std::sync::Mutex;

/// The answer to a sheet about updates. `None` leaves it to the Mac's own sheet.
static UPDATES_ANSWER: Mutex<Option<Ticked>> = Mutex::new(None);

/// Returns the answer that a journey has set.
pub fn updates_answer() -> Option<Ticked> {
    *UPDATES_ANSWER.lock().unwrap()
}

/// Makes the running Space `id` count as open on older apps, as after an update that was built
/// meanwhile. Returns what the engine answers.
#[command]
pub fn test_updates_older(app: Shared<'_>, id: String) -> bool {
    let older = app.desktop.engine.lock().unwrap().pretend_older(&id);
    app.desktop.chips_shown_everywhere();
    older
}

/// Sets the answer to questions about updates: `yes`, `tonight` or `no`. Without one, the Mac shows
/// its own sheet.
#[command]
pub fn test_updates_answer(answer: Option<String>) {
    *UPDATES_ANSWER.lock().unwrap() = answer.map(|a| match a.as_str() {
        "yes" => Ticked::Yes,
        "tonight" => Ticked::Later,
        _ => Ticked::No,
    });
}

/// Makes the page believe that this version of SealedOff is ready, or with `null` that none is. With
/// `how` it is `fetching` instead, or the look for one is `checking`, found this one `newest` or
/// `failed`.
#[command]
pub fn test_newer(handle: Handle, version: Option<String>, how: Option<String>) {
    crate::newer::pretend(&handle, version, how.as_deref());
}

/// Returns whether the yes button of the question that the Mac shows is on, or `null` if none is
/// up. With `no` it presses the button for no first.
#[command]
pub async fn test_question(no: bool) -> Result<Option<bool>, String> {
    use sealedoff_platform_macos::alerts;
    crate::shell::spawn_blocking(move || {
        if no {
            alerts::question_no();
        }
        alerts::question_yes(false)
    })
    .await
    .map_err(|e| e.to_string())
}

/// Does once what updates may do without asking, as if the Mac were on power and nobody had used it
/// for `alone` seconds. `locked` means that it was locked just now.
#[command]
pub async fn test_updates_look(handle: Handle, alone: u64, locked: bool) -> Result<(), String> {
    crate::updates::look(&handle, alone, true, locked).await;
    Ok(())
}

/// Returns whether Space `id`'s windows have the button about older apps.
#[command]
pub fn test_update_mark(app: Shared<'_>, id: String) -> bool {
    app.desktop.chips_shown_everywhere();
    app.desktop.update_mark_seen(&id)
}

/// Draws the sheet that *Finish updating* would show now into a PNG beside the development log,
/// without showing it. Returns its path, or `None` if no Space is open on older apps or no picture
/// could be made.
#[command]
pub async fn test_updates_sheet(app: Shared<'_>) -> Result<Option<String>, String> {
    let d = app.desktop.clone();
    crate::shell::spawn_blocking(move || {
        let path = crate::engine::repo_dir().join(".cache/logs/updates-sheet.png");
        crate::updates::sheet_picture(&d, &path).then(|| path.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| e.to_string())
}
