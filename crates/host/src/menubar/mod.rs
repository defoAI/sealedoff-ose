// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Fills SealedOff's panel in the menu bar, and does what its buttons ask for.
//!
//! The panel is short each time it opens: the Spaces that are open, one *Start a Space* button,
//! sound, a USB device if one is plugged in, *Open SealedOff* and *Quit*. Every other Space, *Stop
//! all* and *Activity* are behind *More*. The Mac draws the panel, not the app's web page, so this
//! folder makes plain data ([`Panel`]) and gets the key of each button that is pressed. No button
//! here stops one Space by itself.
//!
//! How it works:
//! 1. While the panel is open, the desktop crate asks [`Sections::now`] again and again for what it
//!    shows.
//! 2. `look.rs` reads the engine and the monitor at one moment, and waits only briefly for a busy
//!    engine.
//! 3. `panel.rs` turns that and the panel's own [`State`] (what is opened, what went wrong) into
//!    the panel.
//! 4. A press comes to [`Sections::pressed`] as a key such as `act:work`. Anything slow runs on
//!    another thread.
//!
//! The files beside this one:
//! - `look.rs`: reads everything the panel shows.
//! - `panel.rs`: makes the panel from it, without an engine, so that its tests cover every state.
//! - `jobwords.rs`: puts SealedOff's own work into words.
//!
//! Where it fits:
//! - [`start`] is called once by `engine/mod.rs` as the app starts.
//! - The desktop crate (`crates/desktop-macos/src/to_mac.rs`) owns the menu bar icon and the
//!   clipboard's card, which these sections surround. `crates/platform-macos` draws it all.
//! - The sections for USB devices and the microphone are made in `../devices.rs` and
//!   `../microphone.rs`.

mod jobwords;
mod look;
mod panel;

use crate::shell::{Handle, Shared};
use panel::{panel, waits};
use sealedoff_command::command;

use crate::engine::{explain, keyed, show_main, Refused};
use crate::spaces;
use sealedoff_desktop_macos::to_mac::Sections;
use sealedoff_desktop_macos::Strings;
use sealedoff_engine::sound::SoundBefore;
use sealedoff_listen_macos::Microphone;
use sealedoff_platform_macos::tomac::Panel;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The id of the one row that stands for all throwaways. No Space's id has the character `~`.
const THROWAWAYS: &str = "~throwaways";

/// How long a row shows what went wrong with the last press.
const NOTE_STAYS: Duration = Duration::from_secs(8);

/// How long *All on* and *All off* can be undone.
const UNDO: Duration = Duration::from_secs(10);

/// How long a row keeps its speaker and volume after the last sound, so that a short ping does not
/// make the rows move.
const QUIET: Duration = Duration::from_secs(8);

/// Whether the Advanced switch is on. The switch is the page's, which passes it on whenever it
/// changes.
static ADVANCED: AtomicBool = AtomicBool::new(false);

/// Takes over the page's Advanced switch.
#[command]
pub(crate) fn set_advanced(on: bool) {
    ADVANCED.store(on, Ordering::SeqCst);
}

/// Gives the desktop's panel its other sections.
pub(crate) fn start(handle: &Handle) {
    let app = handle.state();
    app.desktop.set_sections(Arc::new(MenuBar(Arc::new(Inner {
        handle: *handle,
        words: Strings::load(),
        state: Mutex::default(),
    }))));
}

/// The panel's sections, as the desktop crate asks for them.
struct MenuBar(Arc<Inner>);

/// What the sections need, shared with the threads that a press starts.
struct Inner {
    handle: Handle,
    words: Strings,
    state: Mutex<State>,
}

