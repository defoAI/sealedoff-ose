// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs the menu bar panel and its icon, and brings text copied in a Space to the Mac's clipboard
//! (PO-10).
//!
//! Text from a Space must not simply appear on the Mac's clipboard, where every app can read it. So
//! when the user goes from a Space to a Mac app, the text is offered, and it is cleared from the
//! clipboard again after a time. The engine decides whether text may go and how long it stays. This
//! file shows the offer, writes the text and clears it. The question before a paste into another
//! Space (PO-1) and the one about the microphone appear in the same panel.
//!
//! How it works:
//! 1. One thread ([`Thread`]) owns what is on the screen. Everything else only sends it an event
//!    ([`Ev`]), so a click never waits here, and nobody waits for the main thread while holding the
//!    engine's lock.
//! 2. The thread handles an event, and then brings the panel, the clipboard and the icon up to date
//!    ([`Thread::refresh`]). While something is shown or on the clipboard it also does so several
//!    times a second.
//! 3. When the Mac locks, [`Desktop::off_the_mac`] clears the text at once, without waiting for the
//!    thread.
//!
//! Where it fits:
//! - `lib.rs` starts the thread. `paste.rs` sends the questions about a paste, `events.rs` and
//!   `paste.rs` the news of a copy, `listening.rs` that of the microphone.
//! - The panel is drawn by `crates/platform-macos/src/tomac.rs`; the app adds its other sections
//!   through [`Sections`].
//! - The rules are in `crates/engine/src/to_mac.rs`.

use crate::{Desktop, Frame, SpaceView, Strings, TEXT_TYPES};
use sealedoff_engine::crossings::Text;
use sealedoff_engine::to_mac::{ends_in_a_break, shown_whole, Now, Offer, Went};
use sealedoff_platform_macos::tomac::{self, Card, Kind, Panel, Press, Written};
use sealedoff_platform_macos::{apps as windowhost, windowhost::Look};
use sealedoff_policy::Endpoint;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How often the thread looks for changes while something is shown or on the Mac's clipboard.
const LOOK_EVERY: Duration = Duration::from_millis(200);
/// A click on the icon is also a click outside the panel, which closes it. So a click on the icon
/// this soon after the panel closed was meant to close it, and does not open it again.
const JUST_CLOSED: Duration = Duration::from_millis(400);
/// When the user copies in a Space and goes to a Mac app at once, the text may arrive after that.
/// It still counts for that change of app if it arrives within this time.
const LATE_COPY: Duration = Duration::from_secs(5);
/// How often the other sections of the open panel are read again. The monitor, which they show,
/// measures as often.
const READ_AGAIN: Duration = Duration::from_secs(1);
/// How long the open panel waits for the engine's lock before it goes on without it.
const ENGINE_WAIT: Duration = Duration::from_millis(100);
/// For this long after a press that starts or stops a Space, a window of SealedOff's that comes to
/// the front does not close the panel, since the press may be the reason for it.
const PRESS_ACTS: Duration = Duration::from_secs(20);
/// How long the line that a Space wants the microphone stays. After that only the icon shows it.
const WANTS_STAYS: Duration = Duration::from_secs(10);
/// Under a text with more characters than this, the panel says how long it is.
const LONG_TEXT: usize = 120;

/// How the menu bar icon looks. The states differ in shape, not only in colour. Each has the name
/// of the Space it is about.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Icon {
    #[default]
    Plain,
    /// A dot: something was copied in this Space, and is not on the Mac's clipboard.
    Copied(String),
    /// Filled: text from this Space is on the Mac's clipboard.
    OnMac(String),
    /// An app in this Space wants the microphone.
    Asks(String),
    /// This Space listens to the microphone. This goes before every other state.
    Listens(String),
}

/// What the thread is told.
pub(crate) enum Ev {
    /// Another app came to the front. `from` and `to` are the process ids of the app before and the
    /// app now.
    Front {
        from: i32,
        to: i32,
    },
    /// A button of the card with this number was pressed, or the card was closed.
    Pressed(Press, u64),
    /// The text of a copy arrived, or something was copied whose text the host does not take.
    Held,
    /// The menu bar icon was clicked.
    Clicked,
    /// A button in one of the panel's other sections was pressed: its key, and the card's number.
    More(String, u64),
    /// The panel should close, unless it shows a question.
    Shut,
    /// The Space that asks for the microphone, or the one that hears it, changed.
    Hearing,
    /// The panel should open, since the user pressed a button on a window that leads to it.
    Panel,
    Ask(Question),
    /// The Mac locks, sleeps or changes user, or SealedOff stops all Spaces.
    Away,
}

/// A paste from one Space into another that the user has to confirm. `seq` is the number of the
/// copy, `window` the one the user pressed ⌘V in, and `title` and `body` are the words of the
/// question.
pub(crate) struct Question {
    pub seq: u64,
    pub from: Endpoint,
    pub into: Endpoint,
    pub window: u32,
    pub text: Text,
    pub title: String,
    pub body: String,
}

/// Called with the new look whenever the menu bar icon changes.
type IconHook = Box<dyn Fn(&Icon) + Send>;

/// The sections of the panel beside the clipboard's card. The app provides them, since they are
/// about its monitor, its jobs and its settings.
pub trait Sections: Send + Sync {
    /// Returns what the sections show now. `opened` means that the user has just opened the panel,
    /// so nothing in it is half done.
    fn now(&self, opened: bool) -> Panel;
    /// Carries out a press on button `key`. Must return at once. Returns whether the panel closes.
    fn pressed(&self, key: &str) -> bool;
}

