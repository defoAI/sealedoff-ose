// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Decides which Space hears the Mac's microphone: one at a time, and only after the user's yes,
//! each time.
//!
//! A Space can only say that an app in it wants to hear. That leads to a question and to nothing
//! else. One yes is for one Space and for one start of its VM, until its apps stop listening. There
//! is no *always*. Whatever ends the listening closes two things that do not depend on each other:
//! the *listener*, a program of its own that holds the microphone, and its link into the Space's
//! sound card. The card then gets silence that is made on the Mac.
//!
//! How it works:
//! 1. An app in a Space opens the microphone. The Space's sound card reports this, and
//!    `follow_asking` makes a question of it, if the Space may ask.
//! 2. The user answers: `microphone_yes` begins a session, and `microphone_not_now` makes the Space
//!    wait before it can ask again.
//! 3. The other Spaces go quiet first, so that the microphone does not hear them. Then `open_ear`
//!    starts the listener.
//! 4. `tend_listening` runs every 50 ms while anything is under way. It notices when the apps stop
//!    listening, when the microphone is unplugged or when macOS refuses, and ends or mutes the
//!    session.
//! 5. Stopping the Space, blocking it, or locking the Mac ends the session at once.
//!
//! Where it fits:
//! - `crates/desktop-macos/src/listening.rs` calls `tend_listening` and starts the listener,
//!   `crates/listen-macos`.
//! - The app shows the question and the menu bar sign (`crates/host/src/microphone.rs`).
//! - What Spaces play is in `sound.rs`; the sound card is in `crates/hv-apple`.

use crate::sealed::{Choices, UNREADABLE_SETTINGS};
use crate::{EngineError, SpaceManager, SpaceRecord};
use sealedoff_hypervisor::{Ear, ListenHost, Listener, SoundLink, SOUND_LISTENING};
use sealedoff_policy::Endpoint;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long the other Spaces have to fade out before the microphone opens, so that it does not hear
/// the end of what they play.
pub const QUIET_FIRST: Duration = Duration::from_millis(150);
/// If an app stops listening and begins again within this time, as a call does when it reconnects,
/// the same yes still counts.
const COMES_BACK: Duration = Duration::from_secs(5);
/// That is so only once for each yes, and only if the app had been listening for at least this
/// long.
const REAL: Duration = Duration::from_secs(10);
/// How long a Space must wait before it can ask again after *Not now*. The time grows with each
/// refusal; after the last one, the Space cannot ask until it is started again.
const WAITS: [Duration; 2] = [Duration::from_secs(5), Duration::from_secs(30)];
/// How often at most the feed mentions that a blocked Space tried to use the microphone.
const TRIED: Duration = Duration::from_secs(3600);

/// The name of the sealed record with the choices of [`Kept`].
const RECORD: &str = "microphone.json";

/// What a Space may do about the microphone. There is no *always*.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Microphone {
    Ask,
    Block,
}

/// The microphone that the user chose, by the Mac's id for it. Its name is kept to be shown when it
/// is missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chosen {
    pub id: String,
    pub name: String,
}

/// What is kept about the microphone from one start of SealedOff to the next.
#[derive(Default, Serialize, Deserialize)]
struct Kept {
    /// The user's choice. `None` for the same microphone as the Mac.
    #[serde(default)]
    chosen: Option<Chosen>,
    /// Whether macOS has let SealedOff open a microphone before. macOS then does not ask its own
    /// question again.
    #[serde(default)]
    opened: bool,
}

/// Why the Space that may listen hears nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Muted {
    ByOwner,
    /// The microphone was unplugged. SealedOff does not switch to another one without asking.
    Gone,
    /// The microphone could not be opened, or the listener ended.
    Failed,
}

/// The question whether a Space may listen. There is one at a time at most.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub space: String,
    /// The number that an answer must give, so that a click meant for one question does not answer
    /// the next.
    pub number: u64,
    /// The Space that is listening now and stops if the user says yes.
    pub instead_of: Option<String>,
    /// The Spaces that go quiet meanwhile.
    pub quiets: Vec<String>,
    /// Whether the voice could reveal who the user is, because the Space is a persona or is behind
    /// Tor or a VPN.
    pub voice_tells: bool,
}

/// Why an app in a Space that wants to hear gets silence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unheard {
    /// The user said *Not now* or *Stop listening*, or the Mac was locked. The user can still allow
    /// it.
    Refused,
    Blocked,
}

