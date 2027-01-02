// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks the sound card with a Space that behaves, and with one that does its worst.
//!
//! The test takes the place of the Space's driver: it puts buffers in the queues and looks at what
//! comes back.
//!
//! Where it fits:
//! - Tests `src/card.rs`, with the limiter inside it.

use sealedoff_sound::card::{Card, Element, Now, INS, OUTS, STREAMS};
use sealedoff_sound::{FRAME, MAX_ADVANCE};
use std::cell::RefCell;
use std::rc::Rc;

/// A buffer of the Space. When the card gives it back, what the card wrote is added to `back`.
struct Buf {
    /// What the card can read, and in `at` how far it has read.
    read: Vec<u8>,
    at: usize,
    /// How many bytes the card may still write.
    room: usize,
    /// What the card wrote.
    wrote: Vec<u8>,
    back: Rc<RefCell<Vec<Vec<u8>>>>,
}
impl Element for Buf {
    fn readable(&self) -> usize {
        self.read.len() - self.at
    }
    fn writable(&self) -> usize {
        self.room - self.wrote.len()
    }
    fn read(&mut self, into: &mut [u8]) -> bool {
        if into.len() > self.readable() {
            return false;
        }
        into.copy_from_slice(&self.read[self.at..self.at + into.len()]);
        self.at += into.len();
        true
    }
    fn write(&mut self, from: &[u8]) -> bool {
        if from.len() > self.writable() {
            return false;
        }
        self.wrote.extend_from_slice(from);
        true
    }
}
impl Drop for Buf {
    fn drop(&mut self) {
        self.back.borrow_mut().push(std::mem::take(&mut self.wrote));
    }
}

/// A Space with its sound card, and the buffers that the card gave back.
#[derive(Default)]
struct Space {
    card: Card<Buf>,
    back: Rc<RefCell<Vec<Vec<u8>>>>,
}
impl Space {
    /// Puts a buffer in a queue: `read` for the card to read, and `room` bytes for it to write.
    fn give(&mut self, queue: usize, read: Vec<u8>, room: usize) {
        let back = self.back.clone();
        self.card.take(
            queue,
            Buf {
                read,
                at: 0,
                room,
                wrote: vec![],
                back,
            },
        );
    }
    /// Sends a control request and returns the card's answer.
    fn ask(&mut self, words: &[u32], room: usize) -> Vec<u8> {
        self.give(
            0,
            words.iter().flat_map(|w| w.to_le_bytes()).collect(),
            room,
        );
        self.back.borrow_mut().pop().expect("an answer")
    }
    /// Sends a control request and returns the status.
    fn code(&mut self, words: &[u32]) -> u32 {
        let a = self.ask(words, 4);
        u32::from_le_bytes(a[..4].try_into().unwrap())
    }
    /// Sets stream `id` to the one allowed format, with buffers of `period` bytes.
    fn set(&mut self, id: u32, period: usize) -> u32 {
        self.code(&[0x101, id, 4 * period as u32, period as u32, 0, 0x0007_0502])
    }
    /// Sets up stream `id` and starts it.
    fn run(&mut self, id: u32, period: usize) {
        assert_eq!(self.set(id, period), 0x8000);
        assert_eq!(self.code(&[0x102, id]), 0x8000);
        assert_eq!(self.code(&[0x104, id]), 0x8000);
    }
    /// Gives the card `frames` frames to play, all of them `value`.
    fn play(&mut self, id: u32, value: i16, frames: usize) {
        let mut b = id.to_le_bytes().to_vec();
        (0..frames * 2).for_each(|_| b.extend(value.to_le_bytes()));
        self.give(2, b, 8);
    }
    /// Gives the card room for `frames` recorded frames.
    fn listen(&mut self, id: u32, frames: usize) {
        self.give(3, id.to_le_bytes().to_vec(), frames * FRAME + 8);
    }
    /// Lets 10 ms pass in which the microphone hears `heard`. Returns what was played.
    fn step(&mut self, heard: i16) -> Vec<i16> {
        let mut out = vec![0; MAX_ADVANCE * 2];
        self.card.advance(&[heard; MAX_ADVANCE * 2], &mut out);
        out
    }
    /// Returns how many buffers the card gave back.
    fn returned(&self) -> usize {
        self.back.borrow().len()
    }
}
/// The size in bytes of a buffer of 20 ms.
const PERIOD: usize = 960 * FRAME;

