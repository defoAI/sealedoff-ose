// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Decides what is heard of the sound that Spaces play, and how loud.
//!
//! A Space's sound card is made by the engine and its samples come out on the Mac, so the Mac
//! decides at once what is heard, without the Space knowing. Every VM but an airgapped Space's has
//! a card, so turning sound on or off never waits for a restart. A Mac Space is the exception: it
//! has Apple's own sound card, which changes only at its next start.
//!
//! How it works:
//! 1. When a Space starts, a separate player process is started for it through [`SoundHost`], and a
//!    thread reads what the Space's card reports: whether an app plays or listens.
//! 2. The player is told whether the Space is on, its volume and the Mac's output, each time one of
//!    them changes.
//! 3. When sound moves from headphones to speakers, every open Space goes silent until the user
//!    turns it on again.
//! 4. A player that ends by itself is started again, a few times at most.
//!
//! Where it fits:
//! - `start.rs` starts a Space's sound; the Mac host session (`crates/desktop-macos/src/sound.rs`)
//!   reports the output and passes on the user's choices.
//! - Whether a Space's sound is on is one of its settings, in `protection.rs`; the microphone is in
//!   `microphone.rs`.

use crate::keeprunning::Restarts;
use crate::sealed::{Choices, UNREADABLE_SETTINGS};
use crate::{EngineError, Protect, SpaceManager, SpaceRecord};
use sealedoff_hypervisor::{
    Loudness, Player, SoundHost, SoundLink, Vm, SOUND_LISTENING, SOUND_PLAYING,
};
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Full volume: as the apps sent it. Nothing is ever made louder.
pub const FULL: u8 = 100;

/// The volume of a Space that is turned on again after its volume was moved to nothing.
const AUDIBLE: u8 = 50;

/// How many times within `RESTARTS_WITHIN` a player that ended by itself is started again. After
/// that the Space stays silent until it is opened again.
const RESTARTS: usize = 3;
/// The time within which [`RESTARTS`] are counted.
const RESTARTS_WITHIN: Duration = Duration::from_secs(60);

/// The sealed record that holds [`Kept`].
const RECORD: &str = "sound.json";

/// Returns the volume of a Space whose record does not name one.
pub(crate) fn full() -> u8 {
    FULL
}

/// Checks whether a volume is the usual one, which a record leaves out.
pub(crate) fn is_full(v: &u8) -> bool {
    *v == FULL
}

/// What the engine remembers of sound beyond each Space's own record.
#[derive(Default, Serialize, Deserialize)]
struct Kept {
    /// The last *All on* or *All off*, which new Spaces start with. `None`: they start as their
    /// kind does.
    #[serde(default)]
    new_spaces: Option<bool>,
}

/// A callback that gets a Space's id when the Space starts or stops playing or listening. It is
/// never called while the engine's lock is held.
pub type SoundChanged = Arc<dyn Fn(&str) + Send + Sync>;

/// The engine's state for sound: what plays it, who is told of changes, and where the Mac plays.
#[derive(Default)]
pub struct Sound {
    /// What plays the Spaces' sound, and who is told when a Space starts or stops playing.
    host: Option<Arc<dyn SoundHost>>,
    changed: Option<SoundChanged>,
    /// What is stored in the sealed record.
    kept: Kept,
    /// Where this computer plays. The last output stays here while there is none at all.
    output: Option<OutputNow>,
}

/// The output on which this computer plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutputNow {
    /// The output's number; never 0.
    pub id: u64,
    /// Whether these are headphones, which only the user hears.
    pub personal: bool,
}

/// The sound of one running Space: its player, and what its sound card last reported. Dropping it
/// ends the player.
pub(crate) struct Sounding {
    /// The process that plays it; none when it could not be started or was given up.
    player: Option<Box<dyn Player>>,
    /// What the sound card last reported, written by the thread that reads its link.
    says: Arc<AtomicU8>,
    /// When its player was started again lately.
    restarted: Restarts,
    /// Silent since sound moved from headphones to speakers.
    held: bool,
}

impl Sounding {
    /// Returns what the Space's sound card last reported.
    pub(crate) fn says(&self) -> u8 {
        self.says.load(Ordering::SeqCst)
    }
}

