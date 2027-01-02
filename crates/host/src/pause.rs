// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Carries out Pause, Stop, Stop now, Stop all and Pause all for the page and the menus.
//!
//! A stop always wins. Every Space that is busy has a mark that says with what, and a stop takes
//! that mark over from a start, an opening, a pause or a resume. Whoever had the mark notices, and
//! leaves the Space alone. A stop that takes longer than [`LATE`] can be finished at once with
//! *Stop now*.
//!
//! How it works:
//! 1. [`Stopping::take`] marks a Space as stopping, unless it is doing something that a stop has to
//!    wait for, such as copying a home.
//! 2. The window host (`Desktop`) stops or pauses the Space, on a thread of its own.
//! 3. [`done`] takes a mark away, and only for the one who set it.
//!
//! Where it fits:
//! - The commands are called by the app's page. *Stop everything* also comes from the app's menu
//!   and from a Space's window.
//! - `crates/desktop-macos/src/pause.rs` and `ending.rs` do the work.
//! - `alwayson.rs` calls [`pause_all`] for *Pause and quit*.

use crate::engine::{busy, engine, explain, show_main, Refused, Res};
use crate::shell::{Handle, Shared};
use crate::spaces::Busy;
use sealedoff_command::command;
use sealedoff_desktop_macos::Desktop;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// After this long a stop is late, and *Stop now* is offered.
pub(crate) const LATE: Duration = Duration::from_secs(3);

/// What a stop takes over from. Anything else, such as copying a home or setting a password, is
/// finished first.
const YIELDS: [&str; 5] = [
    "busy.starting",
    "busy.opening",
    "busy.restarting",
    "busy.pausing",
    "busy.resuming",
];

/// The mark of a Space that is being stopped. It is taken away when this is dropped.
pub(crate) struct Stopping {
    /// The marks of all Spaces, by id.
    marks: Arc<Mutex<HashMap<String, Busy>>>,
    /// The Space that is being stopped.
    id: String,
    /// The number of this mark, which tells it from a later one.
    ticket: u64,
}

impl Stopping {
    /// Marks Space `id` as stopping. Returns `None` if it is being stopped already, or does
    /// something that a stop waits for.
    pub(crate) fn take(marks: &Arc<Mutex<HashMap<String, Busy>>>, id: &str) -> Option<Stopping> {
        let mut b = marks.lock().unwrap_or_else(|e| e.into_inner());
        if b.get(id).is_some_and(|x| !YIELDS.contains(&x.key)) {
            return None;
        }
        let mark = Busy::new("busy.stopping");
        let ticket = mark.ticket;
        b.insert(id.into(), mark);
        Some(Stopping {
            marks: marks.clone(),
            id: id.into(),
            ticket,
        })
    }
}

impl Drop for Stopping {
    fn drop(&mut self) {
        done(&self.marks, &self.id, self.ticket);
    }
}

/// Takes away the mark with the number `ticket`. Returns false if somebody else has taken it over.
pub(crate) fn done(marks: &Mutex<HashMap<String, Busy>>, id: &str, ticket: u64) -> bool {
    let mut b = marks.lock().unwrap_or_else(|e| e.into_inner());
    let mine = b.get(id).is_some_and(|x| x.ticket == ticket);
    if mine {
        b.remove(id);
    }
    mine
}

/// Stops Space `id`, whatever it is doing. Its windows close, its key is dropped and a snapshot is
/// taken. If it was paused, the pause is deleted. A Space that forgets loses its files.
#[command]
pub(crate) async fn stop(app: Shared<'_>, id: String) -> Res<()> {
    let Some(mark) = Stopping::take(&app.busy, &id) else {
        return Err(Refused::Busy);
    };
    let d = app.desktop.clone();
    crate::shell::spawn_blocking(move || {
        let _mark = mark;
        d.stop(&id).map_err(|e| explain(e.into()))
    })
    .await
    .map_err(Refused::other)?
}

/// Ends the VM of Space `id` at once, if the Space is being stopped already. Otherwise it does
/// nothing.
#[command]
pub(crate) async fn stop_now(app: Shared<'_>, id: String) -> Res<()> {
    let stopping = |b: &HashMap<String, Busy>| b.get(&id).is_some_and(|x| x.key == "busy.stopping");
    if !stopping(&app.busy.lock().unwrap()) {
        return Ok(());
    }
    let d = app.desktop.clone();
    crate::shell::spawn_blocking(move || d.stop_now(&id))
        .await
        .map_err(Refused::other)
}

/// Pauses Space `id` to the disk. If that fails, the Space runs on as it was and the reason is
/// returned.
#[command]
pub(crate) async fn pause(app: Shared<'_>, id: String) -> Res<()> {
    let i = id.clone();
    busy(app, &id, "busy.pausing", None, move |d| {
        d.pause(&i).map_err(|e| explain(e.into()))
    })
    .await
}

/// Notes that the user has read that Space `id` started fresh.
#[command]
pub(crate) fn fresh_read(app: Shared<'_>, id: String) {
    app.desktop.fresh_read(&id);
}

/// A Space that could not be paused or stopped.
#[derive(serde::Serialize, Clone, Debug)]
pub(crate) struct Failed {
    id: String,
    /// The reason, in the page's words.
    why: Refused,
}

