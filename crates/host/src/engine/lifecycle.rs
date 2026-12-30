// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Starts, stops, restarts and deletes Spaces, and collects what the window draws from.
//!
//! Everything here takes seconds, so it runs off the main thread. While something is done to a
//! Space, the Space is marked busy: its card says what is going on, and a second action on it is
//! refused.
//!
//! How it works:
//! - [`overview`] is what the page asks for every second. It holds every Space's card, the
//!   templates, the activity and the jobs.
//! - [`busy`] runs one action on a Space with its mark ([`Mark`]) held. Nearly every command that
//!   takes time goes through it.
//! - The functions that end in `_now` do the work itself, so that other files can call them without
//!   a second mark.
//!
//! Where it fits:
//! - Called by the page, by the menu bar panel and by `control/acts/doing.rs`.
//! - Starting and stopping a VM is in `crates/engine`, a Space's windows are in
//!   `crates/desktop-macos`.
//! - When the Mac locks, `lock_guard.rs` closes Spaces.

use super::errors::{explain, keyed, Refused, Res};
use super::settings::{choices, remember_open, save_settings, Seen};
use super::App;
use crate::shell::Shared;
use crate::spaces;
use crate::spaces::Busy;
use crate::util::{blocking, unix_now};
use sealedoff_command::command;
use sealedoff_desktop_macos::Desktop;
use sealedoff_engine::SpaceManager;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Runs `f` off the main thread, with Space `id` marked busy with `key` meanwhile. `what` is the
/// app that it is about, if there is one.
///
/// Fails with [`Refused::Busy`] if something else is being done to the Space.
pub(crate) async fn busy<T: Send + 'static>(
    app: &App,
    id: &str,
    key: &'static str,
    what: Option<String>,
    f: impl FnOnce(Arc<Desktop>) -> Res<T> + Send + 'static,
) -> Res<T> {
    let _mark = Mark::with(app, id, key, what).ok_or(Refused::Busy)?;
    let d = app.desktop.clone();
    let timed = sealedoff_devlog::span("app", id, || key.trim_start_matches("busy.").into());
    let out = crate::shell::spawn_blocking(move || f(d))
        .await
        .map_err(Refused::other)
        .and_then(|r| r);
    timed.end(out.as_ref().err());
    out
}

/// Returns everything the window draws from: the Spaces, the templates, the activity and the work
/// under way. The page asks for it every second.
#[command]
pub(super) async fn overview(app: Shared<'_>) -> Res<spaces::Overview> {
    let (d, busy, touch_id) = (app.desktop.clone(), app.busy.clone(), app.touch_id);
    let jobs = app.jobs.clone();
    let copies = app.copies.clone();
    let waiting = app.waiting.clone();
    let (settings, settings_path) = (app.settings.clone(), app.settings_path.clone());
    crate::shell::spawn_blocking(move || {
        // The engine's part comes first, under its lock.
        let busy = busy.lock().unwrap().clone();
        let open = |id: &str| d.space(id).is_some();
        let mut m = d.engine.lock().unwrap();
        let ended = m.take_ended();
        let work = jobs.snapshot();
        let mut o = spaces::overview(&m, &open, &busy, &work, touch_id);
        drop(m);
        // For a Space that waits to restart for a new app, the page shows whether it would restart
        // by itself.
        for s in o.spaces.iter_mut().filter(|s| !s.next_apps.is_empty()) {
            s.next_by_itself = crate::addapps::by_itself(&d, &s.id);
        }
        o.name_own_apps(&d.strings);
        o.queued = crate::jobs::queued(&work);
        o.activity = crate::jobs::activity(&work);
        o.ended = ended;
        o.copies = copies.view();
        o.last_template = settings.lock().unwrap().last_template.clone();
        // Then what each open Space shows on the Mac: its windows by app, and which of its apps
        // wait to open.
        let waiting = waiting.lock().unwrap().clone();
        for s in o.spaces.iter_mut().chain(o.setups.iter_mut()) {
            s.waiting = waiting
                .iter()
                .filter(|(sp, _)| *sp == s.id)
                .map(|(_, a)| a.clone())
                .collect();
            if let Some(v) = d.space(&s.id) {
                s.windows = v
                    .app_windows()
                    .into_iter()
                    .map(|(app, count)| spaces::AppWindows { app, count })
                    .collect();
            }
            // The card also says what is open in the Space. A Space that may never be remembered
            // gives only its apps' names.
            if let Some(v) = d.space(&s.id) {
                s.items = spaces::tidy_items(v.open_items(), s.can_remember);
            }
        }
        // If the user allowed it, what a Space shows now is kept for its card once the Space stops.
        {
            let m = d.engine.lock().unwrap();
            let mut st = settings.lock().unwrap();
            let could = st.remember.len();
            let seen: Vec<Seen> = o
                .spaces
                .iter()
                .map(|s| Seen {
                    id: &s.id,
                    open: s.open,
                    allowed: s.can_remember,
                    items: &s.items,
                })
                .collect();
            let now = unix_now();
            if remember_open(&mut st, &seen, now) {
                if let Err(e) = save_settings(&settings_path, &st) {
                    eprintln!("SealedOff: settings: {e}");
                }
            }
            for s in o.spaces.iter_mut() {
                s.remembers = st.remember.contains(&s.id);
                if !s.open {
                    s.remembered = st.remembered.get(&s.id).cloned();
                }
            }
            if st.remember.len() != could {
                if let Err(e) = m.keep_app_choices(&choices(&st)) {
                    eprintln!("SealedOff: settings: {e}");
                }
            }
        }
        // A Space's window frame says how it reaches the internet now: checking, through Tor, or
        // offline. Only a frame that changed is redrawn.
        for s in o.spaces.iter().filter(|s| s.open && s.internet != "normal") {
            d.restyle(&s.id);
        }
        o
    })
    .await
    .map_err(Refused::other)
}