/// The Space that may listen now, for the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListeningNow {
    pub space: String,
    pub since: Instant,
    /// Whether the microphone is open. It is not yet open in the first moment after the yes.
    pub open: bool,
    pub muted: Option<Muted>,
    /// Whether its apps stopped listening a moment ago and may begin again.
    pub paused: bool,
    /// Whether another Space would be playing and is kept quiet.
    pub others_quiet: bool,
    /// Whether *Keep playing* can be offered.
    pub may_keep_playing: bool,
}

/// The time in which one Space may listen, after one yes.
struct Session {
    space: String,
    /// When the user said yes.
    since: Instant,
    /// When the microphone may open. `None` while it is muted, while no app listens, or once it is
    /// open.
    opens: Option<Instant>,
    /// The program that holds the microphone, while it is open.
    listener: Option<Box<dyn Listener>>,
    /// What the listener reported last, as [`code`] puts it.
    says: Arc<AtomicU8>,
    muted: Option<Muted>,
    /// The microphone to open, by the Mac's id: the one shown when the user said yes or chose
    /// *Unmute*, or one chosen since.
    microphone: Option<String>,
    /// When the apps stopped listening, if they have.
    let_go: Option<Instant>,
    /// Whether they have begun again once already.
    came_back: bool,
    /// Whether the user chose *Keep playing*, so that the others are not quietened.
    keep_playing: bool,
}

/// What has come of a Space's questions since it was started.
#[derive(Default)]
struct Asked {
    /// Whether the question was answered and the apps have wanted to hear ever since.
    answered: bool,
    /// How often the user said *Not now*.
    refused: usize,
    /// When it may ask again.
    after: Option<Instant>,
}

/// The engine's state of the microphone: the one question, and the one Space that listens.
#[derive(Default)]
pub struct Listening {
    /// Starts listeners on this computer.
    host: Option<Arc<dyn ListenHost>>,
    kept: Kept,
    /// The Space that asks, and the number of the question.
    question: Option<(String, u64)>,
    number: u64,
    session: Option<Session>,
    /// Listeners that were told to end but are still running. No other one is opened before they
    /// are gone.
    ending: Vec<Box<dyn Listener>>,
    /// The questions of each Space since it was started.
    asked: HashMap<String, Asked>,
    /// When the feed last mentioned that a blocked Space tried.
    tried: HashMap<String, Instant>,
    /// Whether macOS refused SealedOff the microphone. The user can change that only in the Mac's
    /// settings.
    refused_by_mac: bool,
}

/// The value of a session's `says` before the listener has reported anything.
const SAYS_NOTHING: u8 = 0;

/// Returns the number under which a report of the listener is stored in an atomic.
fn code(e: Ear) -> u8 {
    match e {
        Ear::Open => 1,
        Ear::Refused => 2,
        Ear::Gone => 3,
        Ear::Failed => 4,
    }
}

/// Returns what Space `r` may do about the microphone. `None` for a Space that cannot use it
/// whatever is set: an airgapped Space has no sound card, a Mac Space has Apple's, and a throwaway
/// must leave no trace of a voice.
pub fn may_listen(r: &SpaceRecord) -> Option<Microphone> {
    use crate::kinds::Kind;
    if r.settings().no_card || r.is_mac() || r.throwaway {
        return None;
    }
    let usual = match r.kind {
        Kind::Money | Kind::Incognito | Kind::Vault | Kind::Social | Kind::Mac => Microphone::Block,
        Kind::Work | Kind::Personal | Kind::Coding | Kind::Other => Microphone::Ask,
    };
    let usual = if r.persona.is_some() {
        Microphone::Block
    } else {
        usual
    };
    Some(r.microphone.unwrap_or(usual))
}

impl SpaceManager {
    /// Sets what opens the microphone on this computer. Without it no Space hears anything.
    pub fn set_listen_host(&mut self, host: Arc<dyn ListenHost>) {
        self.listening.host = Some(host);
    }

    /// Reads the choices at start. If the record is not trusted or can't be read, the microphone is
    /// the same as the Mac's. No Space gains anything by that, because the record gives no
    /// permission.
    pub(crate) fn load_microphone(&mut self) {
        let read = self.read_choices(RECORD, UNREADABLE_SETTINGS);
        let again = matches!(read, Choices::Unreadable);
        self.listening.kept = match read {
            Choices::Read(kept) => kept,
            _ => Kept::default(),
        };
        if again {
            self.write_back("microphone", Self::keep_microphone);
        }
    }

