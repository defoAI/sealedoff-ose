// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests that no Space hears the microphone without the user's yes, and every way in which a yes
//! ends.
//!
//! At most one Space listens at a time. While it does, the other Spaces are silent unless the user
//! wears headphones. The microphone and the speakers here are made up; they record when they are
//! opened and what they are told.
//!
//! Where it fits:
//! - The code is in `src/microphone.rs`; the process that opens the real microphone is the crate
//!   `listen-macos`.

mod common;

use common::{manager_on, text_of};
use sealedoff_engine::kinds::Kind;
use sealedoff_engine::microphone::{Chosen, Microphone, Muted, Question, Unheard};
use sealedoff_engine::sound::OutputNow;
use sealedoff_engine::*;
use sealedoff_hypervisor::fake::{FakeHypervisor, Sounds};
use sealedoff_hypervisor::*;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixDatagram;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// A millisecond, and below a second, for the test's clock.
const MS: Duration = Duration::from_millis(1);
const S: Duration = Duration::from_secs(1);

/// How a listener reports what it does.
type Say = Arc<dyn Fn(Ear) + Send + Sync>;

/// One listener that the engine started: the link it writes samples to, its microphone, how it
/// reports, and whether it was told to end and has ended.
#[derive(Clone)]
struct One {
    /// Where it writes the samples that the Space hears.
    link: Arc<UnixDatagram>,
    /// The microphone it was told to open; `None` is the Mac's own.
    microphone: Option<String>,
    /// How the test reports for the listener, and below whether the engine told it to end.
    say: Say,
    told_to_end: Arc<AtomicBool>,
    /// Whether its process has ended.
    gone: Arc<AtomicBool>,
}

/// The test's microphone: every listener that was started.
#[derive(Clone, Default)]
struct Ears {
    /// Every listener that was started, in order.
    all: Arc<Mutex<Vec<One>>>,
    /// When it is told to end, a listener takes its time.
    slow: Arc<AtomicBool>,
}

/// The engine's hold on a listener.
struct Handle(One, Arc<AtomicBool>);
impl Listener for Handle {
    fn end(&mut self) {
        self.0.told_to_end.store(true, Ordering::SeqCst);
        if !self.1.load(Ordering::SeqCst) {
            self.0.gone.store(true, Ordering::SeqCst);
        }
    }
    fn gone(&mut self) -> bool {
        self.0.gone.load(Ordering::SeqCst)
    }
}
impl ListenHost for Ears {
    fn listen(
        &self,
        link: OwnedFd,
        microphone: Option<&str>,
        say: Say,
    ) -> Result<Box<dyn Listener>, PlatformError> {
        let one = One {
            link: Arc::new(link.into()),
            microphone: microphone.map(Into::into),
            say,
            told_to_end: Arc::default(),
            gone: Arc::default(),
        };
        self.all.lock().unwrap().push(one.clone());
        Ok(Box::new(Handle(one, self.slow.clone())))
    }
    fn end_all(&self) {}
}
impl Ears {
    fn count(&self) -> usize {
        self.all.lock().unwrap().len()
    }
    fn last(&self) -> One {
        self.all.lock().unwrap().last().unwrap().clone()
    }
    fn open(&self) -> usize {
        let all = self.all.lock().unwrap();
        all.iter()
            .filter(|o| !o.gone.load(Ordering::SeqCst))
            .count()
    }
}

/// The test's speakers: how loud each Space's player was last told to be.
#[derive(Clone, Default)]
struct Speakers(Arc<Mutex<Vec<Arc<Mutex<Loudness>>>>>);
/// One Space's player.
struct Speaker(Arc<Mutex<Loudness>>);
impl Player for Speaker {
    fn set(&mut self, l: Loudness) {
        *self.0.lock().unwrap() = l;
    }
    fn alive(&mut self) -> bool {
        true
    }
}
impl SoundHost for Speakers {
    fn play(&self, _: OwnedFd, l: Loudness) -> Result<Box<dyn Player>, PlatformError> {
        let l = Arc::new(Mutex::new(l));
        self.0.lock().unwrap().push(l.clone());
        Ok(Box::new(Speaker(l)))
    }
}
impl Speakers {
    /// Returns whether each player is on, in the order in which the Spaces started.
    fn on(&self) -> Vec<bool> {
        let all = self.0.lock().unwrap();
        all.iter().map(|l| l.lock().unwrap().on).collect()
    }
}