/// Starts Space `id`: unlocks its key by Touch ID or by the session that is still open, starts its
/// VM, and connects its windows to this Mac.
#[command]
pub(crate) async fn start(app: Shared<'_>, id: String) -> Res<()> {
    crate::control::look_first(&app.handle, &id).await?;
    let i = id.clone();
    busy(app, &id, "busy.starting", None, move |d| {
        open_by(&d, &i, |eng| eng.start(&i))
    })
    .await
}

/// Opens Space `id`, unlocking it with `start`: a Linux Space in the desktop session, a Mac Space
/// in a window of its own.
pub(crate) fn open_by(
    d: &std::sync::Arc<sealedoff_desktop_macos::Desktop>,
    id: &str,
    start: impl FnOnce(&mut SpaceManager) -> Result<(), sealedoff_engine::EngineError>,
) -> Res<()> {
    let mac = d
        .engine
        .lock()
        .unwrap()
        .space(id)
        .is_some_and(|r| r.is_mac());
    if mac {
        d.open_mac(id, start).map_err(explain)
    } else {
        d.open_by(id, start).map(|_| ()).map_err(explain)
    }
}

/// Unlocks Space `id` with the master password or the printed recovery key (SE-2, SE-5), and starts
/// it.
///
/// This is for when Touch ID can't: on another Mac, after the Secure Enclave was reset, or without
/// a sensor at hand.
pub(crate) async fn unlock_with(
    app: Shared<'_>,
    id: String,
    secret: zeroize::Zeroizing<String>,
    recovery: bool,
) -> Res<()> {
    crate::control::look_first(&app.handle, &id).await?;
    let key = if recovery {
        Some(
            sealedoff_keyring::RecoveryKey::parse(&secret)
                .map_err(|_| keyed("error.recoveryTypo", "", ""))?,
        )
    } else {
        // A recovery key pasted into the password field is accepted too.
        sealedoff_keyring::RecoveryKey::parse(&secret).ok()
    };
    let i = id.clone();
    busy(app, &id, "busy.starting", None, move |d| {
        open_by(&d, &i, |eng| match &key {
            Some(k) => eng.start_with_recovery(&i, k),
            None => eng.start_with_master_password(&i, &secret),
        })
    })
    .await
}

/// Deletes Space `id`: its files, snapshots, keys and record (SP-2). A running Space is stopped
/// first.
///
/// The page offers this on the Space's own page and where its password was forgotten. The engine asks
/// first (`control/sure.rs`).
#[command]
pub(super) async fn delete_space(app: Shared<'_>, id: String) -> Res<()> {
    let i = id.clone();
    busy(app, &id, "busy.deleting", None, move |d| delete_now(&d, &i)).await?;
    // The Space's jobs, and its lines in *Finished today*, are removed only once it is gone,
    // because a deletion can be refused.
    app.jobs.forget_space(&id);
    Ok(())
}