    /// Returns the microphone that the user chose for all Spaces, or `None` for the same as the
    /// Mac.
    pub fn microphone_chosen(&self) -> Option<&Chosen> {
        self.listening.kept.chosen.as_ref()
    }

    /// Sets which microphone Spaces hear. This turns nothing on. If a Space is listening, it goes
    /// on with `microphone`, the one now shown to the user, and is not told of the change.
    pub fn choose_microphone(
        &mut self,
        chosen: Option<Chosen>,
        microphone: Option<String>,
        now: Instant,
    ) -> Result<(), EngineError> {
        let before = std::mem::replace(&mut self.listening.kept.chosen, chosen);
        if let Err(e) = self.keep_microphone() {
            self.listening.kept.chosen = before;
            return Err(e);
        }
        self.close_ear();
        if let Some(s) = self.listening.session.as_mut() {
            s.microphone = microphone;
            if s.muted.is_none() && s.let_go.is_none() {
                s.opens = Some(now);
            }
        }
        Ok(())
    }

    /// Writes the choices to their sealed record.
    fn keep_microphone(&self) -> Result<(), EngineError> {
        let kept = serde_json::to_vec_pretty(&self.listening.kept)?;
        Ok(self.root.write(RECORD, &kept)?)
    }

    /// Returns whether macOS has ever let SealedOff open a microphone. Before the first time, macOS
    /// asks its own question.
    pub fn microphone_opened(&self) -> bool {
        self.listening.kept.opened
    }

    /// Returns the setting of Space `id`, or `None` if it cannot use the microphone.
    pub fn microphone(&self, id: &str) -> Option<Microphone> {
        may_listen(self.spaces.get(id)?)
    }

    /// Sets what Space `id` may do about the microphone, at once. Fails for a Space that cannot use
    /// it.
    pub fn set_microphone(&mut self, id: &str, to: Microphone) -> Result<(), EngineError> {
        let record = self
            .spaces
            .get_mut(id)
            .ok_or_else(|| EngineError::NoSuchSpace(id.into()))?;
        if may_listen(record).is_none() {
            return Err(EngineError::NoMicrophone(id.into()));
        }
        let before = record.clone();
        record.microphone = Some(to);
        let saved = self.save_change(id, before);
        // A block takes effect even if it could not be saved.
        if saved.is_ok() || to == Microphone::Block {
            self.microphone_follows(id, to);
        }
        saved
    }

    /// Applies a setting that the user has just changed. Earlier refusals are forgotten, and a
    /// Space that is now blocked stops listening.
    pub(crate) fn microphone_follows(&mut self, id: &str, to: Microphone) {
        self.listening.asked.remove(id);
        if to == Microphone::Block {
            self.listening_ends_for(id);
        }
    }

    /// Returns whether an app in Space `id` wants to hear.
    fn wants(&self, id: &str) -> bool {
        self.running
            .get(id)
            .and_then(|r| r.sound.as_ref())
            .is_some_and(|s| s.says() & SOUND_LISTENING != 0)
    }

    /// Returns the question to show, if there is one.
    pub fn microphone_question(&self) -> Option<Question> {
        let (space, number) = self.listening.question.clone()?;
        let r = self.spaces.get(&space)?;
        let on_speakers = !self.sound_is_personal();
        Some(Question {
            number,
            instead_of: self.listening.session.as_ref().map(|s| s.space.clone()),
            quiets: self
                .running
                .keys()
                .filter(|id| **id != space && on_speakers)
                .filter(|id| self.sound_now(id).is_some_and(|s| s.on && s.playing))
                .cloned()
                .collect(),
            voice_tells: self.voice_tells(r),
            space,
        })
    }

    /// Returns whether a voice in this Space could reveal who the user is, where the Space is meant
    /// to hide that.
    fn voice_tells(&self, r: &SpaceRecord) -> bool {
        r.persona.is_some() || r.internet.hides_address()
    }

    /// Returns the Space that may listen now, if there is one.
    pub fn listening_now(&self) -> Option<ListeningNow> {
        let s = self.listening.session.as_ref()?;
        Some(ListeningNow {
            space: s.space.clone(),
            since: s.since,
            open: s.listener.is_some() || !self.listening.ending.is_empty(),
            muted: s.muted,
            paused: s.let_go.is_some(),
            others_quiet: self.quiets_others()
                && self
                    .running
                    .keys()
                    .filter(|id| **id != s.space)
                    .any(|id| self.sound_now(id).is_some_and(|n| n.on && n.playing)),
            may_keep_playing: !self.any_private_running(),
        })
    }