/// An engine with a made-up microphone and made-up speakers, and the time as the test moves it on.
struct World {
    m: SpaceManager,
    ears: Ears,
    speakers: Speakers,
    /// The links by which the Spaces' sound cards report.
    sounds: Sounds,
    /// The time, which only the test moves on.
    now: Instant,
    _dir: tempfile::TempDir,
}

/// Makes an engine whose Mac plays on speakers.
fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let (m, sounds) = manager(dir.path());
    let mut w = World {
        m,
        ears: Ears::default(),
        speakers: Speakers::default(),
        sounds,
        now: Instant::now(),
        _dir: dir,
    };
    w.m.set_listen_host(Arc::new(w.ears.clone()));
    w.m.set_sound_host(Arc::new(w.speakers.clone()));
    w.m.output_is(Some(OutputNow {
        id: 1,
        personal: false,
    }));
    w
}

fn manager(dir: &Path) -> (SpaceManager, Sounds) {
    let hv = FakeHypervisor::default();
    let sounds = hv.sounds.clone();
    let m = manager_on(dir, hv);
    (m, sounds)
}

impl World {
    fn open(&mut self, kind: Kind) -> String {
        let id = self.m.create(kind, None).unwrap().id;
        self.m.start(&id).unwrap();
        id
    }
    /// Reports `flags` as the Space's sound card would. The engine reads that on a thread of its
    /// own.
    fn says(&mut self, id: &str, flags: u8) {
        let key = (id.to_string(), SoundLink::State);
        self.sounds.lock().unwrap()[&key].send(&[flags]).unwrap();
        let until = Instant::now() + 5 * S;
        let is = |m: &SpaceManager| {
            m.sound_now(id).is_some_and(|n| {
                n.wants == (flags & SOUND_LISTENING != 0)
                    && n.playing == (flags & SOUND_PLAYING != 0)
            })
        };
        while !is(&self.m) {
            assert!(Instant::now() < until, "never heard");
            std::thread::sleep(MS);
        }
        self.tend(Duration::ZERO);
    }
    fn wants(&mut self, id: &str) {
        self.says(id, SOUND_LISTENING);
    }
    fn lets_go(&mut self, id: &str) {
        self.says(id, 0);
    }
    fn tend(&mut self, later: Duration) {
        self.now += later;
        self.m.tend_listening(self.now);
    }
    fn question(&self) -> Option<Question> {
        self.m.microphone_question()
    }
    fn asks(&self) -> Option<String> {
        self.question().map(|q| q.space)
    }
    fn yes(&mut self) {
        let q = self.question().expect("a question");
        assert!(self.m.microphone_yes(q.number, None, self.now));
        self.tend(200 * MS);
        (self.ears.last().say)(Ear::Open);
        self.tend(MS);
        assert_eq!(self.hears().as_deref(), Some(q.space.as_str()));
    }
    fn not_now(&mut self) {
        let n = self.question().expect("a question").number;
        self.m.microphone_not_now(n, self.now);
        self.tend(Duration::ZERO);
    }
    /// Returns the Space that hears the microphone now, found out by sending a sample.
    fn hears(&self) -> Option<String> {
        if self.ears.count() == 0 {
            return None;
        }
        let one = self.ears.last();
        let _ = one.link.send(b"sample");
        let sounds = self.sounds.lock().unwrap();
        let mut b = [0u8; 16];
        sounds
            .iter()
            .filter(|((_, l), _)| *l == SoundLink::Heard)
            .find(|(_, s)| {
                s.set_nonblocking(true).unwrap();
                s.recv(&mut b).is_ok()
            })
            .map(|((id, _), _)| id.clone())
    }
}

#[test]
fn a_space_that_tries_everything_hears_nothing_without_a_yes() {
    let mut w = world();
    let work = w.open(Kind::Work);
    for i in 0..1000 {
        w.says(
            &work,
            if i % 2 == 0 {
                SOUND_LISTENING | SOUND_PLAYING
            } else {
                0
            },
        );
        w.tend(100 * MS);
    }
    w.wants(&work);
    w.tend(60 * S);
    assert_eq!((w.ears.count(), w.hears()), (0, None));
    assert_eq!(w.asks(), Some(work));
}