/// What the panel remembers between two readings. None of it is saved.
#[derive(Default)]
struct State {
    /// The row that is opened in place. Only with Advanced on.
    open: Option<String>,
    /// The user chose Quit and has not answered the question yet.
    asking: bool,
    /// For each Space, what went wrong with the last press, and until when that is shown.
    notes: HashMap<String, (String, Instant)>,
    /// What was shown last. It is shown again while the engine does not answer.
    last: Panel,
    /// What the user has open in the Devices section: a list of Spaces, or a question.
    device: Option<crate::devices::Open>,
    /// Whether *More* was pressed. The panel is short again each time it opens.
    more: bool,
    /// Whether the list behind *Start a Space* is open.
    starting: bool,
    /// The devices the user has had a chance to see. Any other device is marked *New*. `None` until
    /// the first reading, which marks nothing.
    known: Option<HashSet<String>>,
    /// The devices shown since the panel opened. They count as seen the next time it opens.
    shown: HashSet<String>,
    /// What every Space's sound was before *All on* or *All off*, and until when that can be
    /// undone.
    undo: Option<(SoundBefore, Instant)>,
    /// When each row was last seen to play sound.
    played: HashMap<String, Instant>,
    /// Volumes on their way to the engine: the newest for each row, and whether the user has let go
    /// of the slider.
    volumes: HashMap<String, (u8, bool)>,
    /// Whether a thread is carrying those volumes to the engine.
    carrying: bool,
    /// The microphones the panel shows, and the one it says would be used.
    microphones: Vec<Microphone>,
    using: Option<Microphone>,
    /// Whether the list of microphones is open.
    picking: bool,
    /// The maker, model and serial number of the device that the open question is about.
    device_asked: Option<(u16, u16, String)>,
}

impl Sections for MenuBar {
    /// Reads everything and returns the panel. `opened` means that the user has just opened it.
    fn now(&self, opened: bool) -> Panel {
        let me = &self.0;
        {
            let mut s = me.state.lock().unwrap();
            // A panel that was just opened starts afresh.
            if opened {
                (s.open, s.asking, s.picking) = (None, false, false);
                (s.more, s.starting) = (false, false);
                // Whatever was shown the last time counts as seen.
                let shown = std::mem::take(&mut s.shown);
                if let Some(known) = &mut s.known {
                    known.extend(shown);
                }
                s.played.clear();
                // A Space that is being opened for a device goes on opening. A list or a question
                // is put away.
                if !matches!(s.device, Some(crate::devices::Open::Opening(..)) | None) {
                    sealedoff_devlog::event!(
                        Info,
                        "devices",
                        "-",
                        "the panel was opened afresh; the question is put away"
                    );
                    s.device = None;
                }
                s.notes.clear();
            }
            s.notes.retain(|_, (_, until)| *until > Instant::now());
            if s.undo.as_ref().is_some_and(|(_, t)| *t < Instant::now()) {
                s.undo = None;
            }
        }
        let Some(look) = me.look() else {
            // The engine is busy. The panel keeps what it showed last and says that SealedOff is
            // busy; the clipboard's card goes on working.
            let mut p = me.state.lock().unwrap().last.clone();
            let busy = me.app().busy.lock().unwrap().clone();
            let doing = |id: &str| busy.get(id).map(|b| b.key);
            waits(&mut p, &doing, &me.words);
            return p;
        };
        let mut s = me.state.lock().unwrap();
        // The rows that play now are noted, and those that have been silent for a while are
        // dropped.
        for x in &look.spaces {
            if x.sound.is_some_and(|s| s.playing) {
                let id = if x.throwaway { THROWAWAYS } else { &x.id };
                s.played.insert(id.into(), Instant::now());
            }
        }
        s.played.retain(|_, at| at.elapsed() < QUIET);
        s.microphones = look.microphone.there.clone();
        s.using = look.microphone.using().cloned();
        let there: HashSet<String> = look
            .devices
            .lines
            .iter()
            .map(|l| l.at.to_string())
            .collect();
        // A device that was taken out is forgotten, so it is new again when it is plugged in again.
        let known = s.known.get_or_insert_with(|| there.clone());
        known.retain(|id| there.contains(id));
        s.shown.retain(|id| there.contains(id));
        let p = panel(&look, &s, ADVANCED.load(Ordering::SeqCst), &me.words);
        s.shown.extend(p.devices.rows.iter().map(|r| r.id.clone()));
        // The Devices section is written to the development log whenever it changes, because some
        // of its steps happen outside SealedOff.
        if p.devices != s.last.devices {
            if p.devices.rows.is_empty() {
                sealedoff_devlog::event!(
                    Info,
                    "devices",
                    "-",
                    "nothing to show (the Mac has {} plugged in; may take devices: {})",
                    look.devices.lines.len(),
                    look.devices.can_take
                );
            }
            for r in &p.devices.rows {
                let buttons: Vec<&str> = r.buttons.iter().map(|b| b.key.as_str()).collect();
                sealedoff_devlog::event!(
                    Info,
                    "devices",
                    "-",
                    "{} | {} | {:?} | {}",
                    r.name,
                    r.sub,
                    buttons,
                    r.note
                );
            }
        }
        s.last = p.clone();
        p
    }