/// What a Space does with sound now, for the panel and for its page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct SoundNow {
    /// The Space's sound is turned on.
    pub on: bool,
    /// How loud it is, 0 to 100.
    pub volume: u8,
    /// An app in the Space plays sound, whether or not it is heard.
    pub playing: bool,
    /// An app in the Space uses the microphone. This is what the Space says; it does not mean that
    /// it hears anything.
    pub wants: bool,
    /// Silent since sound moved from headphones to speakers, until the user turns it on again.
    pub held: bool,
    /// Silent while another Space listens to the microphone and this computer plays on speakers.
    pub quieted: bool,
    /// The Space has a sound card, so its sound can be turned on.
    pub can: bool,
}

fn loud(r: &SpaceRecord, held: bool, output: Option<OutputNow>) -> Loudness {
    Loudness {
        on: r.settings().sound && !held,
        volume: r.volume,
        output: output.map_or(0, |o| o.id),
    }
}

impl SpaceManager {
    /// Sets what plays the Spaces' sound on this computer. Without it every Space is silent.
    pub fn set_sound_host(&mut self, host: Arc<dyn SoundHost>) {
        self.sound.host = Some(host);
    }

    /// Sets the callback for a running Space that starts or stops playing or listening.
    pub fn on_sound(&mut self, changed: SoundChanged) {
        self.sound.changed = Some(changed);
    }

    /// Reads the sound record at start. A record that isn't trusted or can't be read counts as
    /// empty.
    pub(crate) fn load_sound(&mut self) {
        self.sound.kept = match self.read_choices(RECORD, UNREADABLE_SETTINGS) {
            Choices::Read(kept) => kept,
            Choices::Missing => Kept::default(),
            not => {
                if matches!(not, Choices::Untrusted) {
                    self.distrusted.push("sound");
                }
                self.sound.kept = Kept::default();
                self.write_back("sound", Self::save_sound);
                return;
            }
        };
    }

    fn save_sound(&self) -> Result<(), EngineError> {
        self.root
            .write(RECORD, &serde_json::to_vec_pretty(&self.sound.kept)?)?;
        Ok(())
    }

    /// Sets up the sound of a Space whose VM just started. Returns `None` if the VM has no sound
    /// card of ours.
    pub(crate) fn start_sound(&self, r: &SpaceRecord, vm: &mut dyn Vm) -> Option<Sounding> {
        let state = vm.sound_link(SoundLink::State)?;
        let says = Arc::new(AtomicU8::new(0));
        let (s, id, changed) = (says.clone(), r.id.clone(), self.sound.changed.clone());
        // A thread of its own reads the card's reports and passes each change on.
        std::thread::spawn(move || {
            let link = std::os::unix::net::UnixDatagram::from(state);
            let mut b = [0u8; 8];
            // When the VM process ends, the link closes, and what the card last reported no longer
            // holds.
            while let Ok(1..) = link.recv(&mut b) {
                if s.swap(b[0], Ordering::SeqCst) != b[0] {
                    if let Some(f) = &changed {
                        f(&id);
                    }
                }
            }
            s.store(0, Ordering::SeqCst);
        });
        // The player starts with the Space's own loudness, or silent while another Space listens.
        let mut sounding = Sounding {
            player: None,
            says,
            restarted: Restarts::default(),
            held: false,
        };
        sounding.player = self.player(r, vm, self.is_quieted(&r.id));
        Some(sounding)
    }

    /// Starts the process that plays Space `r`, silent if `held`. Returns `None` when nothing can
    /// play it: the Space then runs on in silence.
    fn player(&self, r: &SpaceRecord, vm: &mut dyn Vm, held: bool) -> Option<Box<dyn Player>> {
        let host = self.sound.host.as_ref()?;
        let link = vm.sound_link(SoundLink::Played)?;
        match host.play(link, loud(r, held, self.sound.output)) {
            Ok(p) => Some(p),
            Err(e) => {
                sealedoff_devlog::event!(Warn, "space", &r.id, "its sound can't be played: {e}");
                None
            }
        }
    }

