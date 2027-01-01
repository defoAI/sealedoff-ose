// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps the Mac and the app going around the Spaces that keep running.
//!
//! The engine decides which Spaces keep running, and starts one again that stopped by itself. This
//! file does the rest: it keeps the Mac awake, opens SealedOff at login, shows the menu bar icon,
//! and asks before SealedOff quits under a running Space.
//!
//! How it works:
//! - The keeper is a thread that looks every few seconds. It starts Spaces again whose VM ended
//!   unasked, or tells the user which ones it left stopped. It keeps the Mac from idle sleep while
//!   such a Space runs on power, and makes SealedOff a login item while any Space keeps running.
//! - At start, one notification names the Spaces that wait for Touch ID. A click on it starts them.
//! - Closing the window only hides it while a Space keeps running. Quit asks first, unless the Mac
//!   is logging out, restarting or shutting down.
//! - The menu bar icon is there while SealedOff runs. It also shows when something was copied in a
//!   Space, and when a Space listens to the microphone.
//!
//! Where it fits:
//! - Started by `engine/mod.rs`, which also asks here before the window closes and before the app
//!   exits.
//! - Which Spaces keep running is in `crates/engine/src/keeprunning.rs`. The panel under the icon
//!   is in `menubar/`.

use crate::engine::{engine, show_main, App, Refused, Res};
use crate::notify::Click;
use crate::shell::{Handle, Shared};
use sealedoff_command::command;
use sealedoff_desktop_macos::to_mac::Icon;
use sealedoff_desktop_macos::{Desktop, Strings};
use sealedoff_engine::{SpaceManager, SpaceRecord};
use sealedoff_platform_macos::{
    login_item_state, session_ending, set_login_item, KeepAwake, LoginItem,
};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How often the keeper looks.
const LOOK_EVERY: Duration = Duration::from_secs(3);
/// Whether the next exit may go through: the user confirmed Quit, or nothing had to be asked.
static QUIT_OK: AtomicBool = AtomicBool::new(false);

/// Turns *Keep running* on or off for Space `id`. The login item follows at once, and keeping the
/// Mac awake at the keeper's next look.
#[command]
pub(crate) async fn set_keep_running(app: Shared<'_>, id: String, on: bool) -> Res<()> {
    engine(app, move |m| m.set_keep_running(&id, on)).await?;
    let d = app.desktop.clone();
    crate::shell::spawn_blocking(move || sync(&d, None))
        .await
        .map_err(Refused::other)
}

/// Quits SealedOff in the way the user chose on the page. With `pause`, every Space that can be
/// paused is kept for the next time; with anything else, all of them stop. A Space that could not
/// be paused is returned, and SealedOff then stays open.
#[command]
pub(crate) async fn quit_now(
    app: Shared<'_>,
    how: Option<String>,
) -> Res<Vec<crate::pause::Failed>> {
    let handle = app.handle;
    if how.as_deref() == Some("pause") {
        let failed = crate::pause::pause_all(app).await?;
        if !failed.is_empty() {
            return Ok(failed);
        }
    }
    quit(&handle);
    Ok(Vec::new())
}

/// Says what becomes of the app when its window is closed: true if it only goes out of sight. If
/// nothing keeps SealedOff running, closing the window quits it.
#[command]
pub(crate) fn window_closing(handle: Handle) -> bool {
    let setting_up = handle
        .try_state()
        .is_some_and(|a| a.settings_now().onboarding.as_deref() == Some("setup"));
    if setting_up {
        // The building goes on, and a notification says when the Spaces are ready.
        crate::engine::hide_while_setting_up(&handle);
        return true;
    }
    if hide_on_close(&handle) {
        return true;
    }
    request_quit(&handle);
    false
}

/// Quits SealedOff from the app's menu or its Dock icon, after asking if that is needed.
#[command]
pub(crate) fn quit_asked(handle: Handle) {
    request_quit(&handle);
}