/// The way to the thread, and what other threads may read of its state.
pub(crate) struct ToMac {
    /// Sends an event to the thread.
    tx: Sender<Ev>,
    /// The receiving end of `tx`, until the thread takes it.
    rx: Mutex<Option<Receiver<Ev>>>,
    /// The text that SealedOff has put on the Mac's clipboard.
    written: Mutex<Option<Written>>,
    /// The mark of the text that was put there last, known before it is there.
    mark: AtomicU64,
    /// The setting *Hide details*: no line appears by itself, and the panel first shows dots
    /// instead of the text.
    quiet: AtomicBool,
    /// Whether the clipboard's card has something to show.
    has_card: AtomicBool,
    /// How the icon looks now, and what is called when that changes.
    icon: Mutex<Icon>,
    on_icon: Mutex<Option<IconHook>>,
    /// The panel's other sections, once the app has set them.
    sections: Mutex<Option<Arc<dyn Sections>>>,
}

impl Default for ToMac {
    fn default() -> Self {
        let (tx, rx) = channel();
        ToMac {
            tx,
            rx: Mutex::new(Some(rx)),
            written: Mutex::default(),
            mark: AtomicU64::new(0),
            quiet: AtomicBool::new(false),
            has_card: AtomicBool::new(false),
            icon: Mutex::default(),
            on_icon: Mutex::default(),
            sections: Mutex::default(),
        }
    }
}

impl ToMac {
    /// Sends the thread an event.
    pub(crate) fn tell(&self, ev: Ev) {
        let _ = self.tx.send(ev);
    }

    /// Does what a press on button `key` of the panel's other sections does.
    pub(crate) fn press(&self, key: &str) {
        let s = self.sections.lock().unwrap().clone();
        if let Some(s) = s {
            s.pressed(key);
        }
    }
}

/// What is on the screen now.
enum Open {
    /// One line that says that something was copied in a Space.
    Line,
    /// The offer to put copy `seq` on the Mac's clipboard. `stale` means that the card says already
    /// that there is a newer copy.
    Offer {
        seq: u64,
        stale: bool,
    },
    /// The card about text that is on the Mac's clipboard, with the seconds that are left.
    OnMac {
        left: u64,
    },
    Said(Said),
    Question(Question),
    /// One line that says that an app in a Space wants the microphone: the number of the question,
    /// and until when the line stays.
    Wants(u64, Instant),
}

/// What a card with nothing to answer is about.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Said {
    /// Nothing was copied in a Space. Only the panel's other sections show.
    Nothing,
    /// The copy in this Space may not go to the Mac.
    Blocked(Endpoint),
    /// The text of this copy is too long.
    TooLong(u64),
}

impl Said {
    /// Returns the card for the state `now`, or `None` if that state needs a card with buttons.
    fn of(now: &Now) -> Option<Said> {
        match now {
            Now::Nothing => Some(Said::Nothing),
            Now::Blocked { from } => Some(Said::Blocked(from.clone())),
            Now::Offer(o) if o.text.is_none() => Some(Said::TooLong(o.seq)),
            _ => None,
        }
    }
}

/// The state of the thread that owns the panel.
struct Thread {
    d: Arc<Desktop>,
    /// The number of the card on the screen, and what it is.
    open: Option<(u64, Open)>,
    /// The number of the next card.
    next: u64,
    /// When the user last closed the panel.
    closed: Option<Instant>,
    /// When the user last went from a Space to a Mac app. `None` once the user is back.
    left: Option<Instant>,
    /// Whether the user opened the panel that is shown next, and it isn't only a change in an open
    /// one.
    opened: bool,
    /// The number of the microphone question for which the panel opened by itself. Such a panel
    /// does not take the keyboard, and closes with the question.
    by_itself: Option<u64>,
    /// The number of the microphone question that was shown last, so that each is shown once.
    announced: u64,
    /// The number of the microphone question in the open panel. If the user closes the panel, that
    /// means *Not now*.
    asked: Option<u64>,
    /// When the other sections were last read.
    read: Option<Instant>,
    /// When the user last pressed a button that starts or stops a Space.
    acted: Option<Instant>,
}

impl Desktop {
    /// Starts the thread. Only the first call does anything.
    ///
    /// If SealedOff ended last time without clearing its text from the Mac's clipboard, that is
    /// done first.
    pub(crate) fn start_to_mac(self: &Arc<Self>) {
        let Some(rx) = self.to_mac.rx.lock().unwrap().take() else {
            return;
        };
        if tomac::clear_left() {
            *self.mac_seen.lock().unwrap() = windowhost::pasteboard_count();
            sealedoff_devlog::event!(
                Info,
                "clipboard",
                "-",
                "a Space's text left on the Mac's clipboard was cleared"
            );
        }
        let (a, b) = (self.to_mac.tx.clone(), self.to_mac.tx.clone());
        tomac::listen(
            move |press, card| {
                let _ = a.send(Ev::Pressed(press, card));
            },
            move |from, to| {
                let _ = b.send(Ev::Front { from, to });
            },
        );
        let more = self.to_mac.tx.clone();
        tomac::listen_more(move |key, card| {
            let _ = more.send(Ev::More(key.into(), card));
        });
        let mut t = Thread::new(self.clone());
        std::thread::spawn(move || t.run(rx));
    }

    /// Turns the setting *Hide details* on or off.
    pub fn hide_details(&self, on: bool) {
        self.to_mac.quiet.store(on, Ordering::SeqCst);
    }

    /// Closes the panel, because what the user began there goes on in the app's window. A question
    /// stays open.
    pub fn close_panel(&self) {
        self.to_mac.tell(Ev::Shut);
    }

    /// Sets the panel's other sections. Without them the panel shows only the clipboard's card.
    pub fn set_sections(&self, s: Arc<dyn Sections>) {
        *self.to_mac.sections.lock().unwrap() = Some(s);
    }

    /// Returns how long it takes to read the panel's other sections once, for the tests that click
    /// through the app.
    #[cfg(feature = "self-test")]
    pub fn test_sections_cost(&self) -> Option<Duration> {
        let s = self.to_mac.sections.lock().unwrap().clone()?;
        let at = Instant::now();
        s.now(false);
        Some(at.elapsed())
    }

    /// Calls `f` with the icon's look now, and again whenever it changes.
    pub fn on_icon(&self, f: impl Fn(&Icon) + Send + 'static) {
        f(&self.to_mac.icon.lock().unwrap());
        *self.to_mac.on_icon.lock().unwrap() = Some(Box::new(f));
    }

