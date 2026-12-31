// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Lets an assistant work SealedOff once the user has let it in. An assistant is a program on this
//! Mac, such as Claude Code, that reaches the app through the tool `sealedoff-ask`.
//!
//! The way in is one Unix socket, called the door. It is open only while the switch in *Settings ›
//! Assistants* is on. Each connection takes one Touch ID, and gives the assistant nothing that it
//! could use again after the connection ends.
//!
//! In a release a panic ends the app and every running Space, and what arrives here was written by
//! another program. So nothing in this module may panic, whatever it is given.
//!
//! How it works:
//! 1. A thread opens and closes the door as the switch, the terms and the first run change
//!    ([`refresh`]). While the door is closed, a word in a file beside the socket tells the tool
//!    why.
//! 2. `serve.rs` checks which program connects, asks for Touch ID, and reads its requests one at a
//!    time.
//! 3. A request to look is answered by `views.rs`, a request to change something by `acts/`.
//! 4. A connection ends when the assistant hangs up, is idle or connected for too long, or when the
//!    user disconnects it, turns the switch off or locks the Mac.
//!
//! The files beside this one:
//! - `serve.rs`: the socket and its connections.
//! - `views.rs`: what an assistant can look at.
//! - `words.rs`: the sentences the user reads when an assistant asks.
//! - `sure.rs`: the same kind of question before the Mac app changes something.
//! - `acts/`: what an assistant can change.
//!
//! Where it fits:
//! - Started by `engine/mod.rs`. The page and the menu bar panel show who is connected and can
//!   disconnect them. `engine/lock_guard.rs` ends every connection when the Mac locks.
//! - What an assistant may see and change is in `crates/engine/src/assistants/`. The table of
//!   requests and the frames on the socket are in `crates/control`, which the tool in `crates/ask`
//!   shares.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
// A refusal is made once, at the end of a request that somebody waits for, so its size costs
// nothing.
#![allow(clippy::result_large_err)]

mod acts;
mod firewalls;
mod serve;
pub(crate) mod sure;
mod views;
mod words;

use crate::shell::{Handle, Shared};
use sealedoff_command::command;
pub(crate) use words::english;

use crate::engine::{App, Refused, Res};
use crate::util::{blocking, unix_now};
use sealedoff_engine::assistants::{Door, Said};
use sealedoff_engine::SpaceManager;
use sealedoff_keys_apple::{Finger, FingerKey};
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// For how long no assistant may ask anything after an answer of the user could not be saved.
const UNKEPT: Duration = Duration::from_secs(60 * 60);
/// The most connections there may be at once.
const MOST_ASSISTANTS: usize = 4;
/// A connection on which nothing is asked for this long is ended.
const IDLE_BEFORE_CLOSE: Duration = Duration::from_secs(15 * 60);
/// Every connection is ended after this long, however busy it is.
const LONGEST: Duration = Duration::from_secs(8 * 60 * 60);

/// How long the user has for Touch ID, both to let an assistant connect and after a yes.
const FINGER: Duration = Duration::from_secs(60);

/// Locks `m`, even if a thread panicked while it held the lock.
pub(super) fn held<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Runs `f` with the engine locked, even if a thread panicked while it held the lock.
pub(super) fn with_engine<T>(app: &App, f: impl FnOnce(&mut SpaceManager) -> T) -> T {
    let mut m = app.desktop.engine.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut m)
}

/// A connection that the user let in.
struct Conn {
    /// When the connection began, in seconds since 1970.
    since: u64,
    /// The same moment by a clock that never jumps, for [`LONGEST`].
    began: Instant,
    /// The name of the program that seems to have started the tool. It is only a hint, and is not
    /// checked.
    by: Option<String>,
    /// How many requests were answered on it.
    done: u32,
    /// The socket, so that the connection can be closed from outside its thread.
    stream: UnixStream,
    /// Set when the connection has ended.
    over: Arc<AtomicBool>,
    /// The jobs it began, which are the only ones it may cancel.
    jobs: BTreeSet<u64>,
}

