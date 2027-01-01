// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Opens an app in a Space after a click, and starts the Space first if it isn't running.
//!
//! Only one app opens in a Space at a time. Another one that is asked for meanwhile waits its turn,
//! and the page shows both. How far an opening has got (unlocking, starting, waiting for the
//! window) is reported as it happens.
//!
//! How it works:
//! 1. [`open_staged_if`] marks the Space as busy with this app, or waits until the app before it is
//!    done.
//! 2. The desktop session starts the Space if needed, launches the app and waits for its first
//!    window. Each stage goes into the busy mark, and the page is told by a `launch` event.
//! 3. The mark is taken away, and the caller gets one word for how it ended.
//!
//! Where it fits:
//! - Called by the page, by the menus (`menu.rs`), by the menu bar panel, and by
//!   `control/acts/doing.rs` for an assistant.
//! - Launching and waiting for the window is in `crates/desktop-macos/src/launching.rs`.

use super::errors::{explain, keyed, Refused, Res};
use super::lifecycle::start;
use super::{engine, App};
use crate::shell::Shared;
use crate::spaces::Busy;
use sealedoff_command::command;
use sealedoff_engine::{EngineError, SpaceManager};
use std::sync::{Arc, Mutex};

/// Opens an app (or Files) in a Space, unlocking and starting the Space first, and waits for the
/// app's first window.
///
/// An app that is already open comes to the front. Returns `shown`, `already` (it was open),
/// `opening` (it was asked for before and is on its way), `noWindow` (no window came within the
/// time limit) or `stopped`.
#[command]
pub(super) async fn open_app(app: Shared<'_>, id: String, app_id: String) -> Res<&'static str> {
    open_staged(app, id, app_id).await
}

/// Does the same as [`open_app`] for callers inside the app.
pub(crate) async fn open_staged(app: &App, id: String, app_id: String) -> Res<&'static str> {
    crate::control::look_first(&app.handle, &id).await?;
    open_staged_if(app, id, app_id, false, Arc::new(|| true)).await
}

/// An app's place among those waiting for another app to open in the same Space.
///
/// Dropping it gives up the place, so that the app stops being shown as waiting however the wait
/// ends.
struct Place {
    /// The line it stands in.
    all: Waiting,
    space: String,
    app: String,
}

/// Pairs of Space and app, in the order they were asked for.
type Waiting = Arc<Mutex<Vec<(String, String)>>>;

impl Place {
    /// Takes a place in the line. Returns `None` if the app is waiting already.
    fn take(all: &Waiting, space: &str, app: &str) -> Option<Place> {
        let mut w = all.lock().unwrap();
        if w.iter().any(|(s, a)| s == space && a == app) {
            return None;
        }
        w.push((space.into(), app.into()));
        Some(Place {
            all: all.clone(),
            space: space.into(),
            app: app.into(),
        })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut w = self.all.lock().unwrap();
        w.retain(|(s, a)| !(*s == self.space && *a == self.app));
    }
}

/// Does the same as [`open_staged`], under two conditions.
///
/// With `running_only` it never starts the Space or ends a pause, even if the Space stopped
/// meanwhile. `wanted` tells whether whoever asked is still there when the app's turn comes; if
/// not, this fails with `error.cancelled`.
pub(crate) async fn open_staged_if(
    app: &App,
    id: String,
    app_id: String,
    running_only: bool,
    wanted: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Res<&'static str> {
    // The app takes the Space's busy mark, or waits in line until it can.
    let clicked = std::time::Instant::now();
    let mut place: Option<Place> = None;
    let ticket;
    loop {
        {
            let mut b = app.busy.lock().unwrap();
            match b.get(&id) {
                None => {
                    let mark = Busy {
                        app: Some(app_id.clone()),
                        ..Busy::new("busy.opening")
                    };
                    ticket = mark.ticket;
                    b.insert(id.clone(), mark);
                    break;
                }
                // The same app is opening already: one launch is enough.
                Some(x) if x.key == "busy.opening" && x.app.as_deref() == Some(&app_id) => {
                    return Ok("opening");
                }
                // Another app is opening, so this one waits its turn. If the other is slow it gives
                // way now, because an app that never shows a window must not hold up the rest.
                Some(x) if x.key == "busy.opening" => {
                    if x.stage == Some("slow") {
                        app.desktop.give_way(&id);
                    }
                }
                // Something else is being done to the Space, such as stopping it or installing into
                // it.
                Some(_) => return Err(Refused::Busy),
            }
        }
        if place.is_none() {
            place = Place::take(&app.waiting, &id, &app_id);
            if place.is_none() {
                return Ok("opening");
            }
            app.handle.emit("launch", &id);
        }
        let _ = crate::shell::spawn_blocking(|| {
            std::thread::sleep(std::time::Duration::from_millis(100))
        })
        .await;
    }
    drop(place);
    let (d, busy, handle) = (app.desktop.clone(), app.busy.clone(), app.handle);
    let (i, a) = (id.clone(), app_id.clone());
    crate::journeys::note_launch(&id, None, 0);
    let ms = move || clicked.elapsed().as_millis() as u64;
    // An app's name says something about what is done in a Space, so the log leaves it out for a
    // Space that forgets.
    let (i2, a2) = (id.clone(), app_id.clone());
    let shown = engine(app, move |m| match m.space(&i2) {
        Some(r) if r.disposable => Ok("an app".to_string()),
        _ => Ok(a2),
    })
    .await
    .unwrap_or_else(|_| "an app".into());
    let mut timed = sealedoff_devlog::span("launch", &id, || format!("open {shown}"));
    // The launch itself. `stage` is called each time it gets further.
    let out = crate::shell::spawn_blocking(move || {
        let stage = |s: sealedoff_desktop_macos::Stage| {
            let (stage, at) = (s.key(), ms());
            crate::journeys::note_launch(&i, Some(stage), at);
            sealedoff_devlog::event!(Info, "launch", &i, "{shown}: {stage} at={at}ms");
            let mut busy = busy.lock().unwrap();
            if let Some(x) = busy.get_mut(&i).filter(|x| x.ticket == ticket) {
                x.stage = Some(s.key());
                if s == sealedoff_desktop_macos::Stage::Unlocking {
                    x.from_locked = true;
                }
            }
            drop(busy);
            handle.emit("launch", &i);
        };
        if !wanted() {
            return Err(keyed("error.cancelled", "", ""));
        }
        let start = |eng: &mut SpaceManager| match !running_only && wanted() {
            true => eng.start(&i),
            false => Err(EngineError::NotRunning(i.clone())),
        };
        if running_only && !d.engine.lock().unwrap().is_running(&i) {
            return Err(keyed("error.notRunning", "", ""));
        }
        d.launch_staged(&i, &a, &start, &stage)
            .map(|l| l.key())
            .map_err(explain)
    })
    .await
    .map_err(Refused::other)
    .and_then(|r| r);
    match &out {
        Ok(how) => {
            timed.step(how);
            timed.end(None::<&String>);
        }
        Err(e) => timed.end(Some(e)),
    }
    // The mark is taken away, which lets the next app in line begin. If a stop had taken the mark
    // over, a failure here is only what that stop caused, so it is not reported as one.
    let mine = crate::pause::done(&app.busy, &id, ticket);
    let out = match out {
        Err(_) if !mine => Ok("stopped"),
        out => out,
    };
    crate::journeys::note_launch(&id, Some(out.as_ref().map_or("failed", |how| how)), ms());
    app.handle.emit("launch", &id);
    out
}