#[test]
fn it_says_what_streams_there_are_and_refuses_to_be_asked_for_more() {
    let mut s = Space::default();
    let a = s.ask(&[0x100, 0, STREAMS as u32, 32], 4 + STREAMS * 32);
    assert_eq!(a.len(), 4 + STREAMS * 32);
    assert_eq!(
        (0..STREAMS).filter(|i| a[4 + i * 32 + 24] == 1).count(),
        INS
    );
    for bad in [
        [0x100, 0, STREAMS as u32 + 1, 32],
        [0x100, u32::MAX, 2, 32],
        [0x100, 1, u32::MAX, 32],
        [0x100, 0, 1, u32::MAX],
        [0x100, 0, 0, 32],
    ] {
        assert_eq!(s.code(&bad), 0x8001);
    }
}

#[test]
fn two_apps_are_added_up_and_each_buffer_goes_back_when_it_is_played() {
    let mut s = Space::default();
    s.run(0, PERIOD);
    s.run(5, PERIOD);
    assert_eq!(
        s.card.now(),
        Now {
            playing: true,
            ..Now::default()
        }
    );
    s.play(0, 1000, 960);
    s.play(5, 200, 960);
    s.step(0);
    assert_eq!(s.returned(), 0, "half played");
    let out = s.step(0);
    assert_eq!(out[400], 1200);
    assert_eq!(s.returned(), 0, "the last piece waits for a newer one");
    s.play(0, 1000, 960);
    s.play(5, 200, 960);
    s.step(0);
    assert_eq!(s.returned(), 2);
    let ok = &s.back.borrow()[0];
    assert_eq!(ok[..4], 0x8000u32.to_le_bytes());
    assert_ne!(ok[4..], [0; 4], "it says how far the ear is");
}

#[test]
fn it_plays_for_its_owner_only_while_it_can_be_heard() {
    let mut s = Space::default();
    s.run(0, PERIOD);
    s.play(0, 0, 960);
    s.step(0);
    s.step(0);
    assert!(s.card.now().playing && !s.card.now().sounding, "silence");
    s.play(0, 500, 960);
    s.step(0);
    assert!(s.card.now().sounding);
    for _ in 0..90 {
        s.step(0);
    }
    assert!(s.card.now().sounding, "a pause between two notes");
    for _ in 0..20 {
        s.step(0);
    }
    assert!(!s.card.now().sounding && s.card.now().playing);
}

#[test]
fn a_loud_mix_is_held_and_never_wraps() {
    let mut s = Space::default();
    for id in 0..OUTS as u32 {
        s.run(id, PERIOD);
        s.play(id, i16::MAX, 960);
    }
    let out = [s.step(0), s.step(0)].concat();
    let peak = out.iter().copied().max().unwrap();
    assert!((28_000..=29_300).contains(&peak), "{peak}");
    assert!(out.iter().all(|v| *v >= 0));
}

#[test]
fn what_it_hears_is_what_it_was_given_and_the_status_is_after_it() {
    let mut s = Space::default();
    s.run(OUTS as u32, PERIOD);
    assert!(s.card.now().listening);
    s.listen(OUTS as u32, 960);
    s.listen(OUTS as u32, 960);
    s.step(0);
    s.step(77);
    let b = s.back.borrow().last().unwrap().clone();
    assert_eq!(b.len(), PERIOD + 8);
    assert!(b[..PERIOD / 2].iter().all(|x| *x == 0));
    assert_eq!(b[PERIOD / 2..PERIOD / 2 + 2], 77i16.to_le_bytes());
    assert_eq!(b[PERIOD..PERIOD + 4], 0x8000u32.to_le_bytes());
}