    /// Does what the button `key` stands for. A key is a word and what it is about, with a colon
    /// between them. Returns at once, with whether the panel closes.
    fn pressed(&self, key: &str) -> bool {
        let me = &self.0;
        let (what, about) = key.split_once(':').unwrap_or((key, ""));
        if what == "dev" {
            return me.device_pressed(about);
        }
        if what == "mic" {
            let mut s = me.state.lock().unwrap();
            s.picking = about == "pick";
            let d = me.app().desktop.clone();
            crate::microphone::pressed(d, about, s.using.clone(), &s.microphones);
            return false;
        }
        match what {
            // The Space was chosen from the list, or its Start was pressed. An open Space is never
            // stopped by this.
            "act" => {
                me.state.lock().unwrap().starting = false;
                me.clone().act(about.into());
            }
            "start" => {
                let mut s = me.state.lock().unwrap();
                s.starting = !s.starting;
            }
            "more" => {
                let mut s = me.state.lock().unwrap();
                (s.more, s.starting, s.open) = (!s.more, false, None);
            }
            "open" => return me.show_in_window(about),
            "assistant" => crate::control::assistants_disconnect(about.parse().ok()),
            "stop-all" => me.clone().stop_all(),
            "sound" => {
                let (me, of) = (me.clone(), about.to_string());
                std::thread::spawn(move || me.app().desktop.toggle_sound(&me.meant(&of)));
            }
            "vol" => {
                // The rest of the key is the row, the volume, and 1 if the user has let go of the
                // slider.
                let mut v = about.rsplitn(3, ':');
                if let (Some(over), Some(Ok(n)), Some(id)) =
                    (v.next(), v.next().map(str::parse), v.next())
                {
                    me.clone().volume(id, n, over == "1");
                }
            }
            "sound-toggle" => {
                // The switch shows on if the sound of any Space is on, so a press on it then turns
                // all of them off.
                let on = {
                    let s = me.state.lock().unwrap();
                    s.last.running.sound.as_ref().is_some_and(|x| x.on)
                };
                me.clone().sound_all(!on);
            }
            "sound-here" => {
                let d = me.app().desktop.clone();
                std::thread::spawn(move || d.play_here());
            }
            "sound-undo" => {
                let was = me.state.lock().unwrap().undo.take();
                if let Some((was, _)) = was {
                    let d = me.app().desktop.clone();
                    std::thread::spawn(move || {
                        if let Err(e) = d.sound_undo(&was) {
                            explain(e.into()).tell();
                        }
                    });
                }
            }
            "settings" => {
                me.screen("protection", about);
                return true;
            }
            "go" => return me.go(about),
            "win" => {
                let Some((id, window)) = about.rsplit_once(':') else {
                    return false;
                };
                let Ok(window) = window.parse() else {
                    return false;
                };
                let (d, id) = (me.app().desktop.clone(), id.to_string());
                std::thread::spawn(move || d.focus_window(&id, window));
                return true;
            }
            "see" => {
                me.screen("running", "");
                return true;
            }
            "today" => {
                me.screen("today", "");
                return true;
            }
            "updates" => {
                me.screen("updates", "");
                // The page alone would not answer a question that the Mac shows.
                if crate::newer::asking() {
                    sealedoff_platform_macos::apps::show_question();
                }
                return true;
            }
            "open-app" => {
                me.on_main(show_main);
                return true;
            }
            "quit" => me.state.lock().unwrap().asking = true,
            "quit-no" => me.state.lock().unwrap().asking = false,
            "quit-yes" => {
                me.on_main(crate::alwayson::quit);
                return true;
            }
            _ => {}
        }
        false
    }
}