/// Everything this module remembers while the app runs. None of it is saved.
#[derive(Default)]
struct State {
    /// The number of the newest connection. Numbers are never used twice.
    next: u64,
    /// The connections that were let in, by their number.
    conns: BTreeMap<u64, Conn>,
    /// The connection that waits for Touch ID now: its number, its dialog, and the flag that says
    /// it is over.
    connecting: Option<(u64, Finger, Arc<AtomicBool>)>,
    /// The connection whose question is on the screen, with its Touch ID dialog if that is open.
    asking: Option<(u64, Option<Finger>)>,
    /// The flag that tells the listening thread to stop. `None` while the door is closed.
    listening: Option<Arc<AtomicBool>>,
    /// The word that was last left beside the socket.
    word: Option<&'static str>,
    /// Until then no assistant may ask anything: the user's last answer could not be saved, and
    /// must count all the same.
    rests: Option<Instant>,
    /// The device and inode of the socket file we made. Another file in its place is not ours.
    at: Option<(u64, u64)>,
}

/// Set when SealedOff is quitting: the door stays closed while its Spaces stop.
static QUITTING: AtomicBool = AtomicBool::new(false);

/// The module's state, made at its first use.
static STATE: Mutex<Option<State>> = Mutex::new(None);

/// Runs `f` with the module's state locked. `f` must be short, and must not lock the engine.
fn state<T>(f: impl FnOnce(&mut State) -> T) -> T {
    f(held(&STATE).get_or_insert_with(State::default))
}

/// Returns the path of the socket where assistants reach the app.
///
/// A development build has a path of its own, and only a development build lets the environment
/// change it.
pub(crate) fn socket() -> std::io::Result<PathBuf> {
    #[cfg(debug_assertions)]
    if let Some(p) = std::env::var_os("SEALEDOFF_ASK_SOCK") {
        return Ok(PathBuf::from(p));
    }
    let name = if cfg!(debug_assertions) {
        "ask-dev.sock"
    } else {
        "ask.sock"
    };
    Ok(sealedoff_engine::run_dir()?.join(name))
}

// When the door is open.

/// Returns the word that is left in a file beside the socket: `on`, or why the door is closed.
fn word(app: &App) -> &'static str {
    let set_up = app.settings_now().onboarding.as_deref() == Some("done");
    let (door, agreed, shut) = with_engine(app, |m| {
        (m.door(), !m.terms_standing().needed(), m.is_shut())
    });
    let set_up = set_up || crate::journeys::enabled();
    match why_not(agreed, set_up, shut, door.on) {
        Some(word) => word,
        None if !finger_ready(&door) => "no-touch-id",
        None => "on",
    }
}

/// Returns what the user has to do before an assistant can connect: agree to the terms, finish the
/// first run, or turn the switch on. `None` if nothing is missing.
///
/// `shut` means that the engine's records are not opened yet. A new folder is shut until its first
/// run is done, so `shut` counts as *off* only after that: the terms can't be read then, and must
/// not be reported as missing.
fn why_not(agreed: bool, set_up: bool, shut: bool, on: bool) -> Option<&'static str> {
    if !agreed && !(shut && set_up) {
        Some("terms")
    } else if !set_up {
        Some("first-run")
    } else if shut || !on {
        Some("off")
    } else {
        None
    }
}

/// Returns whether Touch ID can be asked for with the door's key.
fn finger_ready(door: &Door) -> bool {
    crate::journeys::enabled() || FingerKey::load(door.key.clone()).is_ok()
}

/// Opens or closes the door, as things stand now.
pub(crate) fn refresh(handle: &Handle) {
    let Some(app) = handle.try_state() else {
        return;
    };
    if QUITTING.load(Ordering::SeqCst) {
        return;
    }
    let word = word(app);
    // If another program has put its own file in the socket's place, the door is closed and made
    // again.
    if state(|s| s.listening.is_some()) && !serve::door_stands() {
        // This is noted only once, so that a program that keeps replacing the socket can't fill the
        // log.
        static SAID: AtomicBool = AtomicBool::new(false);
        if !SAID.swap(true, Ordering::SeqCst) {
            with_engine(app, |m| m.note_assistant("feed.assistant.door", None));
        }
        if let Some(stop) = state(|s| s.listening.take()) {
            stop.store(true, Ordering::SeqCst);
        }
    }
    // The word is remembered first. A door that has to be opened gets its stop flag under the same
    // lock, so that two calls can't both open it.
    let (changed, start) = state(|s| {
        let changed = s.word != Some(word);
        s.word = Some(word);
        let start = word == "on" && s.listening.is_none() && !QUITTING.load(Ordering::SeqCst);
        if start {
            s.listening = Some(Arc::default());
        }
        (changed, start.then(|| s.listening.clone()).flatten())
    });
    if let Some(stop) = start {
        if let Err(e) = serve::listen(handle, stop) {
            eprintln!("SealedOff: assistants cannot connect: {e}");
            state(|s| s.listening = None);
        }
    }
    if word != "on" {
        close();
    }
    if changed {
        serve::leave_word(Some(word));
        handle.emit("assistants-changed", ());
    }
}

