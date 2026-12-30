// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests that the Mac alone decides whether a Space is heard, at once and whatever the Space does.
//!
//! The speakers here are made up: each player records how loud it was told to be, and the tests
//! send what a Space's sound card would report.
//!
//! Where it fits:
//! - The code is in `src/sound.rs`; the real player is the crate `sound-macos`.

mod common;

use common::*;
use sealedoff_engine::kinds::Kind;
use sealedoff_engine::sound::OutputNow;
use sealedoff_engine::*;
use sealedoff_hypervisor::fake::{FakeHypervisor, Sounds};
use sealedoff_hypervisor::*;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// The test's speakers. They play nothing, but keep each player's link, what the player was told,
/// and whether it lives.
#[derive(Default, Clone)]
struct Speakers(Arc<Mutex<Vec<One>>>);
/// One player as the test sees it.
struct One {
    _link: OwnedFd,
    /// Every loudness it was told, the last one at the end.
    told: Arc<Mutex<Vec<Loudness>>>,
    /// Whether the player still runs.
    lives: Arc<AtomicBool>,
}
/// The same player as the engine holds it; dropping it ends the player.
struct Told(Arc<Mutex<Vec<Loudness>>>, Arc<AtomicBool>);
impl Player for Told {
    fn set(&mut self, l: Loudness) {
        self.0.lock().unwrap().push(l);
    }
    fn alive(&mut self) -> bool {
        self.1.load(Ordering::SeqCst)
    }
}
impl Drop for Told {
    fn drop(&mut self) {
        self.1.store(false, Ordering::SeqCst);
    }
}
impl SoundHost for Speakers {
    fn play(&self, link: OwnedFd, l: Loudness) -> Result<Box<dyn Player>, PlatformError> {
        let told = Arc::new(Mutex::new(vec![l]));
        let lives = Arc::new(AtomicBool::new(true));
        self.0.lock().unwrap().push(One {
            _link: link,
            told: told.clone(),
            lives: lives.clone(),
        });
        Ok(Box::new(Told(told, lives)))
    }
}
impl Speakers {
    fn count(&self) -> usize {
        self.0.lock().unwrap().len()
    }
    fn last(&self, i: usize) -> Loudness {
        *self.0.lock().unwrap()[i]
            .told
            .lock()
            .unwrap()
            .last()
            .unwrap()
    }
    fn lives(&self, i: usize) -> bool {
        self.0.lock().unwrap()[i].lives.load(Ordering::SeqCst)
    }
    fn dies(&self, i: usize) {
        self.0.lock().unwrap()[i]
            .lives
            .store(false, Ordering::SeqCst)
    }
}

/// Reports `flags` as Space `id`'s sound card would.
fn says(sounds: &Sounds, id: &str, flags: u8) {
    sounds.lock().unwrap()[&(id.to_string(), SoundLink::State)]
        .send(&[flags])
        .unwrap();
}

/// What a player is told for a Space at full volume, before the Mac's output is known.
const ON: Loudness = Loudness {
    on: true,
    volume: 100,
    output: 0,
};

#[test]
fn sound_goes_off_and_on_at_once_and_its_volume_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let (hv, players) = (FakeHypervisor::default(), Speakers::default());
    let specs = hv.specs.clone();
    let mut m = manager_on(dir.path(), hv);
    m.set_sound_host(Arc::new(players.clone()));
    // Sound is on in a Space for money too, because sound only comes out of a Space.
    let id = m.create(Kind::Money, None).unwrap().id;
    m.start(&id).unwrap();
    assert_eq!(players.last(0), ON);
    // Turned off and on while it runs, with a volume that is kept in between.
    assert_eq!(m.set_sound(&id, false).unwrap(), Applied::Now);
    assert!(!players.last(0).on);
    assert!(!m.at_next_start(&id).1.contains(&NextStart::Sound));
    m.set_volume(&id, 40).unwrap();
    assert_eq!(m.set_sound(&id, true).unwrap(), Applied::Now);
    assert_eq!(
        players.last(0),
        Loudness {
            on: true,
            volume: 40,
            output: 0
        }
    );
    // There is nothing louder than full.
    m.set_volume(&id, 255).unwrap();
    assert_eq!(players.last(0).volume, 100);
    m.set_volume(&id, 40).unwrap();
    m.set_sound(&id, false).unwrap();
    m.lock(&id).unwrap();
    assert!(!players.lives(0), "closed, it is silent");
    // A Space whose sound is off still has its sound card, so nothing inside can tell the
    // difference.
    m.start(&id).unwrap();
    assert!(specs.lock().unwrap()[1].devices.contains(&Device::Audio));
    assert_eq!(
        players.last(1),
        Loudness {
            on: false,
            volume: 40,
            output: 0
        }
    );
    drop(m);
    let m = manager(dir.path());
    let now = m.sound_now(&id).unwrap();
    assert_eq!((now.on, now.volume, now.can), (false, 40, true));
}