/// Quits SealedOff without asking anything more.
pub(crate) fn quit(handle: &Handle) {
    QUIT_OK.store(true, Ordering::SeqCst);
    handle.exit();
}

/// What is known of the Spaces, for the questions on quitting and on closing the window.
#[derive(Clone, Default)]
struct Found {
    /// Whether any Space keeps running, also while it is stopped.
    any_kept: bool,
    /// The names of the Spaces that keep running and run now.
    kept: Vec<String>,
    /// The ids of the Spaces that run, or are being paused or resumed.
    live: Vec<String>,
    /// The ids of the Spaces that can be paused.
    pauses: Vec<String>,
    /// The ids of the Spaces that forget.
    forgets: Vec<String>,
}

/// The last known answer, so that the main thread can read it without waiting for the engine's
/// lock.
static FOUND: Mutex<Option<Found>> = Mutex::new(None);

/// Reads what quitting needs to know from the engine, and remembers the answer in [`FOUND`].
fn look(m: &SpaceManager) {
    let ids = m.kept_ids();
    let running = ids.iter().filter(|id| m.is_running(id));
    let those = |f: &dyn Fn(&SpaceRecord) -> bool| -> Vec<String> {
        m.spaces().filter(|r| f(r)).map(|r| r.id.clone()).collect()
    };
    let mut live = m.running_ids();
    live.extend(m.turning_ids());
    *FOUND.lock().unwrap() = Some(Found {
        any_kept: !ids.is_empty(),
        kept: running
            .filter_map(|id| m.space(id).map(|r| r.name.clone()))
            .collect(),
        live,
        pauses: those(&|r| m.no_pause(&r.id).is_ok_and(|n| n.is_none())),
        forgets: those(&|r| r.disposable),
    });
}

/// Returns what is known of the Spaces, without waiting for the engine: a Touch ID prompt can hold
/// its lock, and this is called on the main thread. While the lock is taken, the last known answer
/// is returned.
fn found_now(d: &Desktop) -> Found {
    if let Ok(m) = d.engine.try_lock() {
        look(&m);
    }
    FOUND.lock().unwrap().clone().unwrap_or_default()
}

/// What the question on quitting is about.
#[derive(serde::Serialize, Clone)]
pub(crate) struct Quitting {
    /// The names of the Spaces that keep running.
    kept: Vec<String>,
    /// Whether something the user asked for is not ready yet.
    unfinished: bool,
    /// Whether any Space runs or is starting.
    running: bool,
    /// Whether any of those can be paused.
    pauses: bool,
    /// Whether any of those forgets.
    forgets: bool,
}

/// Returns what the question on quitting is about now.
fn quitting(app: &App) -> Quitting {
    let found = found_now(&app.desktop);
    let mut ids = crate::pause::on_their_way(&app.busy);
    ids.extend(found.live);
    let any = |of: &[String]| ids.iter().any(|id| of.contains(id));
    Quitting {
        // A job the user asked for that is not done yet is a reason to ask too.
        unfinished: app.jobs.wanted(),
        running: !ids.is_empty(),
        pauses: any(&found.pauses),
        forgets: any(&found.forgets),
        kept: found.kept,
    }
}

/// Brings the window forward to ask before quitting, if any Space runs or a job the user waits for
/// is unfinished. Paused Spaces are no reason to ask, because they stay as they are. Returns whether
/// it asked.
///
/// The page shows the question when it gets `quit-request`.
pub(crate) fn ask_before_quit(handle: &Handle) -> bool {
    let Some(app) = handle.try_state() else {
        return false;
    };
    let q = quitting(app);
    if !q.running && !q.unfinished {
        return false;
    }
    show_main(handle);
    handle.emit("quit-request", q);
    true
}

/// Returns whether [`ask_before_quit`] would ask.
pub(crate) fn asks_before_quit(app: &App) -> bool {
    let q = quitting(app);
    q.running || q.unfinished
}