#[test]
fn nothing_heard_before_is_left_after_forgetting_or_starting_again() {
    let mut s = Space::default();
    let id = OUTS as u32;
    s.run(id, PERIOD);
    s.step(99);
    s.card.forget_heard();
    s.listen(id, 960);
    s.listen(id, 960);
    s.step(0);
    s.step(0);
    assert!(s.back.borrow()[0][..PERIOD].iter().all(|x| *x == 0));
    s.step(99);
    assert_eq!(s.code(&[0x105, id]), 0x8000);
    s.listen(id, 960);
    assert_eq!(s.code(&[0x103, id]), 0x8000);
    let b = s.back.borrow().last().unwrap().clone();
    assert_eq!(b.len(), PERIOD + 8, "status where the driver reads it");
    assert!(b[..PERIOD].iter().all(|x| *x == 0));
    s.run(id, PERIOD);
    s.listen(id, 960);
    s.listen(id, 960);
    s.step(0);
    s.step(0);
    assert!(s.back.borrow().last().unwrap()[..PERIOD]
        .iter()
        .all(|x| *x == 0));
}

#[test]
fn no_stream_skips_a_step_and_only_one_format_is_taken() {
    let mut s = Space::default();
    assert_eq!(s.code(&[0x104, 0]), 0x8001, "started before it is set");
    assert_eq!(s.code(&[0x102, 0]), 0x8001);
    assert_eq!(s.code(&[0x104, STREAMS as u32]), 0x8001);
    assert_eq!(s.code(&[0x101, 0, 15360, 3840, 0, 0x0006_0502]), 0x8002);
    assert_eq!(s.code(&[0x101, 0, 15360, 3840, 0, 0x0007_0501]), 0x8002);
    for (buffer, period) in [
        (0, 0),
        (1 << 30, 3840),
        (3840, 7680),
        (4000, 3840),
        (3840, 960),
    ] {
        assert_eq!(s.code(&[0x101, 0, buffer, period, 0, 0x0007_0502]), 0x8001);
    }
    s.run(0, PERIOD);
    assert_eq!(s.set(0, PERIOD), 0x8001, "set while it runs");
    assert_eq!(s.code(&[0x999]), 0x8002);
}

#[test]
fn a_step_never_returns_two_buffers_of_one_stream() {
    let mut s = Space::default();
    let small = MAX_ADVANCE * FRAME;
    s.run(0, small);
    for _ in 0..5 {
        s.play(0, 1, MAX_ADVANCE);
    }
    for want in 1..=4 {
        s.step(0);
        assert_eq!(s.returned(), want);
    }
}

/// When four buffers come back at once, Linux takes that for none and stays silent for good, as
/// happens after some minutes of music on a busy Mac. So the last buffer only goes back when Linux
/// has read that the stream ran out.
#[test]
fn a_stream_that_ran_out_is_told_before_its_last_piece_goes_back() {
    for id in [0, OUTS as u32] {
        let mut s = Space::default();
        s.run(id, PERIOD);
        s.give(1, vec![], 8);
        for _ in 0..4 {
            match id {
                0 => s.play(0, 1, 960),
                _ => s.listen(id, 960),
            }
        }
        for _ in 0..11 {
            s.step(0);
        }
        assert_eq!(s.returned(), 3, "all but the last");
        s.step(0);
        assert_eq!(s.returned(), 4, "told");
        let told = s.back.borrow()[3].clone();
        assert_eq!(told[..4], 0x1101u32.to_le_bytes());
        assert_eq!(told[4..], id.to_le_bytes());
        for _ in 0..20 {
            s.step(0);
        }
        assert_eq!(s.returned(), 4, "told once, and not read yet");
        s.give(1, vec![], 8);
        assert_eq!(s.returned(), 5, "read: the last piece goes back");
        assert!(s.back.borrow()[4].len() >= 8);
    }
}

/// An app that has played to its end waits for its last buffer, which goes back even if the Space
/// gave no buffer in which to tell it that the stream ran out.
#[test]
fn the_last_piece_goes_back_within_about_a_second_whatever_the_space_does() {
    let mut s = Space::default();
    s.run(0, PERIOD);
    s.play(0, 1, 960);
    for _ in 0..90 {
        s.step(0);
    }
    assert_eq!(s.returned(), 0);
    for _ in 0..20 {
        s.step(0);
    }
    assert_eq!(s.returned(), 1);
}