#[test]
fn a_yes_is_for_one_question_only() {
    let mut w = world();
    let work = w.open(Kind::Work);
    w.wants(&work);
    let old = w.question().unwrap().number;
    w.lets_go(&work);
    assert_eq!(w.question(), None, "it asks no longer");
    w.wants(&work);
    assert!(
        !w.m.microphone_yes(old, None, w.now),
        "a click meant for the last one"
    );
    assert!(!w.m.microphone_yes(old + 99, None, w.now));
    assert_eq!(w.ears.count(), 0);
    w.yes();
    assert!(!w.m.microphone_yes(old + 1, None, w.now), "used up");
    assert_eq!(w.ears.count(), 1);
}

#[test]
fn others_are_quiet_before_the_microphone_opens_and_until_it_is_closed() {
    let mut w = world();
    let work = w.open(Kind::Work);
    let personal = w.open(Kind::Personal);
    w.says(&personal, SOUND_PLAYING);
    w.wants(&work);
    let q = w.question().unwrap();
    assert_eq!(q.quiets, std::slice::from_ref(&personal));
    assert_eq!(w.speakers.on(), [true, true]);
    assert!(w.m.microphone_yes(q.number, None, w.now));
    assert_eq!(w.speakers.on(), [true, false]);
    let n = w.m.listening_now().unwrap();
    assert!(!n.open && n.others_quiet, "shown before it opens");
    w.tend(100 * MS);
    assert_eq!(w.ears.count(), 0, "not before the others have faded");
    w.tend(60 * MS);
    assert_eq!(w.ears.count(), 1);
    // A Space that opens meanwhile is silent too.
    w.open(Kind::Coding);
    assert_eq!(w.speakers.on(), [true, false, false]);
    assert!(w.m.keep_playing());
    assert_eq!(w.speakers.on(), [true, true, true]);
    w.m.stop_listening();
    w.lets_go(&work);
    w.wants(&work);
    w.yes();
    assert_eq!(w.speakers.on(), [true, false, false], "for that time only");
    // On headphones, the microphone can't pick up what the other Spaces play.
    w.m.output_is(Some(OutputNow {
        id: 2,
        personal: true,
    }));
    assert_eq!(w.speakers.on(), [true, true, true]);
}

#[test]
fn nothing_keeps_playing_beside_a_space_that_hides_its_owner() {
    let mut w = world();
    let work = w.open(Kind::Work);
    let private = w.open(Kind::Other);
    w.m.set_internet(
        &private,
        appliances::Internet::Through(vec![appliances::ApplianceKind::Tor]),
    )
    .unwrap();
    w.wants(&private);
    let tells = w.question().unwrap().voice_tells;
    assert!(tells, "Tor hides who its owner is; a voice tells");
    w.not_now();
    w.wants(&work);
    w.yes();
    assert!(!w.m.keep_playing());
    assert!(!w.m.listening_now().unwrap().may_keep_playing);
}

/// However listening ends, the microphone is closed, the link carries nothing, and a new yes is
/// needed.
#[test]
fn every_way_it_ends_closes_the_microphone_and_the_link() {
    type End = fn(&mut World, &str);
    // Each way: its name, and how to make it happen.
    let ways: [(&str, End); 7] = [
        ("stop", |w, _| w.m.stop_listening()),
        ("block", |w, id| {
            w.m.set_microphone(id, Microphone::Block).unwrap()
        }),
        ("the Mac locks", |w, _| w.m.mac_locked()),
        ("the Space stops", |w, id| w.m.lock(id).unwrap()),
        ("every Space stops", |w, _| w.m.lock_all().unwrap()),
        ("its app lets go", |w, id| {
            w.lets_go(id);
            w.tend(6 * S);
        }),
        ("macOS says no", |w, _| {
            (w.ears.last().say)(Ear::Refused);
            w.tend(MS);
        }),
    ];
    for (how, end) in ways {
        // A Space listens, and then it ends.
        let mut w = world();
        let work = w.open(Kind::Work);
        w.wants(&work);
        w.yes();
        end(&mut w, &work);
        assert_eq!(w.m.listening_now(), None, "{how}");
        assert!(w.ears.last().told_to_end.load(Ordering::SeqCst), "{how}");
        assert_eq!((w.hears(), w.ears.open()), (None, 0), "{how}");
        // It does not start again by itself.
        w.tend(600 * S);
        assert_eq!(w.ears.count(), 1, "{how}");
        assert_eq!(w.question(), None, "{how}: it has to start again to ask");
    }
}