/// Returns whether the app may exit now, and asks the user if not.
///
/// It may once Quit was confirmed, while the Mac ends the session (logout, restart, shutdown), in
/// the journeys, which end the app themselves, and when there is nothing to ask about. Otherwise
/// [`ask_before_quit`] asks, and the exit waits.
pub(crate) fn may_exit(handle: &Handle) -> bool {
    if QUIT_OK.load(Ordering::SeqCst) || session_ending() || crate::journeys::enabled() {
        return true;
    }
    !ask_before_quit(handle)
}

/// Quits from the menu or by ⌘Q, after asking if that is needed ([`may_exit`]).
pub(crate) fn request_quit(handle: &Handle) {
    if may_exit(handle) {
        quit(handle);
    }
}

/// Returns whether closing the window should only hide it: a Space keeps running, or the user waits
/// for something that a notification will say is ready.
pub(crate) fn hide_on_close(handle: &Handle) -> bool {
    handle
        .try_state()
        .is_some_and(|a| a.jobs.wanted() || found_now(&a.desktop).any_kept)
}

/// Starts the keeper and the menu bar icon, and posts the notification about Spaces that wait for
/// Touch ID.
pub(crate) fn start(handle: Handle, desktop: Arc<Desktop>) {
    tell_waiting(&handle, &desktop);
    // The icon shows when there is a copy that could go to the Mac, and when one is there.
    let h = handle;
    desktop.on_icon(move |icon| {
        let (h, icon) = (h, icon.clone());
        h.clone().run_on_main_thread(move || dress_icon(&icon));
    });
    menu_bar_icon(&handle);
    // The keeper. It runs until the app ends.
    std::thread::spawn(move || {
        let mut awake: Option<KeepAwake> = None;
        loop {
            let tended = desktop.tend_kept(Instant::now());
            desktop.engine.lock().unwrap().tend_sound(Instant::now());
            if !tended.left_stopped.is_empty() {
                let names = names_of(&desktop, &tended.left_stopped);
                notify(
                    &handle,
                    "keep.notify.stoppedTitle",
                    "keep.notify.stoppedBody",
                    &names,
                    Click::Nothing,
                );
            }
            // Spaces that ran short of memory, where a program was closed so that the Space could
            // go on.
            let short = desktop.engine.lock().unwrap().memory_news(Instant::now());
            if !short.is_empty() {
                notify(
                    &handle,
                    "memory.notify.title",
                    "memory.notify.body",
                    &names_of(&desktop, &short),
                    Click::Nothing,
                );
            }
            sync(&desktop, Some(&mut awake));
            std::thread::sleep(LOOK_EVERY);
        }
    });
}

/// Posts the notification about Spaces that wait for Touch ID, once while SealedOff runs. There are
/// none to tell about while the terms are not agreed to.
pub(crate) fn tell_waiting(handle: &Handle, desktop: &Desktop) {
    static TOLD: AtomicBool = AtomicBool::new(false);
    if crate::journeys::enabled() {
        return;
    }
    let waiting = waiting_names(desktop);
    if waiting.is_empty() || TOLD.swap(true, Ordering::SeqCst) {
        return;
    }
    notify(
        handle,
        "keep.notify.waitingTitle",
        "keep.notify.waitingBody",
        &waiting,
        Click::StartKept,
    );
}

/// Returns the names of the Spaces `ids`, leaving out any that no longer exists.
fn names_of(d: &Desktop, ids: &[String]) -> Vec<String> {
    let m = d.engine.lock().unwrap();
    ids.iter()
        .filter_map(|id| m.space(id).map(|r| r.name.clone()))
        .collect()
}

/// Returns the names of the Spaces that keep running and wait for Touch ID to start.
fn waiting_names(d: &Desktop) -> Vec<String> {
    let ids = d.engine.lock().unwrap().kept_waiting();
    names_of(d, &ids)
}

