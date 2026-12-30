// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Posts the app's notifications, and does what a click on one asks for.
//!
//! macOS tells the app only the id of the notification that was clicked. So this file remembers,
//! for each id, what a click is to do. Every such click first brings SealedOff's window to the
//! front.
//!
//! Where it fits:
//! - Called by `jobs.rs`, `updates.rs`, `alwayson.rs` and `engine/window.rs`, and by
//!   `control/words.rs` for notices about assistants.
//! - `crates/platform-macos` hands the notification to macOS. After a click, the page is told by an
//!   event what to show.

use crate::engine::show_main;
use crate::shell::Handle;
use sealedoff_platform_macos::NotifyEvent;
use std::collections::HashMap;
use std::sync::{Mutex, Once};

/// What a click does, after SealedOff's window has come to the front.
#[derive(Clone)]
pub(crate) enum Click {
    /// Only the window comes to the front.
    Nothing,
    /// The page starts the Spaces that wait for Touch ID.
    StartKept,
    /// The first run is finished, and SealedOff opens on the page Spaces. If macOS does not allow
    /// this notification, the Dock icon bounces instead.
    FirstRun,
    /// The page shows the Space that has become ready. With `None` it stays where it is.
    Ready(Option<String>),
}

/// What a click does, for each notification posted so far. `None` until the first one.
static POSTED: Mutex<Option<Posted>> = Mutex::new(None);

/// The notifications posted so far.
struct Posted {
    handle: Handle,
    /// What a click does, by the notification's id.
    clicks: HashMap<String, Click>,
    /// The id of the newest one, which the UI tests click.
    #[cfg(feature = "ui-test")]
    last: String,
}

/// Posts a notification, in place of an older one with the same `id`, and remembers what a click on
/// it does.
///
/// The notification has a button named `action`, which does the same as a click; an empty `action`
/// means no button. Returns `false` if macOS can't show a notification here.
pub(crate) fn post(
    handle: &Handle,
    id: &str,
    title: &str,
    body: &str,
    action: &str,
    click: Click,
) -> bool {
    crate::journeys::note_notified(title, body);
    let mut posted = POSTED.lock().unwrap();
    let p = posted.get_or_insert_with(|| Posted {
        handle: *handle,
        clicks: HashMap::new(),
        #[cfg(feature = "ui-test")]
        last: String::new(),
    });
    p.clicks.insert(id.into(), click);
    #[cfg(feature = "ui-test")]
    {
        p.last = id.into();
    }
    drop(posted);
    show(id, title, body, action)
}

/// Posts a notification that is only to be read: a click on it does nothing. Otherwise as [`post`].
pub(crate) fn show(id: &str, title: &str, body: &str, action: &str) -> bool {
    /// Asks macOS for clicks before the first notification is posted, and only once.
    static HEARING: Once = Once::new();
    HEARING.call_once(|| sealedoff_platform_macos::on_notification(heard));
    sealedoff_platform_macos::notify(id, title, body, action)
}

/// Returns what a click on notification `id` does, or `None` if it was posted only to be read.
fn click_of(id: &str) -> Option<(Handle, Click)> {
    let posted = POSTED.lock().unwrap();
    let p = posted.as_ref()?;
    Some((p.handle, p.clicks.get(id)?.clone()))
}

/// Acts on what became of notification `id`: a click, or macOS not allowing it. The platform crate
/// calls this.
fn heard(id: &str, e: NotifyEvent) {
    match (e, click_of(id)) {
        (NotifyEvent::Clicked, _) => clicked(id),
        (NotifyEvent::NotAllowed, Some((h, Click::FirstRun))) => bounce(&h),
        _ => {}
    }
}

/// Does what a click on notification `id` stands for.
fn clicked(id: &str) {
    let Some((h, click)) = click_of(id) else {
        return;
    };
    show_main(&h);
    match click {
        Click::Nothing => {}
        Click::StartKept => h.emit("start-kept", ()),
        Click::FirstRun => h.emit("first-run-open", ()),
        Click::Ready(space) => h.emit("job-told", space),
    }
}

/// Clicks the newest notification, for the UI tests.
#[cfg(feature = "ui-test")]
pub(crate) fn click_last() {
    let last = POSTED.lock().unwrap().as_ref().map(|p| p.last.clone());
    if let Some(id) = last {
        clicked(&id);
    }
}

/// Bounces the Dock icon until the user comes to SealedOff.
pub(crate) fn bounce(handle: &Handle) {
    handle.window().attention(true);
}