    /// Returns how the menu bar icon looks now.
    pub fn icon(&self) -> Icon {
        self.to_mac.icon.lock().unwrap().clone()
    }

    /// Tells the thread that the menu bar icon was clicked. Returns false if there is no panel to
    /// show.
    pub fn icon_clicked(&self) -> bool {
        let answers = self.to_mac.has_card.load(Ordering::SeqCst)
            || self.to_mac.sections.lock().unwrap().is_some();
        if answers {
            self.to_mac.tell(Ev::Clicked);
        }
        answers
    }

    /// Acts as if the user went from a Space to a Mac app, for self-tests.
    #[cfg(feature = "self-test")]
    pub fn test_go_to_mac(&self) {
        let ours = std::process::id() as i32;
        self.to_mac.tell(Ev::Front { from: ours, to: -1 });
    }

    /// Acts as if the user came back to a Space, for self-tests.
    #[cfg(feature = "self-test")]
    pub fn test_come_back(&self) {
        let ours = std::process::id() as i32;
        self.to_mac.tell(Ev::Front { from: -1, to: ours });
    }

    /// Clears SealedOff's text from the Mac's clipboard, because the Mac locks, sleeps or changes
    /// user, or SealedOff quits. The text is gone when this returns. The microphone is closed too.
    pub fn off_the_mac(&self) {
        // Nobody is present to answer a question, and the Space that asked may be closing.
        windowhost::end_questions();
        self.hush();
        {
            let mut eng = self.engine.lock().unwrap();
            eng.mac_clear();
            eng.mac_locked();
        }
        self.take_off();
        self.hearing_changed();
        self.to_mac.tell(Ev::Away);
    }

    /// Clears SealedOff's text from the Mac's clipboard, if it is still the latest content. The
    /// caller must not hold the engine's lock.
    fn take_off(&self) {
        if let Some(w) = self.to_mac.written.lock().unwrap().take() {
            if let Some(count) = w.clear() {
                // Clearing changes the clipboard too, but must not count as something the user
                // copied.
                *self.mac_seen.lock().unwrap() = count;
            }
        }
    }

    /// Tells the engine if something was copied on the Mac since the last look, which is then newer
    /// than any Space's copy. Text that SealedOff put there itself does not count.
    pub(crate) fn note_mac_copy(&self, eng: &mut sealedoff_engine::SpaceManager) {
        let count = windowhost::pasteboard_count();
        if std::mem::replace(&mut *self.mac_seen.lock().unwrap(), count) == count {
            return;
        }
        // The count alone can't tell. It may be one from before our own text was put there, because
        // it is read without waiting for another thread, and our text is there a moment before its
        // count is noted.
        let ours = || {
            tomac::has_mark(self.to_mac.mark.load(Ordering::SeqCst))
                || (*self.to_mac.written.lock().unwrap()).is_some_and(|w| w.is_there())
                // Our next text can arrive between these two looks. The first then saw the old text and
                // the second the new one, so the mark is looked for once more.
                || tomac::has_mark(self.to_mac.mark.load(Ordering::SeqCst))
        };
        if tomac::has_text() && !ours() {
            eng.clipboard_offer(Endpoint::Mac, vec![TEXT_TYPES[0].to_string()]);
        }
    }

    /// Puts the text of copy `seq` on the Mac's clipboard, and records that. `asked` means that the
    /// user said yes to it. Returns whether the text is there.
    fn put_on_mac(&self, seq: u64, text: &[u8], asked: bool) -> bool {
        let mark = (u64::from(crate::clipboard::random_u32()) << 32)
            | u64::from(crate::clipboard::random_u32());
        self.to_mac.mark.store(mark, Ordering::SeqCst);
        let Some(w) = tomac::put(text, mark) else {
            return false;
        };
        *self.mac_seen.lock().unwrap() = w.count;
        *self.to_mac.written.lock().unwrap() = Some(w);
        let given = self
            .engine
            .lock()
            .unwrap()
            .mac_given(seq, w.count, asked, Instant::now());
        if let Err(e) = given {
            sealedoff_devlog::event!(
                Error,
                "clipboard",
                "-",
                "a copy to the Mac is not in Activity: {e}"
            );
        }
        true
    }

    fn look_of(&self, e: &Endpoint) -> Look<'static> {
        let frame = match e {
            Endpoint::Mac => None,
            Endpoint::Space(id) => self.engine.lock().unwrap().space(id).map(Frame::of),
        };
        frame.map_or(
            Look {
                light: [0x3a, 0x3a, 0x3c],
                dark: [0xd1, 0xd1, 0xd6],
                symbol: "laptopcomputer",
                forgets: false,
            },
            |f| f.look(),
        )
    }
}

/// Returns the note under the text in the panel, about what the user may not notice: how many
/// `lines` it has if not all are in view, how long it is, and that it ends in a line break. For a
/// secret the length is left out.
fn under(strings: &Strings, text: &str, lines: Option<u64>, secret: bool) -> String {
    let chars = sealedoff_protocol::seen(text);
    [
        lines.map(|l| strings.plural("toMac.lines", l, &[])),
        (chars > LONG_TEXT && !secret).then(|| strings.plural("toMac.count", chars as u64, &[])),
        ends_in_a_break(text).then(|| strings.t("toMac.ends", &[])),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" · ")
}

impl Thread {
    fn new(d: Arc<Desktop>) -> Self {
        Thread {
            d,
            open: None,
            next: 1,
            closed: None,
            left: None,
            opened: false,
            by_itself: None,
            announced: 0,
            asked: None,
            read: None,
            acted: None,
        }
    }

