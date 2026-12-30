// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Remembers what the app told the user and did, so that a journey can check it.
//!
//! Some things leave nothing on the page: a notification, the Mac being kept awake, or how long an
//! app took to open. The app notes them here as they happen.
//!
//! Where it fits:
//! - The functions `note_…` are called by `../notify.rs`, `../alwayson.rs`, `../terms.rs` and
//!   `../engine/apps.rs`.
//! - The commands `test_…` are called by the journeys, which read the notes.

use super::mac::on_power;
use sealedoff_command::command;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

/// The title and text of the last notification.
static NOTIFIED: Mutex<Option<(String, String)>> = Mutex::new(None);
/// Whether SealedOff keeps the Mac awake now.
static AWAKE: AtomicBool = AtomicBool::new(false);
/// How the last app opened in each Space: every stage it reached and how it ended, each with the
/// milliseconds since the click.
static LAUNCHES: Mutex<BTreeMap<String, Vec<(String, u64)>>> = Mutex::new(BTreeMap::new());

/// Notes a notification.
pub fn note_notified(title: &str, body: &str) {
    *NOTIFIED.lock().unwrap() = Some((title.into(), body.into()));
}

/// Notes whether SealedOff keeps the Mac awake now.
pub fn note_awake(awake: bool) {
    AWAKE.store(awake, Ordering::SeqCst);
}

/// Notes that Space `id` reached `stage` of opening an app, `ms` milliseconds after the click.
/// `None` begins a new list.
pub fn note_launch(id: &str, stage: Option<&str>, ms: u64) {
    let mut all = LAUNCHES.lock().unwrap();
    match stage {
        None => {
            all.insert(id.into(), Vec::new());
        }
        Some(stage) => all.entry(id.into()).or_default().push((stage.into(), ms)),
    }
}

/// Whether *Not now* was pressed on the terms. In a journey the app does not quit then.
static NOT_NOW: AtomicBool = AtomicBool::new(false);

/// Notes that *Not now* was pressed.
pub fn note_not_now() {
    NOT_NOW.store(true, Ordering::SeqCst);
}

/// Returns whether *Not now* was pressed since this was last asked.
#[command]
pub fn test_not_now() -> bool {
    NOT_NOW.swap(false, Ordering::SeqCst)
}

/// Returns the title and text of the last notification, if there was one.
#[command]
pub fn test_notified() -> Option<(String, String)> {
    NOTIFIED.lock().unwrap().clone()
}

/// Clicks the last notification, which in the first-run journey says that the Spaces are ready.
#[command]
pub fn test_notification_click() {
    crate::notify::click_last();
}

/// Clicks the last notification, which in the journeys about jobs says that something is ready.
#[command]
pub fn test_told_click() {
    crate::notify::click_last();
}

/// Returns how the last app opened in Space `id`: each stage and the end, with the milliseconds
/// since the click.
#[command]
pub fn test_launch_log(id: String) -> Vec<(String, u64)> {
    LAUNCHES
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .unwrap_or_default()
}

/// Returns whether SealedOff keeps the Mac awake now, and whether the Mac is on power.
#[command]
pub fn test_awake() -> (bool, bool) {
    (AWAKE.load(Ordering::SeqCst), on_power())
}