    /// Returns whether macOS refused SealedOff the microphone at the last attempt.
    pub fn microphone_refused_by_mac(&self) -> bool {
        self.listening.refused_by_mac
    }

    /// Returns whether a Space that hides who the user is is running.
    fn any_private_running(&self) -> bool {
        self.running
            .keys()
            .filter_map(|id| self.spaces.get(id))
            .any(|r| self.voice_tells(r))
    }

    /// Returns whether the other Spaces must be quiet now. A Space that listens would hear them
    /// through the room when the Mac plays on speakers.
    fn quiets_others(&self) -> bool {
        self.listening.session.as_ref().is_some_and(|s| {
            let hears = s.opens.is_some() || s.listener.is_some();
            hears && !s.keep_playing && !self.sound_is_personal()
        })
    }

    /// Returns whether Space `id` must be quiet because another Space listens.
    pub(crate) fn is_quieted(&self, id: &str) -> bool {
        self.quiets_others()
            && self
                .listening
                .session
                .as_ref()
                .is_some_and(|s| s.space != id)
    }

    /// Takes the click on *Let {name} listen* for the question `number`, with the microphone that
    /// was shown beside it. Returns `false` if that question is over; nothing opens then.
    pub fn microphone_yes(
        &mut self,
        // The number of the last question.
        number: u64,
        microphone: Option<String>,
        now: Instant,
    ) -> bool {
        let l = &mut self.listening;
        let Some((space, _)) = l.question.take_if(|q| q.1 == number) else {
            return false;
        };
        // The setting may have changed, or the app may have stopped, since the question was asked.
        let may = self.spaces.get(&space).and_then(may_listen) == Some(Microphone::Ask);
        if !may || !self.wants(&space) {
            return false;
        }
        self.listening_over();
        let l = &mut self.listening;
        l.refused_by_mac = false;
        l.asked.entry(space.clone()).or_default().answered = true;
        // Begin the session. The microphone opens once the other Spaces are quiet.
        l.session = Some(Session {
            space,
            since: now,
            opens: Some(now + QUIET_FIRST),
            listener: None,
            says: Arc::default(),
            muted: None,
            microphone,
            let_go: None,
            came_back: false,
            keep_playing: false,
        });
        self.every_sound_follows();
        true
    }

    /// Asks again for a Space that was refused, because the user chose *Let it listen…*. It
    /// replaces another Space's question. Returns whether there is something to ask.
    pub fn microphone_ask(&mut self, id: &str) -> bool {
        if self.unheard(id) != Some(Unheard::Refused) {
            return false;
        }
        let l = &mut self.listening;
        if let Some((other, _)) = l.question.take() {
            l.asked.entry(other).or_default().answered = true;
        }
        l.asked.remove(id);
        l.number += 1;
        l.question = Some((id.into(), l.number));
        true
    }

    /// Returns why Space `id`, in which an app wants to hear, hears nothing. `None` if it hears, is
    /// asking, or wants nothing.
    pub fn unheard(&self, id: &str) -> Option<Unheard> {
        let l = &self.listening;
        if !self.wants(id)
            || l.session.as_ref().is_some_and(|s| s.space == id)
            || l.question.as_ref().is_some_and(|q| q.0 == id)
        {
            return None;
        }
        match may_listen(self.spaces.get(id)?)? {
            Microphone::Block => Some(Unheard::Blocked),
            Microphone::Ask => Some(Unheard::Refused),
        }
    }

    /// Returns whether [`Self::tend_listening`] has anything to do.
    pub fn listening_under_way(&self) -> bool {
        let l = &self.listening;
        l.session.is_some() || l.question.is_some() || !l.ending.is_empty()
    }

    /// Takes *Not now* for the question `number`, or any other way of closing it. The Space must
    /// wait before it can ask again.
    pub fn microphone_not_now(&mut self, number: u64, now: Instant) {
        let l = &mut self.listening;
        let Some((space, _)) = l.question.take_if(|q| q.1 == number) else {
            return;
        };
        let a = l.asked.entry(space).or_default();
        a.answered = true;
        a.after = WAITS.get(a.refused).map(|w| now + *w);
        a.refused += 1;
    }

    /// Ends the listening. A new question comes only when an app in the Space begins to listen
    /// again.
    pub fn stop_listening(&mut self) {
        self.listening_over();
        self.every_sound_follows();
    }

    /// Mutes the microphone for the user: it is closed, whatever the button in the app shows.
    pub fn mute_me(&mut self) {
        self.muted(Muted::ByOwner);
    }