    /// Handles events until the program ends, and keeps the screen up to date.
    fn run(&mut self, rx: Receiver<Ev>) {
        loop {
            // With nothing on the screen or the clipboard, the thread sleeps until something
            // happens.
            let ev = if self.busy() {
                rx.recv_timeout(LOOK_EVERY)
            } else {
                rx.recv().map_err(|_| RecvTimeoutError::Disconnected)
            };
            match ev {
                Ok(ev) => self.on(ev),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            self.refresh();
        }
    }

    /// Returns whether something is on the screen or the clipboard that can change with time.
    fn busy(&self) -> bool {
        self.open.is_some()
            || self.d.to_mac.written.lock().unwrap().is_some()
            || self.d.to_mac.has_card.load(Ordering::SeqCst)
    }

    /// Returns the text for `key` in SealedOff's language.
    fn t(&self, key: &str, with: &[(&str, &str)]) -> String {
        self.d.strings.t(key, with)
    }

    /// Handles one event.
    fn on(&mut self, ev: Ev) {
        match ev {
            Ev::Front { from, to } => {
                if windowhost::is_ours(to) {
                    self.left = None;
                    // The user is back in a Space or in SealedOff. The offer is over for now, but
                    // does not count as ignored.
                    match self.open {
                        Some((_, Open::Line)) => {
                            self.d.engine.lock().unwrap().mac_line_gone();
                            self.close();
                        }
                        Some((_, Open::Offer { .. } | Open::OnMac { .. } | Open::Said(_)))
                            if self.acted.is_none_or(|at| at.elapsed() > PRESS_ACTS) =>
                        {
                            sealedoff_devlog::event!(
                                Info,
                                "panel",
                                "-",
                                "closed: a window of SealedOff's came to the front"
                            );
                            self.close()
                        }
                        _ => {}
                    }
                } else if windowhost::is_ours(from) {
                    // The user went from a Space to a Mac app.
                    self.left = Some(Instant::now());
                    self.went();
                }
            }
            // After ⌘C and a quick change to a Mac app, the text arrives when that app is in front
            // already.
            Ev::Held => {
                if self.left.is_some_and(|at| at.elapsed() < LATE_COPY) {
                    self.went();
                }
            }
            Ev::Clicked => self.clicked(),
            Ev::Hearing => self.hearing(),
            Ev::Panel => match self.open {
                Some((_, Open::Question(_))) => self.read = None,
                _ => {
                    self.close();
                    self.opened = true;
                    self.panel(false);
                }
            },
            Ev::More(key, id) => {
                if self.open.as_ref().is_some_and(|(open, _)| *open == id) {
                    self.more_pressed(&key);
                }
            }
            Ev::Shut => {
                if !matches!(self.open, Some((_, Open::Question(_)))) {
                    sealedoff_devlog::event!(Info, "panel", "-", "closed: asked to by the app");
                    self.close();
                }
            }
            Ev::Ask(q) => self.ask(q),
            Ev::Away => {
                // The user is no longer at a Mac app, so the text of a copy that arrives late is
                // not offered.
                self.left = None;
                // `off_the_mac` has cleared the clipboard already. It is cleared again, in case
                // this thread was just putting a text there.
                self.d.engine.lock().unwrap().mac_clear();
                self.d.take_off();
                (self.by_itself, self.asked) = (None, None);
                match self.open.take() {
                    Some((id, Open::Question(q))) => {
                        tomac::close(id);
                        self.answer(q, false);
                    }
                    Some((id, _)) => tomac::close(id),
                    None => {}
                }
            }
            Ev::Pressed(press, id) => {
                if self.open.as_ref().is_some_and(|(open, _)| *open == id) {
                    self.pressed(press, id);
                }
            }
        }
    }

    /// Closes whatever is on the screen.
    fn close(&mut self) {
        (self.by_itself, self.asked) = (None, None);
        if let Some((id, _)) = self.open.take() {
            tomac::close(id);
        }
    }

    /// Brings the question about the microphone up to date.
    ///
    /// A new question is shown in the panel if the user is working in that Space, and otherwise as
    /// one line. What was opened for a question closes when the question is over.
    fn hearing(&mut self) {
        self.read = None;
        let asks = self.d.hearing.shown.lock().unwrap().asks.clone();
        let number = asks.as_ref().map(|q| q.number);
        // Close what belongs to a question that is over.
        match self.open {
            Some((_, Open::Wants(n, _))) if number != Some(n) => self.close(),
            Some(_) if self.by_itself.is_some_and(|n| number != Some(n)) => {
                sealedoff_devlog::event!(
                    Info,
                    "panel",
                    "-",
                    "closed: the microphone question it opened for is over"
                );
                self.close()
            }
            _ => {}
        }
        // Show a new question, once.
        let Some(q) = asks.filter(|q| q.number != self.announced) else {
            return;
        };
        self.announced = q.number;
        let v = self.d.space(&q.space);
        // Close a line that is on the screen. A panel that is open stays, and shows the question in
        // its own section.
        match self.open {
            Some((_, Open::Line | Open::Wants(..))) | None => self.close(),
            _ => return,
        }
        if v.is_some_and(|v| v.has_keyboard()) {
            self.opened = true;
            self.by_itself = Some(q.number);
            return self.panel(false);
        }
        let of = Endpoint::Space(q.space);
        let title = self.t("mic.wants", &[("name", &self.d.name_of(&of))]);
        let show = self.t("toMac.show", &[]);
        let card = self.card(&of, &title);
        self.show(
            Open::Wants(q.number, Instant::now() + WANTS_STAYS),
            Card { yes: &show, ..card },
        );
    }

    /// Does what is due when the user goes from a Space to a Mac app: puts the text on the
    /// clipboard, shows a line that offers it, or nothing, as the engine says.
    fn went(&mut self) {
        let quiet = self.d.to_mac.quiet.load(Ordering::SeqCst);
        let went = {
            let mut eng = self.d.engine.lock().unwrap();
            self.d.note_mac_copy(&mut eng);
            // A line must not cover a panel that is open.
            eng.went_to_mac(Instant::now(), quiet || self.open.is_some())
        };
        match went {
            Went::Nothing => {}
            Went::Put { seq, text } => {
                self.d.put_on_mac(seq, &text, false);
            }
            Went::Line { from } => {
                let title = self.t("toMac.copied", &[("name", &self.d.name_of(&from))]);
                let card = self.card(&from, &title);
                let show = self.t("toMac.show", &[]);
                self.show(Open::Line, Card { yes: &show, ..card });
            }
        }
    }

    /// Returns a card about `from` with `title`, on which everything else is empty.
    fn card<'a>(&self, from: &Endpoint, title: &'a str) -> Card<'a> {
        Card {
            id: 0,
            kind: Kind::Line,
            look: self.d.look_of(from),
            title,
            text: None,
            count: "",
            hidden: false,
            body: "",
            yes: "",
            no: "",
            show: "",
            hide: "",
            hidden_label: "",
            spoken: title,
            at_mouse: false,
            quiet: false,
            bare: false,
            more: None,
        }
    }

    /// Returns the panel's other sections, if the app has set them.
    fn sections(&self) -> Option<Arc<dyn Sections>> {
        self.d.to_mac.sections.lock().unwrap().clone()
    }

    /// Carries out a press on button `key` in the panel's other sections.
    fn more_pressed(&mut self, key: &str) {
        let Some(s) = self.sections() else { return };
        if key.starts_with("act:") || key == "stop-all" {
            self.acted = Some(Instant::now());
        }
        if s.pressed(key) {
            // The panel closes. As with a click elsewhere, a question in it is answered with no.
            if let Some((id, open)) = self.open.take() {
                tomac::close(id);
                if let Open::Question(q) = open {
                    self.answer(q, false);
                }
            }
        }
        self.read = None;
    }

    /// Puts `card` on the screen in place of what is there, with the panel's other sections around
    /// it unless it is a line.
    fn show(&mut self, open: Open, card: Card) {
        let id = self.next;
        self.next += 1;
        self.open = Some((id, open));
        let opened = std::mem::take(&mut self.opened);
        let more = match card.kind {
            Kind::Line => None,
            _ => self.sections().map(|s| s.now(opened)),
        };
        if opened {
            self.acted = None;
        }
        self.read = Some(Instant::now());
        self.asked = more.as_ref().and_then(|m| m.microphone.asks);
        tomac::show(&Card {
            id,
            more: more.as_ref(),
            quiet: self.by_itself.is_some(),
            ..card
        });
    }

    /// Shows a question about `text`. `words` are the title, the body, and the buttons for yes and
    /// no. A secret text is shown as dots first.
    #[allow(clippy::too_many_arguments)] // each is a part of what is shown
    fn question(
        &mut self,
        open: Open,
        from: &Endpoint,
        words: [&str; 4],
        text: &[u8],
        secret: bool,
        at_mouse: bool,
    ) {
        let [title, body, yes, no] = words;
        let raw = String::from_utf8_lossy(text);
        let text = zeroize::Zeroizing::new(shown_whole(&raw));
        let count = under(&self.d.strings, &raw, tomac::lines_past_view(&text), secret);
        let [show, hide, label] =
            ["toMac.show", "toMac.hide", "toMac.hiddenLabel"].map(|k| self.t(k, &[]));
        let card = self.card(from, title);
        self.show(
            open,
            Card {
                kind: Kind::Question,
                text: Some(&text),
                count: &count,
                hidden: secret || self.d.to_mac.quiet.load(Ordering::SeqCst),
                body,
                yes,
                no,
                show: &show,
                hide: &hide,
                hidden_label: &label,
                at_mouse,
                ..card
            },
        );
    }

    /// Opens the panel after a click on the menu bar icon, or closes it. A question about a paste
    /// stays.
    fn clicked(&mut self) {
        match self.open {
            Some((_, Open::Line | Open::Wants(..))) | None => {}
            Some((_, Open::Question(_))) => return,
            Some(_) => return self.close(),
        }
        if self.closed.is_some_and(|at| at.elapsed() < JUST_CLOSED) {
            return;
        }
        self.opened = true;
        self.panel(true);
    }

    /// Shows the panel again, because what its card was about has changed. If there are no other
    /// sections, nothing is left to show and it closes.
    fn anew(&mut self) {
        if self.sections().is_some() {
            self.panel(false);
        } else {
            self.close();
        }
    }

    /// Shows the panel with the card that fits the state of the clipboard now. `at_mouse` puts it
    /// at the mouse, for a click on the icon.
    fn panel(&mut self, at_mouse: bool) {
        let now = {
            let mut eng = self.d.engine.lock().unwrap();
            eng.mac_opened();
            eng.mac_now(Instant::now())
        };
        // A panel that is on the screen is replaced in the same place.
        let was = self.open.take();
        match now {
            Now::Nothing if self.sections().is_some() => {
                // Nothing is copied, so the panel shows only its other sections.
                let title = self.t("panel.name", &[]);
                let card = self.card(&Endpoint::Mac, &title);
                self.show(
                    Open::Said(Said::Nothing),
                    Card {
                        kind: Kind::Said,
                        bare: true,
                        at_mouse,
                        ..card
                    },
                );
            }
            Now::Nothing => {
                if let Some((id, _)) = was {
                    tomac::close(id);
                }
            }
            Now::Offer(o) => self.offer(o, at_mouse),
            Now::Blocked { from } => {
                let title = self.t("toMac.blocked", &[("name", &self.d.name_of(&from))]);
                let card = self.card(&from, &title);
                self.show(
                    Open::Said(Said::Blocked(from)),
                    Card {
                        kind: Kind::Said,
                        at_mouse,
                        ..card
                    },
                );
            }
            Now::OnMac { from, left } => {
                let title = self.t("toMac.on", &[]);
                let left = left.as_secs_f64().ceil() as u64;
                let body = self.on_body(&from, left);
                let clear = self.t("toMac.clear", &[]);
                let card = self.card(&from, &title);
                self.show(
                    Open::OnMac { left },
                    Card {
                        kind: Kind::Said,
                        body: &body,
                        yes: &clear,
                        at_mouse,
                        ..card
                    },
                );
            }
        }
    }

    /// Returns the text that says that something from `from` is on the Mac's clipboard for `left`
    /// more seconds.
    fn on_body(&self, from: &Endpoint, left: u64) -> String {
        let name = self.d.name_of(from);
        let words = &self.d.strings;
        words.plural("toMac.onLine", left, &[("name", &name)])
    }

    /// Shows the offer to put a Space's text on the Mac's clipboard, or a card that says that the
    /// text is too long.
    fn offer(&mut self, o: Offer, at_mouse: bool) {
        let name = self.d.name_of(&o.from);
        let title = self.t("toMac.copied", &[("name", &name)]);
        let Some(text) = &o.text else {
            let body = self.t("toMac.tooLong", &[]);
            let card = self.card(&o.from, &title);
            return self.show(
                Open::Said(Said::TooLong(o.seq)),
                Card {
                    kind: Kind::Said,
                    body: &body,
                    at_mouse,
                    ..card
                },
            );
        };
        let secs = o.stays.as_secs();
        let mut body = self.d.strings.plural("toMac.warn", secs, &[]);
        if o.for_good {
            body = format!("{body}\n\n{}", self.t("toMac.forGood", &[("name", &name)]));
        }
        let (yes, no) = (
            self.t("toMac.use", &[]),
            self.t("toMac.keep", &[("name", &name)]),
        );
        let open = Open::Offer {
            seq: o.seq,
            stale: false,
        };
        self.question(
            open,
            &o.from,
            [&title, &body, &yes, &no],
            text,
            o.secret,
            at_mouse,
        );
    }

    /// Shows the question before a paste into another Space.
    fn ask(&mut self, q: Question) {
        // There is only one panel. If it shows something else that matters, the question is not
        // shown, and the paste does not happen.
        if self
            .open
            .as_ref()
            .is_some_and(|(_, o)| !matches!(o, Open::Line | Open::Said(Said::Nothing)))
        {
            return self.answer(q, false);
        }
        self.close();
        self.opened = true;
        let secret = self.d.engine.lock().unwrap().copy_is_secret(q.seq);
        let (yes, no) = (self.t("paste.once", &[]), self.t("paste.dont", &[]));
        let (title, body, from, text) = (
            q.title.clone(),
            q.body.clone(),
            q.from.clone(),
            q.text.clone(),
        );
        self.question(
            Open::Question(q),
            &from,
            [&title, &body, &yes, &no],
            &text,
            secret,
            false,
        );
    }

    /// Carries out the user's answer about a paste into another Space.
    ///
    /// The engine has the last word: a yes counts for nothing if there is a newer copy, or if the
    /// Space or the window is gone.
    fn answer(&self, q: Question, yes: bool) {
        let v = self
            .d
            .shown_window(q.window)
            .filter(|v| matches!(&q.into, Endpoint::Space(id) if *id == v.id));
        let yes = yes && v.is_some();
        let go = self
            .d
            .engine
            .lock()
            .unwrap()
            .paste_answer(q.seq, &q.into, yes)
            .unwrap_or(false);
        if let (true, Some(v)) = (go, v) {
            Desktop::deliver(&v, q.window, &q.text);
            sealedoff_devlog::event!(Info, "paste", &v.id, "pasted once: {} bytes", q.text.len());
        }
    }

    /// Handles a press on card `id`, which is the one on the screen, or its closing.
    fn pressed(&mut self, press: Press, id: u64) {
        let Some((_, open)) = self.open.take() else {
            return;
        };
        match (press, open) {
            (Press::Closed, open) => {
                sealedoff_devlog::event!(
                    Info,
                    "panel",
                    "-",
                    "closed: a click outside it, Escape, or the icon"
                );
                self.closed = Some(Instant::now());
                self.by_itself = None;
                if let Some(n) = self.asked.take() {
                    self.d.microphone_not_now(n);
                }
                if let Open::Question(q) = open {
                    self.answer(q, false);
                }
            }
            (Press::Open, Open::Line | Open::Wants(..)) => {
                tomac::close(id);
                self.opened = true;
                self.panel(false);
            }
            (Press::Yes, Open::Offer { seq, stale }) => {
                let text = self.d.engine.lock().unwrap().mac_yes(seq, Instant::now());
                match text {
                    Some(t) if self.d.put_on_mac(seq, &t, true) => tomac::close(id),
                    Some(_) => {
                        let failed = self.t("toMac.failed", &[]);
                        tomac::say(id, None, Some((&failed, "")), true);
                        self.open = Some((id, Open::Offer { seq, stale }));
                    }
                    // This is no longer the latest copy. The next refresh says so, or closes the
                    // panel.
                    None => self.open = Some((id, Open::Offer { seq, stale })),
                }
            }
            (Press::No, Open::Offer { seq, .. }) => {
                tomac::close(id);
                if let Err(e) = self.d.engine.lock().unwrap().mac_keep(seq) {
                    sealedoff_devlog::event!(
                        Error,
                        "clipboard",
                        "-",
                        "a copy kept in its Space is not in Activity: {e}"
                    );
                }
            }
            (Press::Newer, Open::Offer { .. }) => {
                tomac::close(id);
                self.panel(false);
            }
            (Press::Yes | Press::No, Open::Question(q)) => {
                tomac::close(id);
                self.answer(q, press == Press::Yes);
            }
            (Press::ClearNow, Open::OnMac { .. }) => {
                tomac::close(id);
                self.d.engine.lock().unwrap().mac_clear();
                self.d.take_off();
            }
            (_, open) => self.open = Some((id, open)),
        }
    }

    /// Returns the engine's lock, or `None` if it stays taken for longer than [`ENGINE_WAIT`].
    fn engine_soon(
        d: &Desktop,
    ) -> Option<sealedoff_devlog::LockGuard<'_, sealedoff_engine::SpaceManager>> {
        let since = Instant::now();
        loop {
            match d.engine.try_lock() {
                Ok(eng) => return Some(eng),
                Err(_) if since.elapsed() > ENGINE_WAIT => return None,
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
    }

    /// Reads the other sections of the open panel again, if it is time to.
    fn read_sections(&mut self) {
        if self.read.is_some_and(|at| at.elapsed() < READ_AGAIN) {
            return;
        }
        if let (Some((id, open)), Some(s)) = (&self.open, self.sections()) {
            if !matches!(open, Open::Line | Open::Wants(..)) {
                let now = s.now(false);
                self.asked = now.microphone.asks;
                tomac::more(*id, &now);
                self.read = Some(Instant::now());
            }
        }
    }

    /// Brings the panel, the clipboard and the icon up to date with the engine and with the time.
    fn refresh(&mut self) {
        let now = Instant::now();
        let there = (*self.d.to_mac.written.lock().unwrap()).is_some_and(|w| w.is_there());
        let (state, line, on, latest) = {
            // A Space that starts holds the engine's lock while Touch ID asks. An open panel must
            // go on showing that, so then only its sections are read. The clipboard has its turn
            // once the lock is free.
            let d = self.d.clone();
            let mut eng = match Self::engine_soon(&d) {
                Some(eng) => eng,
                None if self.open.is_some() => return self.read_sections(),
                None => d.engine.lock().unwrap(),
            };
            self.d.note_mac_copy(&mut eng);
            // SealedOff's text is not on the clipboard any more, because something else was copied
            // there.
            if !there {
                eng.mac_clear();
            }
            // The text's time may be up.
            let _ = eng.mac_due(now);
            (
                eng.mac_now(now),
                eng.mac_line_stays(now),
                eng.mac_count().is_some(),
                eng.clipboard_latest().map(|l| l.seq),
            )
        };
        if !on {
            self.d.take_off();
        }
        // What the card says may no longer be true.
        if let Some((_, Open::Said(s))) = &self.open {
            if Said::of(&state).as_ref() != Some(s) {
                self.anew();
            }
        }
        // Close what has had its time, and update the other cards.
        match &mut self.open {
            Some((_, Open::Line)) if !line => self.close(),
            Some((_, Open::Wants(_, until))) if *until < now => self.close(),
            Some((id, Open::Offer { seq, stale })) => match &state {
                Now::Offer(o) if o.seq == *seq => {}
                Now::Offer(o) => {
                    if !std::mem::replace(stale, true) {
                        let id = *id;
                        let note = self.t("toMac.newer", &[("name", &self.d.name_of(&o.from))]);
                        let show = self.t("toMac.showNewer", &[]);
                        tomac::say(id, None, Some((&note, &show)), false);
                    }
                }
                _ => self.anew(),
            },
            Some((id, Open::OnMac { left })) => match &state {
                Now::OnMac { from, left: l } => {
                    let secs = l.as_secs_f64().ceil() as u64;
                    if *left != secs {
                        *left = secs;
                        let (id, from) = (*id, from.clone());
                        tomac::say(id, Some(&self.on_body(&from, secs)), None, true);
                    }
                }
                _ => self.anew(),
            },
            Some((_, Open::Question(q)))
                if latest != Some(q.seq) || self.d.shown_window(q.window).is_none() =>
            {
                if let Some((id, Open::Question(q))) = self.open.take() {
                    tomac::close(id);
                    self.answer(q, false);
                }
            }
            _ => {}
        }
        self.read_sections();
        // Note whether the clipboard's card has anything to show, and set the icon.
        self.d
            .to_mac
            .has_card
            .store(!matches!(state, Now::Nothing), Ordering::SeqCst);
        let icon = match state {
            Now::Offer(o) => Icon::Copied(self.d.name_of(&o.from)),
            Now::OnMac { from, .. } => Icon::OnMac(self.d.name_of(&from)),
            Now::Nothing | Now::Blocked { .. } => Icon::Plain,
        };
        self.icon(icon);
    }

    /// Sets the menu bar icon. `icon` is what the clipboard asks for; a Space that listens or asks
    /// for the microphone goes before it.
    fn icon(&mut self, icon: Icon) {
        let hears = self.d.hearing.shown.lock().unwrap().clone();
        let name = |id: String| self.d.name_of(&Endpoint::Space(id));
        let icon = match (hears.listens, hears.asks) {
            (Some(id), _) => Icon::Listens(name(id)),
            (_, Some(q)) => Icon::Asks(name(q.space)),
            _ => icon,
        };
        let changed = {
            let mut i = self.d.to_mac.icon.lock().unwrap();
            let changed = *i != icon;
            *i = icon.clone();
            changed
        };
        if changed {
            if let Some(f) = self.d.to_mac.on_icon.lock().unwrap().as_ref() {
                f(&icon);
            }
        }
    }
}