#[test]
fn after_the_macs_lock_it_asks_only_when_its_app_starts_again() {
    let mut w = world();
    let work = w.open(Kind::Work);
    w.wants(&work);
    assert!(w.question().is_some());
    w.m.mac_locked();
    w.tend(S);
    assert_eq!(w.question(), None);
    w.lets_go(&work);
    w.wants(&work);
    assert_eq!(w.asks(), Some(work));
}

#[test]
fn muted_the_microphone_is_closed_and_the_same_yes_goes_on() {
    let mut w = world();
    let work = w.open(Kind::Work);
    w.open(Kind::Personal);
    w.wants(&work);
    w.yes();
    w.m.mute_me();
    assert_eq!((w.ears.open(), w.hears()), (0, None), "the Mac's dot goes");
    assert_eq!(w.m.listening_now().unwrap().muted, Some(Muted::ByOwner));
    assert_eq!(w.speakers.on(), [true, true], "nobody hears the others");
    w.tend(60 * S);
    assert_eq!(w.ears.count(), 1);
    w.m.unmute_me(None, w.now);
    assert_eq!(w.speakers.on(), [true, false]);
    assert_eq!(w.ears.count(), 1, "the others fade first");
    w.tend(200 * MS);
    assert_eq!((w.ears.count(), w.hears()), (2, Some(work)));
}

/// If the user's chosen microphone is unplugged, the Space is muted. Another one is used only after
/// the user says so.
#[test]
fn unplugged_is_muted_and_never_another_microphone() {
    let mut w = world();
    let work = w.open(Kind::Work);
    let desk = Chosen {
        id: "desk".into(),
        name: "Desk microphone".into(),
    };
    w.m.choose_microphone(Some(desk), Some("desk".into()), w.now)
        .unwrap();
    w.wants(&work);
    let n = w.question().unwrap().number;
    assert!(w.m.microphone_yes(n, Some("desk".into()), w.now));
    w.tend(200 * MS);
    assert_eq!(w.ears.last().microphone.as_deref(), Some("desk"));
    // The microphone is unplugged.
    (w.ears.last().say)(Ear::Gone);
    w.tend(MS);
    assert_eq!(w.m.listening_now().unwrap().muted, Some(Muted::Gone));
    w.tend(600 * S);
    assert_eq!((w.ears.count(), w.hears()), (1, None));
    // Choosing another microphone turns nothing on.
    w.m.choose_microphone(None, None, w.now).unwrap();
    w.tend(S);
    assert_eq!(w.ears.count(), 1);
    // The user turns it on again, now with the Mac's own microphone.
    w.m.unmute_me(None, w.now);
    w.tend(200 * MS);
    assert_eq!(w.ears.last().microphone, None);
    assert_eq!(w.hears(), Some(work));
}

#[test]
fn a_listener_that_ends_without_a_word_is_a_mute_not_a_restart() {
    let mut w = world();
    let work = w.open(Kind::Work);
    w.wants(&work);
    w.yes();
    w.ears.last().gone.store(true, Ordering::SeqCst);
    w.tend(S);
    assert_eq!(w.m.listening_now().unwrap().muted, Some(Muted::Failed));
    w.tend(60 * S);
    assert_eq!(w.ears.count(), 1);
}

#[test]
fn a_call_that_reconnects_is_the_same_time_once() {
    let mut w = world();
    let work = w.open(Kind::Work);
    w.wants(&work);
    w.yes();
    w.tend(20 * S);
    w.lets_go(&work);
    assert!(w.m.listening_now().unwrap().paused);
    assert_eq!((w.ears.open(), w.hears()), (0, None), "closed meanwhile");
    w.tend(3 * S);
    w.wants(&work);
    w.tend(200 * MS);
    assert_eq!(w.hears(), Some(work.clone()));
    // The second time is a new question.
    w.lets_go(&work);
    assert_eq!(w.m.listening_now(), None);
    w.wants(&work);
    assert_eq!(w.asks(), Some(work.clone()));
    // A call that listened only for a moment is a new question too.
    w.yes();
    w.lets_go(&work);
    assert_eq!(w.m.listening_now(), None);
    // So is a call that comes back too late.
    w.wants(&work);
    w.yes();
    w.tend(20 * S);
    w.lets_go(&work);
    w.tend(6 * S);
    w.wants(&work);
    assert_eq!(w.asks(), Some(work));
}