impl Inner {
    /// Returns the app's shared state.
    fn app(&self) -> Shared<'_> {
        self.handle.state()
    }

    /// Runs `f` on the main thread, where windows must be handled.
    fn on_main(&self, f: impl FnOnce(&Handle) + Send + 'static) {
        let h = self.handle;
        self.handle.run_on_main_thread(move || f(&h));
    }

    /// Brings SealedOff's window to the front and tells the page to show `go`, about Space `id`.
    /// This is for what the panel can't do itself.
    fn screen(&self, go: &'static str, id: &str) {
        let id = id.to_string();
        self.on_main(move |h| {
            show_main(h);
            h.emit("panel-go", (go, id));
        });
    }

    /// Returns the ids of the Spaces that a row stands for: one, or every throwaway.
    fn meant(&self, row: &str) -> Vec<String> {
        if row != THROWAWAYS {
            return vec![row.into()];
        }
        let d = self.app().desktop.clone();
        let m = d.engine.lock().unwrap();
        m.spaces()
            .filter(|r| r.throwaway)
            .map(|r| r.id.clone())
            .collect()
    }

    /// Takes a volume from a slider and has one thread carry it to the engine.
    ///
    /// Dragging a slider gives dozens of volumes a second. Only the newest for each row is kept, so
    /// the engine never falls behind. `over` means that the user let go of the slider.
    fn volume(self: Arc<Self>, row: &str, to: u8, over: bool) {
        {
            let mut s = self.state.lock().unwrap();
            // The newest volume replaces one that has not been carried yet.
            s.volumes.insert(row.into(), (to, over));
            if std::mem::replace(&mut s.carrying, true) {
                return;
            }
        }
        std::thread::spawn(move || loop {
            let (row, (to, over)) = {
                let mut s = self.state.lock().unwrap();
                match s.volumes.iter().next().map(|(k, v)| (k.clone(), *v)) {
                    Some(next) => next,
                    None => {
                        s.carrying = false;
                        return;
                    }
                }
            };
            self.app()
                .desktop
                .set_volume(&self.meant(&row), to.min(100), over);
            // The volume is removed only once the engine has it, and only if no newer one came
            // meanwhile. Until then the panel shows this volume, so the slider does not jump back.
            let mut s = self.state.lock().unwrap();
            if s.volumes.get(&row) == Some(&(to, over)) {
                s.volumes.remove(&row);
            }
        });
    }

    /// Turns the sound of every Space on or off, and remembers how it was for *Undo*.
    fn sound_all(self: Arc<Self>, on: bool) {
        std::thread::spawn(move || match self.app().desktop.sound_all(on) {
            Ok(was) => {
                self.state.lock().unwrap().undo = Some((was, Instant::now() + UNDO));
            }
            Err(e) => explain(e.into()).tell(),
        });
    }

    /// Returns whether Space `id` is open.
    fn is_open(&self, id: &str) -> bool {
        self.app().desktop.space(id).is_some()
    }

    /// Does what a button of the Devices section asks for, and returns whether the panel closes.
    ///
    /// `about` is the key without `dev:`. It is one of `pick:<at>`, `ask:<at>:<space>`,
    /// `yes:<at>:<space>`, `always:<at>:<space>`, `notnow:<space>`, `back:<space>`, `choose` and
    /// `close`, where `<at>` is the number of the USB port the device is at. The panel stays open
    /// for all but `choose`, because it shows what happens next.
    fn device_pressed(self: &Arc<Self>, about: &str) -> bool {
        use crate::devices::Open;
        let (verb, rest) = about.split_once(':').unwrap_or((about, ""));
        sealedoff_devlog::event!(Info, "devices", "-", "pressed {about}");
        let at_and_space = || {
            let (at, space) = rest.split_once(':')?;
            Some((at.parse::<u64>().ok()?, space.to_string()))
        };
        let d = self.app().desktop.clone();
        let advanced = ADVANCED.load(Ordering::SeqCst);
        // The user pressed a button about this device, so it is not marked as new any more.
        if let Some(at) = rest.split(':').next().filter(|a| a.parse::<u64>().is_ok()) {
            let mut s = self.state.lock().unwrap();
            if let Some(known) = &mut s.known {
                known.insert(at.to_string());
            }
        }
        match verb {
            "pick" => {
                if let Ok(at) = rest.parse() {
                    self.state.lock().unwrap().device = Some(Open::Pick(at));
                }
            }
            "ask" => {
                if let Some((at, space)) = at_and_space() {
                    // The device is noted as it is now, to be compared when the user says yes.
                    let mut s = self.state.lock().unwrap();
                    s.device = Some(Open::Ask(at, space));
                    s.device_asked = d.device_who(at);
                }
            }
            // The question is the same whether or not the Space is open. If it is not, a yes opens
            // it first.
            "yes" | "always" => {
                if let Some((at, space)) = at_and_space() {
                    let always = verb == "always";
                    // The yes is for the device that the question was about. If another one has
                    // been plugged in in its place since, nothing is handed over.
                    let asked = self.state.lock().unwrap().device_asked.take();
                    if asked.is_none() || asked != d.device_who(at) {
                        sealedoff_devlog::event!(
                            Info,
                            "devices",
                            "-",
                            "not the device that was asked about"
                        );
                        self.state.lock().unwrap().device = None;
                        return false;
                    }
                    if self.is_open(&space) {
                        self.state.lock().unwrap().device = None;
                        d.use_device(at, &space, always, advanced);
                    } else {
                        self.state.lock().unwrap().device = Some(Open::Opening(at, space.clone()));
                        self.clone().act(space.clone());
                        let me = self.clone();
                        // This thread waits until the Space is open, and then hands the device
                        // over.
                        std::thread::spawn(move || {
                            let until = Instant::now() + Duration::from_secs(180);
                            let mut opened = false;
                            // A start that failed has left a note under the Space's row, so the
                            // wait can end.
                            let refused =
                                || me.state.lock().unwrap().notes.contains_key(space.as_str());
                            while Instant::now() < until && !opened && !refused() {
                                std::thread::sleep(Duration::from_millis(300));
                                opened = me.is_open(&space);
                            }
                            let mut s = me.state.lock().unwrap();
                            // The user may have closed or changed the question in the meantime.
                            // Then nothing more is done.
                            let still = s.device == Some(Open::Opening(at, space.clone()));
                            if still {
                                s.device = None;
                            }
                            drop(s);
                            if !still || asked != d.device_who(at) {
                                sealedoff_devlog::event!(
                                    Info,
                                    "devices",
                                    "-",
                                    "no longer wanted, or another device"
                                );
                            } else if opened {
                                d.use_device(at, &space, always, advanced);
                            } else {
                                me.not_opened(&space);
                            }
                        });
                    }
                }
            }
            "notnow" => d.device_not_now(rest),
            "back" => d.give_back(rest),
            "choose" => {
                self.screen("devices", "");
                return true;
            }
            "close" => self.state.lock().unwrap().device = None,
            _ => {}
        }
        false
    }

    /// Does what a press on a row does, and returns whether the panel closes.
    ///
    /// A Space that is not open is started. An open one is shown in SealedOff's window; but behind
    /// *More*, with Advanced on, its row opens or closes in place.
    fn go(self: &Arc<Self>, id: &str) -> bool {
        let rest = self.state.lock().unwrap().more;
        if rest && ADVANCED.load(Ordering::SeqCst) && self.is_open(id) {
            let mut s = self.state.lock().unwrap();
            s.open = (s.open.as_deref() != Some(id)).then(|| id.to_string());
            return false;
        }
        if id != THROWAWAYS && !self.is_open(id) {
            self.clone().act(id.to_string());
            return false;
        }
        self.show_in_window(id)
    }

    /// Shows *What's running* in SealedOff's window, with Space `id` in view and its details open.
    /// The way to stop the Space is there. For throwaways only the page is shown, because the panel
    /// does not tell them apart.
    fn show_in_window(&self, id: &str) -> bool {
        self.screen("running", if id == THROWAWAYS { "" } else { id });
        true
    }

    /// Starts Space `id`, as the Start button in SealedOff's window does. If the Space is open by
    /// now, nothing happens.
    fn act(self: Arc<Self>, id: String) {
        self.state.lock().unwrap().notes.remove(&id);
        crate::shell::spawn(async move {
            let h = self.handle;
            let app = h.state();
            let out = if self.is_open(&id) {
                return;
            } else if self.not_ready(&id).await {
                // A Space whose first build is not finished is shown in SealedOff's window, which
                // shows how far it is. It opens once it is ready.
                self.app().desktop.close_panel();
                return self.screen("start", &id);
            } else {
                crate::engine::start(app, id.clone()).await
            };
            if let Err(e) = out {
                self.went_wrong(&id, &e);
            }
        });
    }

    /// Notes under its row that Space `id`, which was to be opened for a device, did not open. If
    /// the row already says why, that stays.
    fn not_opened(&self, id: &str) {
        sealedoff_devlog::event!(Info, "devices", "-", "{id} did not open");
        if self.state.lock().unwrap().notes.contains_key(id) {
            return;
        }
        let name = {
            let app = self.app();
            let m = app.desktop.engine.lock().unwrap();
            m.space(id).map(|r| r.name.clone()).unwrap_or_default()
        };
        self.went_wrong(id, &keyed("error.notRunning", "", &name));
    }

    /// Returns whether Space `id` can't be opened yet because its first build, or its macOS, is not
    /// finished.
    async fn not_ready(self: &Arc<Self>, id: &str) -> bool {
        let (me, id) = (self.clone(), id.to_string());
        crate::shell::spawn_blocking(move || {
            let app = me.app();
            let o = spaces::overview_now(app, &app.desktop.engine.lock().unwrap());
            o.spaces
                .iter()
                .find(|s| s.id == id)
                .is_some_and(|s| spaces::not_ready(&o, s))
        })
        .await
        .unwrap_or(false)
    }

    /// Tells the user why a press on Space `id` did not work.
    ///
    /// What needs a password or a choice goes on in SealedOff's window. Anything else is one line
    /// under the row for a few seconds. Nothing is shown if the Space is only busy already.
    fn went_wrong(&self, id: &str, e: &Refused) {
        if *e == Refused::Busy {
            return;
        }
        if e.asks_on_the_screen() {
            self.app().desktop.close_panel();
            return self.screen("start", id);
        }
        if e.key().is_empty() {
            sealedoff_devlog::event!(Error, "space", id, "{e}");
        }
        let says = (e.said(&self.words), Instant::now() + NOTE_STAYS);
        self.state.lock().unwrap().notes.insert(id.into(), says);
    }

    /// Stops every Space, after ending every assistant's connection.
    fn stop_all(self: Arc<Self>) {
        crate::control::end_all();
        crate::shell::spawn(async move {
            let h = self.handle;
            let Err(e) = crate::engine::stop_all(h.state()).await else {
                return;
            };
            eprintln!("SealedOff: stop all: {}", e.for_log());
            // The reason is shown under each Space that is still open.
            let me = self.clone();
            let _ = crate::shell::spawn_blocking(move || {
                let app = me.app();
                let open = app.desktop.engine.lock().unwrap().running_ids();
                for id in open {
                    let throwaway = app.desktop.engine.lock().unwrap().is_throwaway(&id);
                    me.went_wrong(if throwaway { THROWAWAYS } else { &id }, &e);
                }
            })
            .await;
        });
    }
}