/// The mark that something is being done to a Space. It holds for as long as this value lives.
pub(crate) struct Mark {
    /// The app's list of busy Spaces, from which the mark is taken when this is dropped.
    pub(super) busy: Arc<Mutex<HashMap<String, Busy>>>,
    pub(super) id: String,
}

impl Mark {
    /// Marks Space `id`. Returns `None` if something else is being done to it.
    pub(crate) fn take(app: &App, id: &str, key: &'static str) -> Option<Mark> {
        Mark::with(app, id, key, None)
    }

    /// Marks Space `id`, naming the app `what` that the action is about.
    fn with(app: &App, id: &str, key: &'static str, what: Option<String>) -> Option<Mark> {
        let mut b = app.busy.lock().unwrap_or_else(|e| e.into_inner());
        if b.contains_key(id) {
            return None;
        }
        b.insert(
            id.into(),
            Busy {
                key,
                app: what,
                stage: None,
                from_locked: false,
            },
        );
        Some(Mark {
            busy: app.busy.clone(),
            id: id.into(),
        })
    }
}

impl Drop for Mark {
    fn drop(&mut self) {
        self.busy
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.id);
    }
}

/// Stops Space `id` if it runs, and deletes it.
pub(crate) fn delete_now(d: &Arc<Desktop>, id: &str) -> Res<()> {
    let running = d.engine.lock().unwrap().is_running(id);
    if running {
        d.stop(id).map_err(|e| explain(e.into()))?;
    }
    d.engine
        .lock()
        .unwrap()
        .delete(id)
        .map_err(|e| explain(Box::new(e)))
}

/// Opens Space `id` with its own password.
pub(crate) async fn unlock_own(
    app: Shared<'_>,
    id: String,
    password: zeroize::Zeroizing<String>,
) -> Res<()> {
    crate::control::look_first(&app.handle, &id).await?;
    let i = id.clone();
    busy(app, &id, "busy.starting", None, move |d| {
        open_by(&d, &i, |eng| eng.start_with_own(&i, &password))
    })
    .await
}

/// Returns what the page tells the user once after a start, and forgets it.
///
/// That is which records were not trusted and so were set to their safest (`spaces`, `rules`,
/// `templates`, `keyring`), and a line for each record this version could not read.
#[command]
pub(super) fn startup_notes(app: Shared<'_>) -> Vec<&'static str> {
    std::mem::take(&mut *app.distrusted.lock().unwrap())
}

/// Stops Space `id`: its windows close, its key is dropped and a snapshot is taken. A Space that
/// forgets loses its files as it stops.
#[command]
pub(crate) async fn stop(app: Shared<'_>, id: String) -> Res<()> {
    let i = id.clone();
    busy(app, &id, "busy.stopping", None, move |d| {
        d.stop(&i).map_err(|e| explain(e.into()))
    })
    .await
}

/// Restarts Space `id`: it starts again from a fresh system with its files kept, without a second
/// Touch ID. A Space that forgets starts clean.
#[command]
pub(super) async fn restart(app: Shared<'_>, id: String) -> Res<()> {
    let i = id.clone();
    busy(app, &id, "busy.restarting", None, move |d| {
        restart_now(&d, &i)
    })
    .await
}

/// Restarts Space `id` with its files kept, without asking for its key again.
pub(crate) fn restart_now(d: &Arc<Desktop>, id: &str) -> Res<()> {
    // A Mac Space shuts down and starts again with the key it ran with, and then shows its window.
    let mac = d
        .engine
        .lock()
        .unwrap()
        .space(id)
        .is_some_and(|r| r.is_mac());
    if mac {
        d.open_mac(id, |eng| eng.restart(id)).map_err(explain)?;
        return d.open_mac(id, |_| Ok(())).map_err(explain);
    }
    d.restart(id).map(|_| ()).map_err(explain)
}

/// Stops every running Space in the way [`stop`] does, and ends every assistant's connection. This
/// is *Stop all*.
///
/// When the Mac locks, `lock_guard.rs` acts instead, and pauses the Spaces that forget.
#[command]
pub(crate) async fn stop_all(app: Shared<'_>) -> Res<()> {
    crate::control::end_all();
    let d = app.desktop.clone();
    blocking(move || d.stop_all().map_err(|e| explain(e.into()))).await
}