/// The end that is faded out at a pause counts as played, so its buffer goes back too, however
/// often an app pauses.
#[test]
fn a_paused_app_gets_its_last_piece_back_too() {
    for pauses in [1, 50] {
        let mut s = Space::default();
        s.run(0, PERIOD);
        for _ in 0..pauses {
            s.play(0, 1, 960);
            s.step(0);
            assert_eq!(s.code(&[0x105, 0]), 0x8000);
            assert_eq!(s.code(&[0x104, 0]), 0x8000);
            for _ in 0..4 {
                s.step(0);
            }
        }
        for _ in 0..110 {
            s.step(0);
        }
        assert_eq!(s.returned(), pauses, "{pauses} pauses");
    }
}

/// A Space does its worst: every buffer still comes back exactly once, and nothing panics.
#[test]
fn rubbish_from_a_space_never_hurts() {
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut rnd = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut s = Space::default();
    let mut given = 0;
    for _ in 0..200_000 {
        given += 1;
        let pick =
            |r: u64| [0, 1, 4, 8, 32, 3840, 7680, 15360, u32::MAX, 0x0007_0502][r as usize % 10];
        match rnd() % 10 {
            0..=4 => {
                let code = 0x100 + (rnd() % 7) as u32;
                let mut w = vec![code, (rnd() % 22) as u32];
                match code {
                    0x100 => w.extend([(rnd() % 22) as u32, 32]),
                    0x101 if rnd() % 3 > 0 => w.extend([15360, 3840, 0, 0x0007_0502]),
                    0x101 => w.extend([pick(rnd()), pick(rnd()), pick(rnd()), pick(rnd())]),
                    _ => {}
                }
                if rnd() % 20 == 0 {
                    w.truncate(rnd() as usize % 7);
                }
                let b = w.iter().flat_map(|x| x.to_le_bytes()).collect();
                s.give(0, b, (rnd() % 700) as usize);
            }
            q => {
                let queue = (q % 5) as usize;
                let len = [0, 3, 4, 6, 1924, 3844, 3845, 70_000][rnd() as usize % 8];
                let mut b: Vec<u8> = (0..len).map(|i| i as u8).collect();
                if len >= 4 {
                    b[..4].copy_from_slice(&((rnd() % 22) as u32).to_le_bytes());
                }
                let room = [0, 7, 8, 9, 1928, 3848, 70_000][rnd() as usize % 7];
                s.give(queue, b, room);
            }
        }
        if rnd() % 4 == 0 {
            s.step(rnd() as i16);
        }
        if rnd() % 5000 == 0 {
            s.card.reset();
            assert_eq!(s.returned(), given);
            assert_eq!(s.card.now(), Now::default());
        }
    }
    s.card.reset();
    assert_eq!(s.returned(), given);
}

/// Every buffer goes back before the memory is saved, and an app that was playing goes on with its
/// next piece once the Space is resumed.
#[test]
fn a_paused_space_gets_every_buffer_back_and_plays_on() {
    let mut s = Space::default();
    s.run(0, PERIOD);
    s.run(OUTS as u32, PERIOD);
    s.play(0, 1000, 960);
    s.play(0, 1000, 960);
    s.listen(OUTS as u32, 960);
    s.step(0);
    let saved = s.card.save();
    assert_eq!(s.returned(), 3, "each once");
    let mut back = Space::default();
    assert!(back.card.restore(&saved));
    assert!(back.card.now().playing && back.card.now().listening);
    back.play(0, 1000, 960);
    assert_eq!(back.step(0)[400], 1000, "nothing asked for again");
}

/// Anything that no card has saved is refused, and the card is then like a new one.
#[test]
fn what_no_card_saved_leaves_the_card_as_new() {
    let mut s = Space::default();
    s.run(0, PERIOD);
    let good = s.card.save();
    let mut bad = vec![
        vec![],
        good[..good.len() - 1].to_vec(),
        [&good[..], &[0]].concat(),
    ];
    for (at, v) in [(0, 9), (1, 77), (5, 255)] {
        let mut b = good.clone();
        b[at] = v;
        bad.push(b);
    }
    for b in bad {
        s.run(1, PERIOD);
        assert!(!s.card.restore(&b), "{b:?}");
        assert_eq!(s.card.now(), Now::default());
    }
}