    /// Tells Space `id`'s player at once what the Space's record says now.
    pub(crate) fn sound_follows(&mut self, id: &str) {
        let quieted = self.is_quieted(id);
        let (Some(r), Some(run)) = (self.spaces.get(id), self.running.get_mut(id)) else {
            return;
        };
        if let Some(s) = run.sound.as_mut() {
            let l = loud(r, s.held || quieted, self.sound.output);
            if let Some(p) = s.player.as_mut() {
                p.set(l);
            }
        }
    }

    /// Returns whether only the user hears what this computer plays now.
    pub(crate) fn sound_is_personal(&self) -> bool {
        self.sound.output.is_some_and(|o| o.personal)
    }

    /// Tells the player of every running Space what its record says now.
    pub(crate) fn every_sound_follows(&mut self) {
        let ids: Vec<String> = self.running.keys().cloned().collect();
        for id in ids {
            self.sound_follows(&id);
        }
    }

    /// Takes note that this computer now plays on another output; `None` means on none.
    ///
    /// When sound moves from headphones to speakers, every open Space goes silent until the user
    /// turns it on ([`Self::play_here`], or the Space's own button); back on headphones they are
    /// heard again. Returns whether any Space went silent or came back. A player is silent by
    /// itself on an output it was not told of, so nothing is heard between the move and this call.
    pub fn output_is(&mut self, now: Option<OutputNow>) -> bool {
        // Having no output usually lasts only a moment while sound moves to another, so the last
        // output still counts.
        let Some(now) = now else {
            return false;
        };
        // Only the move from headphones to speakers silences a Space that was heard.
        let was = self.sound.output.replace(now);
        let hold = !now.personal && was.is_some_and(|w| w.personal);
        let mut changed = false;
        for s in self.running.values_mut().filter_map(|r| r.sound.as_mut()) {
            let held = !now.personal && (s.held || hold);
            changed |= held != s.held;
            s.held = held;
        }
        self.every_sound_follows();
        changed
    }

    /// Plays every Space again that went silent when sound moved to the speakers (*Play on
    /// speakers*).
    pub fn play_here(&mut self) {
        for s in self.running.values_mut().filter_map(|r| r.sound.as_mut()) {
            s.held = false;
        }
        self.every_sound_follows();
    }

    /// Starts the players again that ended by themselves. The app calls this from time to time.
    pub fn tend_sound(&mut self, now: Instant) {
        // Find the Spaces whose player process is gone.
        let ended: Vec<String> = self
            .running
            .iter_mut()
            .filter_map(|(id, run)| {
                let s = run.sound.as_mut()?;
                (!s.player.as_mut()?.alive()).then(|| id.clone())
            })
            .collect();
        for id in ended {
            let quieted = self.is_quieted(&id);
            // The Space is taken out of the list for a moment, so that its VM can be asked for a
            // new link.
            let (Some(record), Some(mut run)) =
                (self.spaces.get(&id).cloned(), self.running.remove(&id))
            else {
                continue;
            };
            if let Some(s) = run.sound.as_mut() {
                s.player = None;
                // A player that keeps ending is given up, and the Space stays silent.
                if s.restarted.once_more(now, RESTARTS, RESTARTS_WITHIN) {
                    s.player = self.player(&record, run.vm.as_mut(), s.held || quieted);
                }
                sealedoff_devlog::event!(Warn, "space", &id, "its player ended by itself");
            }
            self.running.insert(id, run);
        }
    }

    /// Returns what Space `id` does with sound now, or `None` if there is no such Space.
    pub fn sound_now(&self, id: &str) -> Option<SoundNow> {
        let r = self.spaces.get(id)?;
        let run = self.running.get(id);
        let says = run
            .and_then(|r| r.sound.as_ref())
            .map_or(0, |s| s.says.load(Ordering::SeqCst));
        Some(SoundNow {
            on: r.settings().sound,
            volume: r.volume,
            playing: says & SOUND_PLAYING != 0,
            wants: says & SOUND_LISTENING != 0,
            held: run.and_then(|r| r.sound.as_ref()).is_some_and(|s| s.held),
            quieted: run.is_some() && self.is_quieted(id),
            can: !r.settings().no_card,
        })
    }