/// Stops every Space that is not stopped, whatever it is doing, and ends every assistant's
/// connection.
#[command]
pub(crate) async fn stop_all(app: Shared<'_>) -> Res<()> {
    crate::control::end_all();
    let (d, marks) = (app.desktop.clone(), app.busy.clone());
    crate::shell::spawn_blocking(move || stop_every(&d, &marks))
        .await
        .map_err(Refused::other)?
}

/// Returns the ids of the Spaces that are starting, opening an app, restarting, or being paused or
/// resumed.
pub(crate) fn on_their_way(marks: &Mutex<HashMap<String, Busy>>) -> Vec<String> {
    let b = marks.lock().unwrap_or_else(|e| e.into_inner());
    b.iter()
        .filter(|(_, b)| YIELDS.contains(&b.key))
        .map(|(id, _)| id.clone())
        .collect()
}

/// Stops every Space that is not stopped.
fn stop_every(d: &Arc<Desktop>, marks: &Arc<Mutex<HashMap<String, Busy>>>) -> Res<()> {
    // A Space that is only starting does not run yet for the engine, and is stopped as well.
    let mut ids = d.engine.lock().unwrap().not_stopped();
    ids.extend(on_their_way(marks));
    ids.sort();
    ids.dedup();
    let _marks: Vec<_> = ids
        .iter()
        .filter_map(|id| Stopping::take(marks, id))
        .collect();
    d.stop_these(&ids).map_err(|e| explain(e.into()))
}

/// Pauses every running Space that can be paused, and stops the others: those that forget, and Mac
/// Spaces. The Spaces that could not be paused run on, and are returned with the reason.
#[command]
pub(crate) async fn pause_all(app: Shared<'_>) -> Res<Vec<Failed>> {
    crate::control::end_all();
    let handle = app.handle;
    let (pause, stop): (Vec<String>, Vec<String>) = engine(app, |m| {
        Ok(m.running_ids()
            .into_iter()
            .partition(|id| m.no_pause(id).is_ok_and(|n| n.is_none())))
    })
    .await?;
    let mut doing = Vec::new();
    for (ids, stops) in [(stop, true), (pause, false)] {
        for id in ids {
            let h = handle;
            doing.push(crate::shell::spawn(async move {
                let app = h.state();
                let out = match stops {
                    true => self::stop(app, id.clone()).await,
                    false => self::pause(app, id.clone()).await,
                };
                out.err().map(|why| Failed { id, why })
            }));
        }
    }
    let mut failed = Vec::new();
    for d in doing {
        failed.extend(d.await.map_err(Refused::other)?);
    }
    if failed.is_empty() {
        engine(app, |m| {
            m.end_session();
            Ok(())
        })
        .await?;
    }
    Ok(failed)
}

/// Makes ⌥⌘. work in the windows of the Spaces as it does in SealedOff's own.
pub(crate) fn watch(handle: &Handle) {
    let h = *handle;
    handle
        .state()
        .desktop
        .on_stop_everything(move || everything(&h));
}

/// Stops everything without asking, for the item in the app's menu.
#[command]
pub(crate) fn stop_everything(handle: Handle) {
    everything(&handle);
}

/// Stops everything without asking, when ⌥⌘. is pressed in SealedOff or in a Space's window. When
/// it is pressed again, a stop that is late is finished at once.
pub(crate) fn everything(handle: &Handle) {
    let Some(app) = handle.try_state() else {
        return;
    };
    let late: Vec<String> = {
        let b = app.busy.lock().unwrap_or_else(|e| e.into_inner());
        b.iter()
            .filter(|(_, x)| x.key == "busy.stopping" && x.since.elapsed() >= LATE)
            .map(|(id, _)| id.clone())
            .collect()
    };
    let (d, marks, h) = (app.desktop.clone(), app.busy.clone(), *handle);
    std::thread::spawn(move || {
        for id in &late {
            d.stop_now(id);
        }
        crate::control::end_all();
        show_main(&h);
        // The page shows what is being closed, and when all of it is.
        h.emit("stopping-everything", ());
        if let Err(e) = stop_every(&d, &marks) {
            eprintln!("SealedOff: stop everything: {}", e.for_log());
        }
        h.emit("launch", "");
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stop takes the mark over from everything in [`YIELDS`], and only the one who set a mark
    /// can take it away.
    #[test]
    fn a_stop_takes_over_and_only_its_owner_takes_a_mark_away() {
        let marks: Arc<Mutex<HashMap<String, Busy>>> = Default::default();
        for key in YIELDS {
            let was = Busy::new(key);
            let old = was.ticket;
            marks.lock().unwrap().insert("work".into(), was);
            let stop = Stopping::take(&marks, "work").expect(key);
            assert!(!done(&marks, "work", old), "what it took over from is over");
            assert_eq!(marks.lock().unwrap()["work"].key, "busy.stopping");
            assert!(Stopping::take(&marks, "work").is_none(), "stopping already");
            drop(stop);
            assert!(marks.lock().unwrap().is_empty());
        }
        marks
            .lock()
            .unwrap()
            .insert("work".into(), Busy::new("busy.deleting"));
        assert!(Stopping::take(&marks, "work").is_none());
    }
}