#[test]
fn an_airgapped_space_has_no_card_and_nothing_gives_it_one() {
    let dir = tempfile::tempdir().unwrap();
    let (hv, players) = (FakeHypervisor::default(), Speakers::default());
    let specs = hv.specs.clone();
    let mut m = manager_on(dir.path(), hv);
    m.set_sound_host(Arc::new(players.clone()));
    let id = m.create(Kind::Vault, None).unwrap().id;
    m.sound_all(true).unwrap();
    assert!(m.set_sound(&id, true).is_err());
    m.start(&id).unwrap();
    assert!(!specs.lock().unwrap()[0].devices.contains(&Device::Audio));
    assert_eq!(players.count(), 0);
    let now = m.sound_now(&id).unwrap();
    assert!(!now.can && !now.on);
}

/// *All off* also counts for Spaces made later, and *Undo* gives back what each Space had.
#[test]
fn all_off_takes_every_space_and_new_ones_and_undo_gives_each_its_own_back() {
    let dir = tempfile::tempdir().unwrap();
    let players = Speakers::default();
    let mut m = manager(dir.path());
    m.set_sound_host(Arc::new(players.clone()));
    let work = m.create(Kind::Work, None).unwrap().id;
    let own = m.create(Kind::Personal, None).unwrap().id;
    m.set_sound(&own, false).unwrap();
    m.start(&work).unwrap();
    let before = m.sound_all(false).unwrap();
    assert!(!players.last(0).on);
    let on = |m: &SpaceManager, id: &str| m.sound_now(id).unwrap().on;
    let new = m.create(Kind::Coding, None).unwrap().id;
    assert!(!on(&m, &new));
    m.sound_as(&before).unwrap();
    assert!(players.last(0).on);
    assert!(on(&m, &work) && !on(&m, &own));
    // Pressed again, it still counts after a restart for Spaces that are made later.
    m.sound_all(false).unwrap();
    drop(m);
    let mut m = manager(dir.path());
    let later = m.create(Kind::Money, None).unwrap().id;
    assert!(!on(&m, &later) && !on(&m, &work));
}

/// What a Space's card reports is shown, each change is told once, and nothing is left of it when
/// the Space stops.
#[test]
fn what_a_space_says_is_followed_and_ends_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let hv = FakeHypervisor::default();
    let sounds = hv.sounds.clone();
    let mut m = manager_on(dir.path(), hv);
    let heard = Arc::new(Mutex::new(Vec::new()));
    let h = heard.clone();
    m.on_sound(Arc::new(move |id| h.lock().unwrap().push(id.to_string())));
    let id = m.create(Kind::Work, None).unwrap().id;
    m.start(&id).unwrap();
    // The card reports that it plays, then that it listens too.
    says(&sounds, &id, SOUND_PLAYING);
    soon("playing", || m.sound_now(&id).unwrap().playing);
    says(&sounds, &id, SOUND_PLAYING | SOUND_LISTENING);
    soon("wants", || m.sound_now(&id).unwrap().wants);
    // The same report a second time is no news.
    for _ in 0..20 {
        says(&sounds, &id, SOUND_PLAYING | SOUND_LISTENING);
    }
    says(&sounds, &id, 0);
    soon("quiet", || {
        let n = m.sound_now(&id).unwrap();
        !n.playing && !n.wants
    });
    soon("told", || heard.lock().unwrap().len() == 3);
    m.lock(&id).unwrap();
    assert!(!m.sound_now(&id).unwrap().playing);
}