/// Starts the thread that looks after the door from now on.
///
/// It follows the switch, the terms, the first run and whether Touch ID can be used, and it ends
/// connections that have lasted longer than [`LONGEST`].
pub(crate) fn start(handle: Handle) {
    let _ = serve::thread("assistants door", move || loop {
        refresh(&handle);
        let old: Vec<u64> = state(|s| {
            s.conns
                .iter()
                .filter(|(_, c)| c.began.elapsed() > LONGEST)
                .map(|(id, _)| *id)
                .collect()
        });
        old.into_iter().for_each(end);
        std::thread::sleep(Duration::from_secs(2));
    });
}

/// Closes the door and ends every connection.
fn close() {
    if let Some(stop) = state(|s| s.listening.take()) {
        stop.store(true, Ordering::SeqCst);
        if let Ok(p) = socket() {
            let _ = std::fs::remove_file(p);
        }
    }
    end_all();
}

/// Closes the door for good when SealedOff quits, and removes the word beside the socket.
pub(crate) fn quit() {
    QUITTING.store(true, Ordering::SeqCst);
    close();
    serve::leave_word(None);
}

/// Ends every connection now, and takes down whatever one of them put on the screen.
///
/// It takes no lock but this module's own and doesn't wait for the engine, because it is the first
/// thing called when the Mac locks.
pub(crate) fn end_all() {
    let (streams, fingers, asking) = state(|s| {
        let mut fingers = Vec::new();
        if let Some((_, f, over)) = s.connecting.take() {
            over.store(true, Ordering::SeqCst);
            fingers.push(f);
        }
        let asking = s.asking.is_some();
        if let Some((_, Some(f))) = &s.asking {
            fingers.push(f.clone());
        }
        let streams: Vec<UnixStream> = s
            .conns
            .values()
            .filter_map(|c| {
                c.over.store(true, Ordering::SeqCst);
                c.stream.try_clone().ok()
            })
            .collect();
        (streams, fingers, asking)
    });
    // The dialogs are taken down and the sockets closed after the lock was given back.
    fingers.iter().for_each(Finger::take_down);
    if asking {
        sealedoff_platform_macos::question::take_down();
        sealedoff_platform_macos::files::end_save_panel();
    }
    for s in streams {
        let _ = s.shutdown(std::net::Shutdown::Both);
    }
}

/// Ends connection `id`, and takes its question off the screen.
fn end(id: u64) {
    let (stream, asking) = state(|s| {
        let asking = match &s.asking {
            Some((who, f)) if *who == id => Some(f.clone()),
            _ => None,
        };
        let stream = s.conns.get(&id).and_then(|c| {
            c.over.store(true, Ordering::SeqCst);
            c.stream.try_clone().ok()
        });
        (stream, asking)
    });
    if let Some(f) = asking {
        if let Some(f) = f {
            f.take_down();
        }
        sealedoff_platform_macos::question::take_down();
        sealedoff_platform_macos::files::end_save_panel();
    }
    if let Some(s) = stream {
        let _ = s.shutdown(std::net::Shutdown::Both);
    }
}

// Touch ID, and what an answer counts for.

/// Asks for Touch ID with the door's own key.
///
/// Returns `Said::No` if the user cancelled, and `Said::Nothing` if nobody answered or the dialog
/// was taken down.
fn finger(app: &App, f: &Finger, reason: &str) -> Said {
    if let Some(a) = crate::journeys::finger() {
        return a;
    }
    let key = with_engine(app, |m| m.door().key);
    let Ok(key) = FingerKey::load(key) else {
        return Said::Nothing;
    };
    use sealedoff_hypervisor::PlatformError as E;
    match key.ask(f, reason) {
        Ok(()) => Said::Yes,
        Err(E::Cancelled) => Said::No,
        Err(_) => Said::Nothing,
    }
}

/// Saves the user's answer `said` about the effects `about` in the sealed record, where it counts
/// against further questions.
fn keep_answer(app: &App, about: &[String], said: Said) {
    let kept = with_engine(app, |m| {
        let mut d = m.door();
        d.answered(about, said, unix_now());
        m.keep_door(&d)
    });
    if let Err(e) = kept {
        eprintln!("SealedOff: an answer to an assistant was not kept: {e}");
        // Making the record unwritable must not win an assistant more questions, so all questions
        // stop for a while.
        state(|s| s.rests = Some(Instant::now() + UNKEPT));
    }
}