/// Brings the Mac in line with the Spaces that keep running: awake while one runs on power, and
/// with SealedOff as a login item while there is one.
///
/// Only the keeper passes `awake`, which holds the Mac awake for as long as it is `Some`.
fn sync(desktop: &Desktop, awake: Option<&mut Option<KeepAwake>>) {
    let (kept, running) = {
        let m = desktop.engine.lock().unwrap();
        look(&m);
        // Until the engine's records are opened it is not known which Spaces keep running, so the
        // login item stays as it is.
        if m.is_shut() {
            return;
        }
        (!m.kept_ids().is_empty(), m.any_kept_running())
    };
    if let Some(awake) = awake {
        let hold = running && crate::journeys::on_power();
        if hold && awake.is_none() {
            *awake = KeepAwake::hold("SealedOff: a Space keeps running");
        } else if !hold {
            *awake = None;
        }
        crate::journeys::note_awake(awake.is_some());
    }
    // The journeys must never change this Mac's login items.
    if !crate::journeys::enabled() {
        let change = matches!(
            (kept, login_item_state()),
            (true, LoginItem::Off) | (false, LoginItem::On | LoginItem::NeedsApproval)
        );
        if change && set_login_item(kept).is_none() {
            eprintln!("SealedOff: macOS refused to change the login item");
        }
    }
}

/// Adds the menu bar icon, on the main thread. It stays while SealedOff runs. Every click opens the
/// panel. There is no menu.
fn menu_bar_icon(handle: &Handle) {
    let h = *handle;
    handle.run_on_main_thread(move || {
        sealedoff_platform_macos::run::make_icon(move || icon_clicked(&h));
        if let Some(a) = h.try_state() {
            dress_icon(&a.desktop.icon());
        }
    });
}

/// Opens or closes the panel, when the icon was clicked or was pressed with the keyboard or
/// VoiceOver. Call it on the main thread.
pub(crate) fn icon_clicked(h: &Handle) {
    if let Some(a) = h.try_state() {
        a.desktop.icon_clicked();
    }
}

/// Draws the menu bar icon and gives it its words. Call it on the main thread.
///
/// The icon is plain; has a dot while something copied in a Space could go to the Mac; is filled
/// while a Space's text is on the Mac's clipboard; and is a microphone while a Space listens or
/// asks to.
fn dress_icon(icon: &Icon) {
    let strings = Strings::load();
    let (png, says): (&[u8], String) = match icon {
        Icon::Plain => (
            include_bytes!("../icons/tray.png"),
            strings.t("toMac.icon.plain", &[]),
        ),
        Icon::Copied(name) => (
            include_bytes!("../icons/tray-dot.png"),
            strings.t("toMac.icon.copied", &[("name", name)]),
        ),
        Icon::OnMac(name) => (
            include_bytes!("../icons/tray-filled.png"),
            strings.t("toMac.icon.on", &[("name", name)]),
        ),
        Icon::Asks(name) => (
            include_bytes!("../icons/tray-mic.png"),
            strings.t("mic.icon.asks", &[("name", name)]),
        ),
        Icon::Listens(name) => (
            include_bytes!("../icons/tray-mic-on.png"),
            strings.t("mic.icon.on", &[("name", name)]),
        ),
    };
    sealedoff_platform_macos::run::dress_icon(png, &says);
}

/// Posts a notification about the Spaces `names`. `title` and `body` are keys of the strings table.
fn notify(handle: &Handle, title: &str, body: &str, names: &[String], click: Click) {
    let strings = Strings::load();
    let list = crate::engine::and_list(&strings, names);
    let said = |key: &str| strings.plural(key, names.len() as u64, &[("names", &list)]);
    // Where the Mac can't show the notification, the app's own window says the same once it is
    // opened.
    let id = format!("sealedoff.{title}");
    crate::notify::post(handle, &id, &said(title), &said(body), "", click);
}