#[test]
fn a_player_that_ends_is_started_again_but_not_for_ever() {
    let dir = tempfile::tempdir().unwrap();
    let players = Speakers::default();
    let mut m = manager(dir.path());
    m.set_sound_host(Arc::new(players.clone()));
    let id = m.create(Kind::Work, None).unwrap().id;
    m.start(&id).unwrap();
    m.set_volume(&id, 30).unwrap();
    let now = Instant::now();
    for i in 0..3 {
        players.dies(i);
        m.tend_sound(now);
        assert_eq!(players.count(), i + 2);
        assert_eq!(players.last(i + 1).volume, 30);
    }
    players.dies(3);
    m.tend_sound(now);
    m.tend_sound(now);
    assert_eq!(players.count(), 4);
    assert!(m.is_running(&id), "the Space goes on without sound");
}

#[test]
fn a_changed_record_leaves_every_space_silent() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let id = m.create(Kind::Work, None).unwrap().id;
    drop(m);
    let p = dir.path().join("spaces.json");
    let t = text_of(dir.path(), "spaces.json");
    std::fs::write(&p, t.replace("\"name\": \"Work\"", "\"name\": \"Wark\"")).unwrap();
    let m = manager(dir.path());
    assert!(!m.sound_now(&id).expect("still there").on);
}

/// Sound meant for headphones is never heard on speakers unless the user says so.
#[test]
fn from_headphones_to_speakers_every_open_space_is_quiet_until_told() {
    let players = Speakers::default();
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.set_sound_host(Arc::new(players.clone()));
    let speakers = OutputNow {
        id: 7,
        personal: false,
    };
    let headphones = OutputNow {
        id: 8,
        personal: true,
    };
    let other_speakers = OutputNow { id: 9, ..speakers };
    assert!(!m.output_is(Some(speakers)), "the first one known");
    let a = m.create(Kind::Work, None).unwrap().id;
    let b = m.create(Kind::Personal, None).unwrap().id;
    let c = m.create(Kind::Coding, None).unwrap().id;
    m.start(&a).unwrap();
    m.start(&b).unwrap();
    assert_eq!((players.last(0).on, players.last(0).output), (true, 7));
    assert!(!m.output_is(Some(other_speakers)), "speakers to speakers");
    assert_eq!((players.last(0).on, players.last(0).output), (true, 9));
    assert!(!m.output_is(Some(headphones)));
    assert_eq!((players.last(1).on, players.last(1).output), (true, 8));

    assert!(m.output_is(Some(speakers)));
    assert!(!players.last(0).on && !players.last(1).on);
    assert!(m.sound_now(&a).unwrap().held && m.sound_now(&a).unwrap().on);
    // Moving its volume or starting its player again does not make it heard.
    m.set_volume(&a, 80).unwrap();
    players.dies(0);
    m.tend_sound(Instant::now());
    assert!(!players.last(2).on);
    // A Space that opens after the move is heard, like any app that is opened while the speakers
    // are on.
    m.start(&c).unwrap();
    assert!(players.last(3).on);
    // The Space's own button makes only that Space heard again.
    assert!(m.toggle_sound(&b).unwrap());
    assert!(players.last(1).on && !players.last(2).on);
    m.play_here();
    assert!(players.last(2).on && !m.sound_now(&a).unwrap().held);

    // Having no output for a moment, as when a dock is unplugged, does not get around the rule.
    m.output_is(Some(headphones));
    assert!(!m.output_is(None));
    assert!(m.output_is(Some(speakers)));
    assert!(!players.last(2).on);
    // Back on headphones, everything is as it was.
    assert!(m.output_is(Some(headphones)));
    assert!(players.last(2).on && players.last(1).on);
}