/// Returns whether no assistant may ask anything for now.
fn rests(app: &App) -> bool {
    state(|s| s.rests.is_some_and(|t| Instant::now() < t))
        || with_engine(app, |m| m.door().rests(unix_now()))
}

// What the window and the menu bar show, and their buttons.

/// A connected assistant, as *Settings › Assistants* shows it.
#[derive(serde::Serialize)]
pub(crate) struct Connected {
    id: u64,
    since: u64,
    by: Option<String>,
    done: u32,
}

/// Everything *Settings › Assistants* shows. `word` is the word of [`word`].
#[derive(serde::Serialize)]
pub(crate) struct Assistants {
    on: bool,
    word: &'static str,
    /// The path of `sealedoff-ask`, for the line the user gives their assistant.
    tool: Option<String>,
    connected: Vec<Connected>,
}

/// Returns the assistants that are connected now, the oldest first.
fn connected() -> Vec<Connected> {
    state(|s| {
        s.conns
            .iter()
            .map(|(id, c)| Connected {
                id: *id,
                since: c.since,
                by: c.by.clone(),
                done: c.done,
            })
            .collect()
    })
}

/// Returns a line for each connected assistant, with its number, and whether one is asking for
/// something now. The menu bar panel shows this.
pub(crate) fn there(t: &sealedoff_desktop_macos::Strings) -> (Vec<(u64, String)>, bool) {
    let all = connected()
        .into_iter()
        .map(|c| {
            let at = words::when(c.since);
            let at = at.rsplit(' ').next().unwrap_or_default();
            let how = match &c.by {
                Some(by) => t.t("assistants.sinceBy", &[("time", at), ("app", by)]),
                None => t.t("assistants.since", &[("time", at)]),
            };
            (c.id, how)
        })
        .collect();
    (all, state(|s| s.connecting.is_some() || s.asking.is_some()))
}

/// Ends connection `id`, or every connection if none is given. This is *Disconnect* in the menu bar
/// and the window.
#[command]
pub(crate) fn assistants_disconnect(id: Option<u64>) {
    match id {
        Some(id) => end(id),
        None => end_all(),
    }
}

/// Returns what *Settings › Assistants* shows.
#[command]
pub(crate) async fn assistants(app: Shared<'_>) -> Res<Assistants> {
    let h = app.handle;
    crate::shell::spawn_blocking(move || {
        let app = h.state();
        Assistants {
            on: with_engine(app, |m| m.door().on),
            word: word(app),
            tool: crate::engine::ask_tool()
                .ok()
                .map(|p| p.to_string_lossy().into_owned()),
            connected: connected(),
        }
    })
    .await
    .map_err(Refused::other)
}

/// Turns the switch in *Settings › Assistants* on or off, and returns whether it is as asked.
///
/// Turning it on asks for Touch ID with a key that is made for the door then. If the user cancels,
/// it stays off and the answer is false. Turning it off works at once, and ends every connection.
#[command]
pub(crate) async fn assistants_set(app: Shared<'_>, on: bool) -> Res<bool> {
    let h = app.handle;
    blocking(move || {
        let app = h.state();
        let mut d = with_engine(app, |m| m.door());
        if on && !d.on {
            if let Some(said) = crate::journeys::finger() {
                if said != Said::Yes {
                    return Ok(false);
                }
            } else {
                let key = FingerKey::make()
                    .map_err(|_| crate::engine::keyed("assistants.noTouchId", "", ""))?;
                let t = sealedoff_desktop_macos::Strings::load();
                use sealedoff_hypervisor::PlatformError as E;
                match key.ask(&Finger::default(), &t.t("touch.assistants.on", &[])) {
                    Ok(()) => {}
                    Err(E::Cancelled) => return Ok(false),
                    // This is not a no: Touch ID is locked out, or could not ask.
                    Err(e) => {
                        let e = sealedoff_engine::EngineError::from(e);
                        return Err(crate::engine::explain(Box::new(e)));
                    }
                }
                d.key = key.blob().to_vec();
            }
        }
        d.on = on;
        with_engine(app, |m| {
            m.keep_door(&d)?;
            m.note_assistant(
                if on {
                    "feed.assistant.on"
                } else {
                    "feed.assistant.off"
                },
                None,
            );
            Ok(())
        })
        .map_err(|e: sealedoff_engine::EngineError| crate::engine::explain(Box::new(e)))?;
        refresh(&h);
        Ok(on)
    })
    .await
}