    /// Closes the microphone because of `why`, and keeps the session.
    fn muted(&mut self, why: Muted) {
        self.close_ear();
        if let Some(s) = self.listening.session.as_mut() {
            s.muted = Some(why);
            s.opens = None;
        }
        self.every_sound_follows();
    }

    /// Opens the microphone again, with the one shown now. The earlier yes still counts.
    pub fn unmute_me(&mut self, microphone: Option<String>, now: Instant) {
        if let Some(s) = self.listening.session.as_mut() {
            if s.muted.take().is_none() {
                return;
            }
            s.microphone = microphone;
            if s.let_go.is_none() {
                s.opens = Some(now + QUIET_FIRST);
            }
        }
        self.every_sound_follows();
    }

    /// Lets the other Spaces go on playing during this session. Returns `false`, and changes
    /// nothing, while a Space that hides who the user is is running: if another Space heard what
    /// that one plays, the two could be linked.
    pub fn keep_playing(&mut self) -> bool {
        let may = !self.any_private_running();
        if let (true, Some(s)) = (may, self.listening.session.as_mut()) {
            s.keep_playing = true;
            self.every_sound_follows();
        }
        may
    }

    /// Closes the listener and, separately, its link into the Space.
    fn close_ear(&mut self) {
        let Some(s) = self.listening.session.as_mut() else {
            return;
        };
        s.opens = None;
        s.says = Arc::default();
        let Some(mut listener) = s.listener.take() else {
            return;
        };
        listener.end();
        if let Some(r) = self.running.get_mut(&s.space) {
            // Ask for a new link, which replaces the old one, and close its other end at once.
            drop(r.vm.sound_link(SoundLink::Heard));
        }
        if !listener.gone() {
            self.listening.ending.push(listener);
        }
    }

    /// Ends the session and notes in the feed how many minutes it lasted.
    fn listening_over(&mut self) {
        self.close_ear();
        let Some(s) = self.listening.session.take() else {
            return;
        };
        let me = Endpoint::Space(s.space.clone());
        let minutes = s.since.elapsed().as_secs().div_ceil(60).max(1) as u32;
        self.note_or_say("feed.mic.listened", me.clone(), me, Some(minutes), None);
    }

    /// Ends everything about the microphone for Space `id`, which stops, is paused, or may no
    /// longer listen.
    pub(crate) fn listening_ends_for(&mut self, id: &str) {
        self.listening.asked.remove(id);
        self.listening.question.take_if(|q| q.0 == id);
        if self
            .listening
            .session
            .as_ref()
            .is_some_and(|s| s.space == id)
        {
            self.stop_listening();
        }
    }

    /// Ends the listening and the question, because the Mac locks, sleeps or changes user, or
    /// SealedOff quits.
    pub fn listening_ends(&mut self) {
        self.listening.question = None;
        self.stop_listening();
        // An app that wanted to hear before does not cause a question afterwards. It must begin to
        // listen again.
        let wanted: Vec<String> = self
            .running
            .keys()
            .filter(|id| self.wants(id))
            .cloned()
            .collect();
        for id in wanted {
            self.listening.asked.entry(id).or_default().answered = true;
        }
    }

    /// Brings the session and the questions up to date with what the Spaces and the listener have
    /// reported, and with the time. Called when either reports something, and every 50 ms while
    /// anything is under way. Returns whether the screen must be updated.
    pub fn tend_listening(&mut self, now: Instant) -> bool {
        let before = (self.microphone_question(), self.listening_now());
        self.listening.ending.retain_mut(|l| !l.gone());
        self.follow_session(now);
        self.follow_asking(now);
        before != (self.microphone_question(), self.listening_now())
    }