/// When the user lets a second Space listen in place of the first, the second waits until the first
/// listener's process is gone.
#[test]
fn one_space_at_a_time_and_the_first_is_gone_before_the_second_opens() {
    let mut w = world();
    let work = w.open(Kind::Work);
    let personal = w.open(Kind::Personal);
    w.wants(&work);
    w.yes();
    w.wants(&personal);
    // The question names the Space that would lose the microphone.
    let q = w.question().unwrap();
    assert_eq!(
        (q.space.clone(), q.instead_of),
        (personal.clone(), Some(work.clone()))
    );
    assert_eq!(w.hears(), Some(work.clone()), "asking changes nothing");
    // Said yes, but the first listener takes its time to end.
    w.ears.slow.store(true, Ordering::SeqCst);
    assert!(w.m.microphone_yes(q.number, None, w.now));
    let first = w.ears.last();
    assert!(first.told_to_end.load(Ordering::SeqCst));
    assert_eq!(w.hears(), None, "its link is cut though it lingers");
    w.tend(10 * S);
    assert_eq!(
        w.ears.count(),
        1,
        "nothing opens while it might still listen"
    );
    // It has ended now.
    first.gone.store(true, Ordering::SeqCst);
    w.tend(MS);
    assert_eq!((w.ears.count(), w.hears()), (2, Some(personal)));
    w.tend(S);
    assert_eq!(
        w.question(),
        None,
        "the first asks again only when it starts again"
    );
}

/// After each *Not now*, the Space must wait longer before it is asked about again. After the third
/// it is not asked about any more until the user or a new start changes that.
#[test]
fn refused_again_and_again_it_waits_longer_and_then_for_good() {
    let mut w = world();
    let work = w.open(Kind::Work);
    // Has the app start again, and returns whether that brings a question.
    let again = |w: &mut World| {
        w.lets_go(&work);
        w.wants(&work);
        w.asks().is_some()
    };
    w.wants(&work);
    w.not_now();
    assert!(!again(&mut w));
    w.tend(6 * S);
    assert!(again(&mut w));
    w.not_now();
    w.tend(6 * S);
    assert!(!again(&mut w));
    w.tend(30 * S);
    assert!(again(&mut w));
    w.not_now();
    w.tend(3600 * S);
    assert!(!again(&mut w));
    // The user presses *Ask me*, or the Space starts anew.
    w.m.set_microphone(&work, Microphone::Ask).unwrap();
    assert!(again(&mut w));
    w.not_now();
    w.m.lock(&work).unwrap();
    w.m.start(&work).unwrap();
    w.wants(&work);
    assert_eq!(w.asks(), Some(work));
}

/// If the user pressed *Not now* by mistake, the user can still allow it without the app starting
/// again.
#[test]
fn a_refused_space_is_asked_about_again_at_its_owners_press() {
    let mut w = world();
    let work = w.open(Kind::Work);
    let money = w.open(Kind::Money);
    assert!(!w.m.microphone_ask(&work), "it wants nothing");
    w.wants(&work);
    w.not_now();
    assert_eq!(w.m.unheard(&work), Some(Unheard::Refused));
    assert!(w.m.microphone_ask(&work));
    assert_eq!(w.m.unheard(&work), None);
    w.yes();
    w.m.stop_listening();
    assert_eq!(w.m.unheard(&work), Some(Unheard::Refused));
    w.wants(&money);
    assert_eq!(w.m.unheard(&money), Some(Unheard::Blocked));
    assert!(!w.m.microphone_ask(&money));
    assert_eq!(w.question(), None);
}

#[test]
fn what_each_kind_starts_with_and_who_never_has_one() {
    let mut w = world();
    for (kind, starts) in [
        (Kind::Work, Some(Microphone::Ask)),
        (Kind::Personal, Some(Microphone::Ask)),
        (Kind::Coding, Some(Microphone::Ask)),
        (Kind::Other, Some(Microphone::Ask)),
        (Kind::Money, Some(Microphone::Block)),
        (Kind::Incognito, Some(Microphone::Block)),
        (Kind::Vault, None),
    ] {
        let id = w.m.create(kind, None).unwrap().id;
        assert_eq!(w.m.microphone(&id), starts, "{kind:?}");
        assert_eq!(
            w.m.set_microphone(&id, Microphone::Ask).is_ok(),
            starts.is_some()
        );
    }
}