// A Space that an assistant made.

/// Shows the user what Space `id` is, if an assistant made it and the user has not seen it yet.
/// Returns whether the Space may start.
///
/// Called before every start, whoever starts the Space. Don't call it on the main thread: it waits
/// for the answer.
pub(crate) fn seen_first(app: &App, id: &str) -> bool {
    if !with_engine(app, |m| m.not_shown_yet(id)) {
        return true;
    }
    let t = sealedoff_desktop_macos::Strings::load();
    let Some((title, body)) = with_engine(app, |m| words::made(&t, m, id)) else {
        return false;
    };
    let yes = words::shown(
        &title,
        &body,
        &t.t("ask.made.start", &[]),
        &t.t("ask.no", &[]),
    );
    yes == Said::Yes && with_engine(app, |m| m.assistant_space_shown(id)).is_ok()
}

/// Does the same as [`seen_first`] for a command. Fails with `error.cancelled` if the user says no.
pub(crate) async fn look_first(handle: &Handle, id: &str) -> Res<()> {
    let (h, i) = (*handle, id.to_string());
    let go = crate::shell::spawn_blocking(move || seen_first(h.state(), &i))
        .await
        .map_err(Refused::other)?;
    match go {
        true => Ok(()),
        false => Err(crate::engine::keyed("error.cancelled", "", "")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_word_is_the_first_thing_its_person_has_to_do() {
        // The arguments are: agreed, set up, shut, on. A new install is shut, and its switch is
        // off.
        assert_eq!(why_not(false, false, true, false), Some("terms"));
        assert_eq!(why_not(true, false, true, false), Some("first-run"));
        assert_eq!(why_not(true, false, false, false), Some("first-run"));
        assert_eq!(why_not(true, true, false, false), Some("off"));
        // The terms have changed since they were agreed to.
        assert_eq!(why_not(false, true, false, true), Some("terms"));
        // The records have not been opened yet: the terms in them are unread, not missing.
        assert_eq!(why_not(false, true, true, true), Some("off"));
    }

    /// The door opens only if all four conditions hold.
    #[test]
    fn nobody_is_let_in_before_all_of_it() {
        for n in 0..16u8 {
            let [agreed, set_up, shut, on] = [1, 2, 4, 8].map(|bit| n & bit != 0);
            let open = why_not(agreed, set_up, shut, on).is_none();
            assert_eq!(open, agreed && set_up && !shut && on);
        }
    }

    /// The times and numbers that the guide and the tool tell assistants must be those that this
    /// module and the engine use.
    #[test]
    fn the_guide_says_the_limits_there_are() {
        let one_line = |s: &str| {
            let words: Vec<&str> = s.split_whitespace().filter(|w| *w != "\\").collect();
            words.join(" ")
        };
        let guide = one_line(include_str!("../../../ask/GUIDE.md"));
        let table = one_line(include_str!("../../../control/src/table.rs"));
        let tools = one_line(include_str!("../../../ask/src/tool/mcp.rs"));
        assert_eq!(IDLE_BEFORE_CLOSE, Duration::from_secs(15 * 60));
        assert!(guide.contains("nothing is asked for 15 minutes"));
        assert_eq!(words::WAIT, Duration::from_secs(2 * 60));
        assert!(tools.contains("Waits up to two minutes for the answer"));
        assert_eq!(FINGER, Duration::from_secs(60));
        assert!(tools.contains("a minute more for Touch ID"));
        assert_eq!(crate::spacefile::SHEET, Duration::from_secs(10 * 60));
        assert!(tools.contains("ten minutes"));
        let codes = one_line(include_str!("../../../control/src/code.rs"));
        assert_eq!(LONGEST, Duration::from_secs(8 * 60 * 60));
        assert!(guide.contains("eight hours") && codes.contains("eight hours"));
        assert_eq!(SpaceManager::UNSEEN, 5);
        assert!(table.contains("five Spaces you made have not been opened yet"));
        let most = sealedoff_control::table::MAX_NAME;
        assert_eq!(most, sealedoff_engine::look::MAX_NAME);
        assert_eq!(most, sealedoff_spacefile::card::MAX_NAME);
    }
}