    /// Brings the session up to date.
    fn follow_session(&mut self, now: Instant) {
        let Some(space) = self.listening.session.as_ref().map(|s| s.space.clone()) else {
            return;
        };
        let wants = self.wants(&space);
        let Some(s) = self.listening.session.as_mut() else {
            return;
        };
        // Act on what the listener has reported.
        match s.says.load(Ordering::SeqCst) {
            SAYS_NOTHING => {}
            v if v == code(Ear::Gone) => return self.muted(Muted::Gone),
            v if v == code(Ear::Failed) => return self.muted(Muted::Failed),
            v if v == code(Ear::Refused) => {
                self.listening.refused_by_mac = true;
                return self.stop_listening();
            }
            v if v == code(Ear::Open) && !self.listening.kept.opened => {
                self.listening.kept.opened = true;
                if let Err(e) = self.keep_microphone() {
                    crate::error::say(format_args!("the microphone was not kept: {}", e.for_log()));
                }
            }
            _ => {}
        }
        let Some(s) = self.listening.session.as_mut() else {
            return;
        };
        // The listener ended by itself without a report.
        if s.listener.as_mut().is_some_and(|l| l.gone()) {
            return self.muted(Muted::Failed);
        }
        // Follow the apps: they stopped listening, are still silent, or have begun again.
        match (wants, s.let_go) {
            (false, None) => {
                let may_return = !s.came_back && now.duration_since(s.since) >= REAL;
                s.let_go = Some(now);
                self.close_ear();
                self.every_sound_follows();
                if !may_return {
                    self.stop_listening();
                }
                return;
            }
            (false, Some(at)) if now.duration_since(at) >= COMES_BACK => {
                return self.stop_listening();
            }
            (true, Some(at)) => {
                if now.duration_since(at) >= COMES_BACK {
                    return self.stop_listening();
                }
                s.let_go = None;
                s.came_back = true;
                if s.muted.is_none() {
                    s.opens = Some(now + QUIET_FIRST);
                }
                return self.every_sound_follows();
            }
            _ => {}
        }
        // Open the microphone when its time has come and no earlier listener is left.
        if s.opens.is_some_and(|at| at <= now) && self.listening.ending.is_empty() {
            self.open_ear(&space);
        }
    }

    /// Starts the listener for Space `space` and connects it to the Space's sound card. If that
    /// fails, the session is muted.
    fn open_ear(&mut self, space: &str) {
        // Connect a new link to the sound card, and give it to a new listener.
        let opened = (|| {
            let host = self.listening.host.clone()?;
            let microphone = self.listening.session.as_ref()?.microphone.clone();
            let link = self
                .running
                .get_mut(space)?
                .vm
                .sound_link(SoundLink::Heard)?;
            let says: Arc<AtomicU8> = Arc::default();
            let s = says.clone();
            let listener = host
                .listen(
                    link,
                    microphone.as_deref(),
                    Arc::new(move |e| s.store(code(e), Ordering::SeqCst)),
                )
                .map_err(|e| {
                    sealedoff_devlog::event!(
                        Warn,
                        "space",
                        space,
                        "the microphone did not open: {e}"
                    )
                })
                .ok()?;
            Some((listener, says))
        })();
        let Some((listener, says)) = opened else {
            return self.muted(Muted::Failed);
        };
        if let Some(s) = self.listening.session.as_mut() {
            s.opens = None;
            s.listener = Some(listener);
            s.says = says;
        }
    }

    /// Goes through the running Spaces and makes a question for the first one that wants to hear
    /// and may ask now.
    fn follow_asking(&mut self, now: Instant) {
        let mut open: Vec<String> = self.running.keys().cloned().collect();
        open.sort();
        for id in &open {
            // An app that no longer wants to hear takes its question with it.
            if !self.wants(id) {
                self.listening.question.take_if(|q| q.0 == *id);
                if let Some(a) = self.listening.asked.get_mut(id) {
                    a.answered = false;
                }
                continue;
            }
            match self.spaces.get(id).and_then(may_listen) {
                Some(Microphone::Ask) => {}
                Some(Microphone::Block) => {
                    self.tried(id, now);
                    continue;
                }
                None => continue,
            }
            let l = &mut self.listening;
            if l.question.is_some() || l.session.as_ref().is_some_and(|s| s.space == *id) {
                continue;
            }
            // Ask, unless the user has answered already or the Space must still wait.
            let a = l.asked.entry(id.clone()).or_default();
            let waits = a.refused > WAITS.len() || a.after.is_some_and(|t| now < t);
            if a.answered || waits {
                // It asked too soon, so this attempt does not count. The next time an app begins to
                // listen, the user can be asked.
                a.answered = true;
                continue;
            }
            l.number += 1;
            l.question = Some((id.clone(), l.number));
        }
    }

    /// Notes in the feed that blocked Space `id` tried to use the microphone, at most once every
    /// [`TRIED`].
    fn tried(&mut self, id: &str, now: Instant) {
        let last = self.listening.tried.get(id);
        if last.is_some_and(|t| now.duration_since(*t) < TRIED) {
            return;
        }
        self.listening.tried.insert(id.into(), now);
        self.note_of_space("feed.mic.tried", id);
    }
}