#[test]
fn a_blocked_space_asks_nothing_and_its_tries_are_one_line_an_hour() {
    let mut w = world();
    let money = w.open(Kind::Money);
    let tried = |w: &World| {
        let f = w.m.activity(0);
        f.iter().filter(|e| e.key == "feed.mic.tried").count()
    };
    for _ in 0..20 {
        w.wants(&money);
        assert_eq!(w.question(), None);
        w.lets_go(&money);
    }
    assert_eq!(tried(&w), 1);
    w.tend(3601 * S);
    w.wants(&money);
    assert_eq!((tried(&w), w.ears.count()), (2, 0));
}

#[test]
fn a_changed_record_means_block() {
    let dir = tempfile::tempdir().unwrap();
    let (mut m, _) = manager(dir.path());
    let id = m.create(Kind::Work, None).unwrap().id;
    m.set_microphone(&id, Microphone::Ask).unwrap();
    drop(m);
    let p = dir.path().join("spaces.json");
    let t = text_of(dir.path(), "spaces.json");
    std::fs::write(&p, t.replace("\"name\": \"Work\"", "\"name\": \"Wark\"")).unwrap();
    let (m, _) = manager(dir.path());
    assert_eq!(m.microphone(&id), Some(Microphone::Block));
}

/// A yes, a stop, a mute, a lock, a swap and everything a Space reports come in any order. There is
/// at most one listener, and only for the Space to which the user last said yes.
#[test]
fn any_order_of_events_keeps_one_listener_for_the_last_yes() {
    std::thread::scope(|s| {
        for seed in [
            0x9e37_79b9_7f4a_7c15,
            0xd1b5_4a32_d192_ed03,
            0xa076_1d64_78bd_642f,
            42,
        ] {
            s.spawn(move || any_order(seed));
        }
    });
}

/// Plays 750 random events, drawn from `seed`, on three Spaces, and checks the rule after each.
fn any_order(mut seed: u64) {
    let mut w = world();
    let ids = [
        w.open(Kind::Work),
        w.open(Kind::Personal),
        w.open(Kind::Coding),
    ];
    // Random numbers from the seed.
    let mut roll = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    // The Space that the user last said yes to, as the test keeps track of it.
    let mut allowed: Option<String> = None;
    let mut opened = 0;
    for step in 0..750 {
        let id = ids[roll(3) as usize].clone();
        // Do one thing at random.
        match roll(12) {
            0..=2 => w.wants(&id),
            3 => w.lets_go(&id),
            4..=6 => {
                if let Some(q) = w.question() {
                    if w.m.microphone_yes(q.number, None, w.now) {
                        allowed = Some(q.space);
                    }
                }
            }
            7 => {
                w.m.stop_listening();
                allowed = None;
            }
            8 => w.m.mute_me(),
            9 => w.m.unmute_me(None, w.now),
            10 => {
                w.m.mac_locked();
                allowed = None;
            }
            _ => {
                w.m.lock(&id).unwrap();
                w.m.start(&id).unwrap();
                if allowed.as_ref() == Some(&id) {
                    allowed = None;
                }
            }
        }
        // Let some time pass, then check the rule.
        w.tend(Duration::from_millis(roll(400)));
        assert!(w.ears.open() <= 1, "step {step}");
        let hears = w.hears();
        opened += hears.is_some() as u32;
        if let Some(h) = &hears {
            assert_eq!(Some(h), allowed.as_ref(), "step {step}");
            assert!(w.m.listening_now().is_some(), "step {step}: unseen");
        }
    }
    assert!(opened > 25, "it did listen: {opened}");
}

/// An assistant that sets the microphone's setting to what it already is changes nothing, and *Not
/// now* still counts.
#[test]
fn a_setting_given_as_it_is_does_not_ask_again() {
    use sealedoff_engine::assistants::Wanted;
    let mut w = world();
    let work = w.open(Kind::Work);
    w.wants(&work);
    w.not_now();
    w.tend(60 * S);
    let before = format!("{:?}", w.asks());
    let same = Wanted {
        microphone: Some(Microphone::Ask),
        ..Default::default()
    };
    let agreed = w.m.would_change(&work, &same, false).unwrap();
    assert!(agreed.is_empty());
    w.m.change_as(&work, &same, &agreed, false).unwrap();
    w.tend(MS);
    assert_eq!(format!("{:?}", w.asks()), before);
}