    /// Sets how loud Space `id` is, 0 to 100, on top of the Mac's own volume.
    pub fn set_volume(&mut self, id: &str, volume: u8) -> Result<(), EngineError> {
        let before = self.record(id)?.clone();
        self.set_volume_unsaved(id, volume)?;
        let saved = self.save_change(id, before);
        self.sound_follows(id);
        saved
    }

    /// Sets the volume while a slider moves: it is heard at once, but saved only when the slider is
    /// let go ([`Self::set_volume`]).
    pub fn set_volume_unsaved(&mut self, id: &str, volume: u8) -> Result<(), EngineError> {
        let r = self
            .spaces
            .get_mut(id)
            .ok_or_else(|| EngineError::NoSuchSpace(id.into()))?;
        r.volume = volume.min(FULL);
        self.sound_follows(id);
        Ok(())
    }

    /// Turns the sound of every Space on or off (*All on*, *All off*): of each that has a sound
    /// card, open or not, and of new ones from now on. Returns what each was before, for *Undo*
    /// ([`Self::sound_as`]).
    pub fn sound_all(&mut self, on: bool) -> Result<SoundBefore, EngineError> {
        let before = SoundBefore {
            spaces: self
                .spaces
                .values()
                .filter(|r| !r.settings().no_card)
                .map(|r| (r.id.clone(), r.protection.sound))
                .collect(),
            new_spaces: self.sound.kept.new_spaces,
        };
        let now = SoundBefore {
            spaces: before
                .spaces
                .iter()
                .map(|(id, _)| (id.clone(), on))
                .collect(),
            new_spaces: Some(on),
        };
        if on {
            self.play_here();
        }
        self.sound_as(&now)?;
        Ok(before)
    }

    /// Sets each Space's sound as `was` says; a Space that no longer exists is passed over. If the
    /// Spaces can't be saved, those to be turned off are off all the same, and none is turned on.
    pub fn sound_as(&mut self, was: &SoundBefore) -> Result<(), EngineError> {
        let mut before = Vec::new();
        for (id, on) in &was.spaces {
            if let Some(r) = self.spaces.get_mut(id) {
                before.push(r.clone());
                r.protection.sound = *on;
            }
        }
        // All Spaces are saved together. If that fails, `not_kept` leaves each with the stricter of
        // the two.
        let saved = self.save();
        for r in before {
            let id = r.id.clone();
            if saved.is_err() {
                self.not_kept(&id, r);
            }
            self.sound_follows(&id);
        }
        saved?;
        // What new Spaces start with is a record of its own.
        let new_spaces = std::mem::replace(&mut self.sound.kept.new_spaces, was.new_spaces);
        let saved = self.save_sound();
        if saved.is_err() {
            self.sound.kept.new_spaces = new_spaces;
        }
        saved
    }

    /// Turns a Space's sound on or off with its speaker button, and returns which. A Space whose
    /// volume is at nothing isn't heard, so the button turns its volume up.
    pub fn toggle_sound(&mut self, id: &str) -> Result<bool, EngineError> {
        let sounding = self.running.get_mut(id).and_then(|r| r.sound.as_mut());
        let held = sounding.is_some_and(|s| std::mem::take(&mut s.held));
        let r = self
            .spaces
            .get_mut(id)
            .ok_or_else(|| EngineError::NoSuchSpace(id.into()))?;
        let on = held || !(r.protection.sound && r.volume > 0);
        if on && r.volume == 0 {
            r.volume = AUDIBLE;
        }
        self.set_sound(id, on)?;
        self.sound_follows(id);
        Ok(on)
    }

    /// Returns what *All on* or *All off* last set for new Spaces. `None`: neither was ever
    /// pressed, so new Spaces start as their kind does.
    pub fn new_spaces_sound(&self) -> Option<bool> {
        self.sound.kept.new_spaces
    }

    /// Turns one Space's sound on or off ([`Protect::Sound`]).
    pub fn set_sound(&mut self, id: &str, on: bool) -> Result<crate::Applied, EngineError> {
        self.set_protection(id, Protect::Sound(on))
    }
}

/// What every Space's sound was before *All on* or *All off*, so that it can be undone.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SoundBefore {
    /// Each Space's id, and whether its sound was on.
    spaces: Vec<(String, bool)>,
    /// What new Spaces started with.
    new_spaces: Option<bool>,
}