/// Stops waiting for the app that is opening in Space `id`. Its window may still come.
#[command]
pub(super) fn stop_waiting(app: Shared<'_>, id: String) {
    app.desktop.stop_waiting(&id);
}

/// Brings the Space's windows to the front, or opens its first app if it has none. This is *Switch
/// to*.
///
/// Returns `focused`, `launched`, or `noApps` for a Space without apps, which is only started.
#[command]
pub(crate) async fn switch_to(app: Shared<'_>, id: String) -> Res<&'static str> {
    // The Space was paused when the Mac locked. Starting it asks for Touch ID, and its hidden
    // windows come back.
    let i = id.clone();
    // The Space may also be paused to the disk.
    let paused = engine(app, move |m| Ok(m.is_paused(&i) || m.paused(&i).is_some())).await?;
    if paused {
        start(app, id).await?;
        return Ok("focused");
    }
    if app.desktop.focus(&id) {
        return Ok("focused");
    }
    // A Mac Space has one window and none of SealedOff's apps, so opening it is switching to it.
    let i = id.clone();
    let (mac, first) = engine(app, move |m| {
        let s = m.space(&i);
        Ok((
            s.is_some_and(|r| r.is_mac()),
            s.and_then(|r| r.apps.first().cloned()),
        ))
    })
    .await?;
    if mac {
        start(app, id).await?;
        return Ok("focused");
    }
    match first {
        Some(a) => open_app(app, id, a).await.map(|_| "launched"),
        None => {
            start(app, id).await?;
            Ok("noApps")
        }
    }
}

/// Turns an app of the Space's template on or off in that Space. This takes effect at once, and
/// nothing is downloaded.
#[command]
pub(super) async fn set_app(app: Shared<'_>, id: String, app_id: String, on: bool) -> Res<()> {
    let i = id.clone();
    engine(app, move |m| m.set_app(&i, &app_id, on)).await?;
    if on {
        crate::addapps::added(&app.handle, id);
    }
    Ok(())
}

/// Returns an app's icon as 64×64 RGBA pixels (16,384 bytes), which the page paints into a canvas.
/// Fails if the catalogue has no icon for the app.
#[command]
pub(super) async fn icon(app: Shared<'_>, app_id: String) -> Res<crate::call::Bytes> {
    let d = app.desktop.clone();
    crate::shell::spawn_blocking(move || d.engine.lock().unwrap().icon(&app_id))
        .await
        .map_err(Refused::other)?
        .map(crate::call::Bytes)
        .ok_or_else(|| "none".into())
}

/// Opens Files in Space `id` (AP-9), opening the Space first in the way it is set to open.
#[command]
pub(super) async fn open_files(app: Shared<'_>, id: String) -> Res<&'static str> {
    open_staged(app, id, sealedoff_desktop_macos::FILES.into()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_that_stops_waiting_is_not_left_waiting() {
        let all = Waiting::default();
        let first = Place::take(&all, "work", "gimp").unwrap();
        assert!(Place::take(&all, "work", "gimp").is_none(), "once each");
        let _other = Place::take(&all, "home", "gimp").unwrap();
        // Once the app was refused or shown, its place is free again.
        drop(first);
        assert_eq!(all.lock().unwrap().len(), 1);
        assert!(Place::take(&all, "work", "gimp").is_some());
    }
}