impl Desktop {
    /// Returns the Space that window `window` belongs to, if that window is on the screen.
    fn shown_window(&self, window: u32) -> Option<Arc<SpaceView>> {
        let (slot, w) = crate::split(window);
        self.view(slot)
            .filter(|v| v.shown.lock().unwrap().contains(&w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sealedoff_engine::crossings::Held;
    use sealedoff_engine::{devkeys::DevKeyStore, kinds, BaseConfig, SpaceManager};
    use sealedoff_hypervisor::fake::FakeHypervisor;

    /// Held by a test that uses the clipboard: there is one for the whole process.
    static BOARD: Mutex<()> = Mutex::new(());

    /// Returns an engine with one Space, Work, whose copies go to the Mac without asking.
    fn work(dir: &std::path::Path) -> SpaceManager {
        let zeros = "\0".repeat(32 * 4096);
        let hex = sealedoff_engine::terms::sha256_hex(&zeros);
        let sha: [u8; 32] =
            std::array::from_fn(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap());
        let image = dir.join("base.img");
        std::fs::write(&image, zeros).unwrap();
        let base = BaseConfig {
            image: image.clone(),
            sha256: sha,
            kernel: "Image".into(),
            initramfs: "initramfs.cpio".into(),
            private_image: image,
            private_sha256: sha,
            trusted_image_key: None,
        };
        let keys = Box::new(DevKeyStore::open(dir).unwrap());
        let vms = Box::new(FakeHypervisor::default());
        let mut m = SpaceManager::open(dir, base, vms, keys).unwrap();
        m.set_build_room(0);
        m.create(kinds::Kind::Work, None).unwrap();
        m.always_allow(sealedoff_policy::Kind::Paste, sp("work"), Endpoint::Mac)
            .unwrap();
        m
    }

    fn sp(id: &str) -> Endpoint {
        Endpoint::Space(id.into())
    }

    /// A Space may take up to two seconds to send the text of a copy, and the Mac may have locked
    /// by then.
    #[test]
    fn a_copy_s_text_that_arrives_after_the_mac_locked_stays_off_the_mac() {
        let _board = BOARD.lock().unwrap_or_else(|e| e.into_inner());
        let id = std::process::id();
        tomac::use_test_clipboard(&format!("com.defoai.sealedoff.test.away.{id}"));
        let dir = std::env::temp_dir().join(format!("so-away-{id}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let d = Arc::new(Desktop::new(Arc::new(sealedoff_devlog::Lock::new(work(
            &dir,
        )))));
        let mut t = Thread::new(d.clone());
        let to_a_mac_app = || Ev::Front {
            from: id as i32,
            to: -1,
        };
        // Copies in Work and returns the copy's number, before its text has arrived.
        let copy = || {
            let mut eng = d.engine.lock().unwrap();
            eng.clipboard_offer(sp("work"), vec![TEXT_TYPES[0].to_string()]);
            eng.clipboard_take().unwrap().seq
        };
        let arrives = |seq| {
            let text = Held::Text(Arc::new(b"GB00 TEST".to_vec().into()));
            d.engine.lock().unwrap().clipboard_hold(seq, text);
        };

        // If the Mac did not lock in between, the text goes to the Mac even though it is late.
        let seq = copy();
        t.on(to_a_mac_app());
        assert_eq!(windowhost::pasteboard_text(), None);
        arrives(seq);
        t.on(Ev::Held);
        assert_eq!(windowhost::pasteboard_text().as_deref(), Some("GB00 TEST"));
        t.on(Ev::Away);
        assert_eq!(windowhost::pasteboard_text(), None);

        let seq = copy();
        t.on(to_a_mac_app());
        t.on(Ev::Away);
        arrives(seq);
        t.on(Ev::Held);
        assert_eq!(windowhost::pasteboard_text(), None);
        assert!(d.to_mac.written.lock().unwrap().is_none());
        // The user is back and goes to a Mac app again, which counts as a new change of app.
        t.on(to_a_mac_app());
        assert_eq!(windowhost::pasteboard_text().as_deref(), Some("GB00 TEST"));
        t.on(Ev::Away);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// SealedOff's own text is never taken for something the user copied on the Mac, however many
    /// threads use the clipboard at that moment.
    #[test]
    fn our_own_text_on_the_mac_is_never_a_copy_made_there() {
        let _board = BOARD.lock().unwrap_or_else(|e| e.into_inner());
        let id = std::process::id();
        tomac::use_test_clipboard(&format!("com.defoai.sealedoff.test.own.{id}"));
        let dir = std::env::temp_dir().join(format!("so-own-{id}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let d = Arc::new(Desktop::new(Arc::new(sealedoff_devlog::Lock::new(work(
            &dir,
        )))));
        let stop = Arc::new(AtomicBool::new(false));
        let others: Vec<_> = (0..3)
            .map(|i| {
                let (d, stop) = (d.clone(), stop.clone());
                std::thread::spawn(move || {
                    while !stop.load(Ordering::SeqCst) {
                        match i {
                            0 => d.note_mac_copy(&mut d.engine.lock().unwrap()),
                            _ => drop(tomac::has_text()),
                        }
                    }
                })
            })
            .collect();
        let (mut taken, mut gone) = (0, 0);
        for _ in 0..300 {
            let seq = {
                let mut eng = d.engine.lock().unwrap();
                eng.clipboard_offer(sp("work"), vec![TEXT_TYPES[0].to_string()]);
                let seq = eng.clipboard_take().unwrap().seq;
                let text = Held::Text(Arc::new(b"GB00 TEST".to_vec().into()));
                eng.clipboard_hold(seq, text);
                seq
            };
            assert!(d.put_on_mac(seq, b"GB00 TEST", true));
            d.note_mac_copy(&mut d.engine.lock().unwrap());
            let eng = d.engine.lock().unwrap();
            taken += eng.clipboard_latest().is_none_or(|l| l.seq != seq) as u32;
            drop(eng);
            gone += !d.to_mac.written.lock().unwrap().unwrap().is_there() as u32;
        }
        stop.store(true, Ordering::SeqCst);
        others.into_iter().for_each(|t| t.join().unwrap());
        // What the user does copy on the Mac is still seen.
        tomac::put(b"copied on the Mac", 7).unwrap();
        d.note_mac_copy(&mut d.engine.lock().unwrap());
        let latest = d
            .engine
            .lock()
            .unwrap()
            .clipboard_latest()
            .unwrap()
            .from
            .clone();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!((taken, gone, latest), (0, 0, Endpoint::Mac));
    }

    /// The panel says what the user can't see at once in the text.
    #[test]
    fn under_the_text_is_what_is_not_seen_in_it() {
        let words = Strings::load();
        let under = |text: &str, lines, secret| under(&words, text, lines, secret);
        let lines = |n| words.plural("toMac.lines", n, &[]);
        let count = |n| words.plural("toMac.count", n, &[]);
        let ends = words.t("toMac.ends", &[]);
        assert_eq!(under("GB00 1234", None, false), "");
        assert_eq!(under("ls", Some(9), false), lines(9));
        assert_eq!(under("ls\n", None, false), ends);
        let long = "9".repeat(200) + "\r\n";
        assert_eq!(
            under(&long, Some(12), false),
            format!("{} · {} · {ends}", lines(12), count(201))
        );
        assert_eq!(
            under(&long, Some(12), true),
            format!("{} · {ends}", lines(12)),
            "a secret's length stays unsaid"
        );
    }
}
