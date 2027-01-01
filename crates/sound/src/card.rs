// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The virtual sound card in every Linux Space's VM: a virtio-snd device (virtio 1.3, section
//! 5.14).
//!
//! A hostile Space reaches this code first, so it is simple and bounded. Every buffer is allocated
//! at the start, the Space can't choose a size without a limit, every number is checked before it
//! is used, and each stream only moves between the states that the standard defines.
//!
//! How it works:
//! 1. The Space's driver puts buffers in four queues. [`Card::take`] receives each: a control
//!    request, an event buffer, samples to play, or room for recorded samples.
//! 2. The owner of the card calls [`Card::advance`] as time passes. That mixes what the apps play,
//!    and fills their buffers with what the microphone hears.
//! 3. A buffer goes back to the Space when it is used up, which is how an app knows the time.
//! 4. A stream that gets no new buffers is reported to the Space as run out.
//!
//! Where it fits:
//! - `crates/hv-apple/src/sound.rs` owns the card, gives it buffers and time, and sends its sound
//!   to the player.
//! - `limiter.rs` keeps the mix within full scale, and `clock.rs` counts the frames that have
//!   passed.

use crate::{Limiter, CHANNELS, FRAME, MAX_ADVANCE};
use std::collections::VecDeque;

/// The number of streams that apps can play on. Each app has its own, and the card mixes them.
pub const OUTS: usize = 16;
/// The number of streams that apps can record from.
pub const INS: usize = 4;
pub const STREAMS: usize = OUTS + INS;
/// The virtqueues: control, event, playing, recording.
pub const QUEUES: usize = 4;
/// The most buffers held at once for each stream; Linux uses only a few.
const MAX_HELD: usize = 64;
/// The most event buffers held. The card uses one to say that a stream ran out, and it says nothing
/// about the Mac. All of them go back at a reset.
const MAX_EVENTS: usize = 256;
/// The largest buffer an app may ask for, in bytes: 341 ms.
const MAX_BUFFER: usize = 64 * 1024;
/// The length in frames of the fade when a stream stops part way: 3 ms.
const TAIL: usize = 144;
/// The delay that apps are told of, in frames, unless the Space may know the real one: 45 ms, about
/// what it is with wired headphones.
pub const USUAL_DELAY: usize = 2160;
/// How long a running stream may go without a new buffer before it counts as run out: 50 ms.
///
/// When a busy Mac has held the Space up, a whole ring of buffers can return at once. Linux can't
/// tell that from no buffer at all; it then waits forever, and the sound stops. So the card keeps
/// the last buffer of a stream until a newer one comes. If none does, it tells the Space that the
/// stream ran out, and returns the buffer once the Space has read that. By then the Space has seen
/// the buffers before it return, and counts correctly.
const LOST: usize = crate::RATE / 20;
/// If the Space does not read that event, or gave no buffer to write it in, the last buffer goes
/// back after this time: a second.
const UNREAD: usize = crate::RATE;
/// The feature bit by which the card offers that event, and the event's code.
const F_XRUNS: u32 = 1 << 4;
const XRUN: u32 = 0x1101;
/// The largest control request that is read, in bytes.
pub const MAX_CONTROL: usize = 24;

// The driver's requests (`VIRTIO_SND_R_PCM_*`).
const R_INFO: u32 = 0x0100;
const R_SET: u32 = 0x0101;
const R_PREPARE: u32 = 0x0102;
const R_RELEASE: u32 = 0x0103;
const R_START: u32 = 0x0104;
const R_STOP: u32 = 0x0105;

// The card's answers (`VIRTIO_SND_S_*`).
const OK: u32 = 0x8000;
const BAD_MSG: u32 = 0x8001;
const NOT_SUPP: u32 = 0x8002;
const IO_ERR: u32 = 0x8003;

/// The version of the form that [`Card::save`] writes.
const SAVED: u8 = 1;

/// The size in bytes of the information about one stream.
const INFO_SIZE: usize = 32;
// The only sample format and rate there are, by the standard's numbers.
const S16: u8 = 5;
const HZ_48000: u8 = 7;

/// One buffer that a Space lent to the card. Dropping it gives it back, so that happens exactly
/// once.
pub trait Element {
    /// Returns how many bytes the Space offers for reading.
    fn readable(&self) -> usize;
    /// Returns how many bytes the card may write.
    fn writable(&self) -> usize;
    /// Reads the next bytes; each byte can be read only once. Returns false if they could not be
    /// read.
    fn read(&mut self, into: &mut [u8]) -> bool;
    /// Writes the next bytes. Returns false if they could not be written.
    fn write(&mut self, from: &[u8]) -> bool;
}

/// Answers a control request with a status and what was asked for.
fn answer<E: Element>(mut e: E, status: u32, body: &[u8]) {
    if e.writable() >= 4 + body.len() {
        let _ = e.write(&status.to_le_bytes()) && (body.is_empty() || e.write(body));
    }
}

/// Completes a transfer with its status and the number of bytes of sound between the card and the
/// ear, which an app needs to keep a picture in step with the sound.
fn finish<E: Element>(mut e: E, status: u32, delay: u32) {
    let mut s = [0u8; 8];
    s[..4].copy_from_slice(&status.to_le_bytes());
    s[4..].copy_from_slice(&delay.to_le_bytes());
    let _ = e.write(&s);
}

/// The state of a stream, as the standard defines them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Idle,
    Set,
    Prepared,
    Running,
    Stopped,
}

/// A buffer of a stream that the card has not given back yet.
struct Held<E> {
    /// The buffer itself.
    element: E,
    /// The frames in it that are still to be played or filled.
    frames: usize,
}

/// One stream of an app: its state, its buffers, and the samples on their way.
struct Stream<E> {
    state: State,
    /// The largest buffer the app may give, in bytes; it is chosen when the stream is set up.
    period: usize,
    /// The buffers that are not used up yet, oldest first.
    held: VecDeque<Held<E>>,
    /// Samples that wait to be played, or that were recorded and not handed over yet.
    samples: VecDeque<i16>,
    /// How many frames the stream has run since its last buffer was used up.
    without: usize,
    /// Whether the Space was told that the stream ran out, and has not read that yet.
    told: bool,
}

impl<E: Element> Stream<E> {
    /// Notes that `frames` frames were taken from `samples` to be played, and gives back the
    /// buffers they came in. The last buffer held stays until another follows it.
    fn played(&mut self, mut frames: usize, delay: u32) {
        while let Some(h) = self.held.front_mut() {
            let took = frames.min(h.frames);
            h.frames -= took;
            frames -= took;
            if h.frames > 0 || self.held.len() == 1 {
                break;
            }
            if let Some(h) = self.held.pop_front() {
                finish(h.element, OK, delay);
            }
        }
    }

    fn new() -> Self {
        Stream {
            state: State::Idle,
            period: 0,
            held: VecDeque::with_capacity(MAX_HELD),
            samples: VecDeque::with_capacity(MAX_BUFFER / 2 + CHANNELS),
            without: 0,
            told: false,
        }
    }

    /// Returns whether the next buffer has been played completely or, for a recording stream, can
    /// be filled.
    fn ended(&self, playing: bool) -> bool {
        self.held.front().is_some_and(|h| match playing {
            true => h.frames == 0,
            false => h.frames * CHANNELS <= self.samples.len(),
        })
    }

    /// Fills the next buffer with recorded samples and gives it to the Space.
    fn hand_over(&mut self, scratch: &mut [u8]) {
        let Some(mut h) = self.held.pop_front() else {
            return;
        };
        let b = &mut scratch[..h.frames * FRAME];
        let samples = self.samples.drain(..h.frames * CHANNELS);
        for (o, v) in b.chunks_exact_mut(2).zip(samples) {
            o.copy_from_slice(&v.to_le_bytes());
        }
        let ok = h.element.write(b);
        finish(h.element, if ok { OK } else { IO_ERR }, 0);
    }

    /// Notes that the stream has not run out after all.
    fn goes_on(&mut self) {
        self.without = 0;
        self.told = false;
    }

    /// Gives back every buffer, and forgets all samples.
    fn let_go(&mut self, playing: bool) {
        self.samples.clear();
        self.goes_on();
        while let Some(h) = self.held.pop_front() {
            empty(h.element, playing, OK);
        }
    }
}

/// What the Mac needs to know about a Space's use of its sound card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Now {
    /// Whether an app's stream is running, even if it is silent: the card must then keep time.
    pub playing: bool,
    /// Whether something can be heard now or could be a second ago. This is what the user is shown:
    /// a sound server that keeps the card open, or a page whose video has ended, does not count as
    /// playing.
    pub sounding: bool,
    /// Whether an app uses the microphone. This is only the Space's claim, and gives it no right to
    /// anything.
    pub listening: bool,
}

/// The sound card of one Space.
///
/// The thread that keeps its time owns it: buffers come in through [`Card::take`], time passes
/// through [`Card::advance`], and each buffer goes back when it is done with. Nothing here waits,
/// and nothing grows with what the Space sends.
pub struct Card<E> {
    streams: Vec<Stream<E>>,
    /// Buffers in which the Space can be told that a stream ran out.
    events: Vec<E>,
    limiter: Limiter,
    /// The sum of all streams for one step, before the limiter.
    mix: Vec<i32>,
    /// Room for the bytes of one buffer.
    scratch: Vec<u8>,
    /// The faded ends of streams that stopped part way, which are still to be mixed in.
    tail: [i32; TAIL * CHANNELS],
    /// How much sound lies between the card and the ear, as apps are told, in bytes.
    delay: u32,
    /// How many more frames of silence there may be before `Now::sounding` becomes false.
    sounding: usize,
}

impl<E: Element> Default for Card<E> {
    fn default() -> Self {
        Card {
            streams: (0..STREAMS).map(|_| Stream::new()).collect(),
            events: Vec::with_capacity(MAX_EVENTS),
            limiter: Limiter::default(),
            mix: vec![0; MAX_ADVANCE * CHANNELS],
            scratch: vec![0; MAX_BUFFER],
            tail: [0; TAIL * CHANNELS],
            delay: (USUAL_DELAY * FRAME) as u32,
            sounding: 0,
        }
    }
}

/// Reads a little-endian number from a request; 0 if the request is too short.
fn u32_at(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4)
        .map_or(0, |x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]))
}

impl<E: Element> Card<E> {
    /// Returns the card's configuration space: no jacks, the number of streams, and no channel
    /// maps.
    pub fn config() -> [u8; 12] {
        let mut c = [0u8; 12];
        c[4..8].copy_from_slice(&(STREAMS as u32).to_le_bytes());
        c
    }

    /// Resets the card, because the Space asked for that or is stopping: every buffer goes back,
    /// and every stream starts again.
    pub fn reset(&mut self) {
        for (i, s) in self.streams.iter_mut().enumerate() {
            s.let_go(i < OUTS);
            s.state = State::Idle;
            s.period = 0;
        }
        self.events.clear();
        self.limiter = Limiter::default();
        self.tail.fill(0);
        self.sounding = 0;
    }

    /// Returns what the card has to remember for a pause to the disk: what each stream was doing.
    ///
    /// Every buffer is given back first, as if it had been played, or as silence. An app that was
    /// playing goes on with its next piece.
    pub fn save(&mut self) -> Vec<u8> {
        let mut out = vec![SAVED];
        for (i, s) in self.streams.iter_mut().enumerate() {
            s.let_go(i < OUTS);
            out.push(s.state as u8);
            out.extend((s.period as u32).to_le_bytes());
        }
        self.events.clear();
        self.tail.fill(0);
        self.sounding = 0;
        out
    }

    /// Restores what [`Self::save`] returned. For anything else it returns false, and the card is
    /// then like a new one.
    pub fn restore(&mut self, saved: &[u8]) -> bool {
        self.reset();
        if saved.len() != 1 + STREAMS * 5 || saved[0] != SAVED {
            return false;
        }
        for (s, b) in self.streams.iter_mut().zip(saved[1..].chunks_exact(5)) {
            let state = [
                State::Idle,
                State::Set,
                State::Prepared,
                State::Running,
                State::Stopped,
            ]
            .into_iter()
            .find(|s| *s as u8 == b[0]);
            let period = u32_at(b, 1) as usize;
            let (Some(state), true) = (state, period <= MAX_BUFFER) else {
                self.reset();
                return false;
            };
            (s.state, s.period) = (state, period);
        }
        true
    }

    /// Returns what the Space does with its card at this moment.
    pub fn now(&self) -> Now {
        let runs = |s: &[Stream<E>]| s.iter().any(|s| s.state == State::Running);
        let playing = runs(&self.streams[..OUTS]);
        Now {
            playing,
            sounding: playing && self.sounding > 0,
            listening: runs(&self.streams[OUTS..]),
        }
    }

    /// Takes one buffer that the Space put in the queue `queue`.
    pub fn take(&mut self, queue: usize, element: E) {
        match queue {
            0 => self.control(element),
            1 if self.events.len() < MAX_EVENTS => {
                self.events.push(element);
                // The Space returns an event buffer after it has read the event in it, so the last
                // buffers of streams that ran out can go back now.
                self.give_last();
            }
            2 | 3 => self.transfer(queue == 2, element),
            _ => {}
        }
    }

    /// Carries out a request from the control queue and answers it. A request that is not allowed
    /// in the stream's state is refused.
    fn control(&mut self, mut e: E) {
        let n = e.readable();
        let mut b = [0u8; MAX_CONTROL];
        if !(4..=MAX_CONTROL).contains(&n) || !e.read(&mut b[..n]) {
            return answer(e, BAD_MSG, &[]);
        }
        let (code, second) = (u32_at(&b, 0), u32_at(&b, 4) as usize);
        match code {
            // Asks which streams there are, with the first one, how many, and the size of one
            // description.
            R_INFO if n == 16 => {
                let (count, size) = (u32_at(&b, 8) as usize, u32_at(&b, 12) as usize);
                let end = second.checked_add(count);
                if size != INFO_SIZE || count == 0 || !end.is_some_and(|e| e <= STREAMS) {
                    return answer(e, BAD_MSG, &[]);
                }
                let mut out = [0u8; STREAMS * INFO_SIZE];
                for (i, o) in out.chunks_exact_mut(INFO_SIZE).take(count).enumerate() {
                    o[4..8].copy_from_slice(&F_XRUNS.to_le_bytes());
                    o[8..16].copy_from_slice(&(1u64 << S16).to_le_bytes());
                    o[16..24].copy_from_slice(&(1u64 << HZ_48000).to_le_bytes());
                    o[24] = (second + i >= OUTS) as u8;
                    o[25] = CHANNELS as u8;
                    o[26] = CHANNELS as u8;
                }
                answer(e, OK, &out[..count * INFO_SIZE])
            }
            R_SET if n == 24 => {
                let status = self.set(second, &b);
                answer(e, status, &[])
            }
            R_PREPARE..=R_STOP if n == 8 => {
                let Some(s) = self.streams.get_mut(second) else {
                    return answer(e, BAD_MSG, &[]);
                };
                // The states that the standard allows after one another.
                let next = match (code, s.state) {
                    (R_PREPARE, State::Set | State::Prepared | State::Stopped) => State::Prepared,
                    (R_RELEASE, State::Set | State::Prepared | State::Stopped) => State::Set,
                    (R_START, State::Prepared | State::Stopped) => State::Running,
                    (R_STOP, State::Running) => State::Stopped,
                    _ => return answer(e, BAD_MSG, &[]),
                };
                // On release, the buffers go back before the answer, as the standard demands.
                if code == R_RELEASE {
                    s.let_go(second < OUTS);
                }
                // When an app stops part way, its sound is faded out and not cut off.
                if code == R_STOP && second < OUTS {
                    let left = s.samples.len().min(TAIL * CHANNELS);
                    for (i, (t, v)) in self
                        .tail
                        .iter_mut()
                        .zip(s.samples.drain(..left))
                        .enumerate()
                    {
                        *t += v as i32 * (TAIL - i / CHANNELS) as i32 / TAIL as i32;
                    }
                    s.played(left / CHANNELS, self.delay);
                }
                s.state = next;
                s.goes_on();
                answer(e, OK, &[])
            }
            _ => answer(e, NOT_SUPP, &[]),
        }
    }

    /// Sets a stream's format and sizes. Only one format is accepted, and only sizes within the
    /// limits.
    fn set(&mut self, id: usize, b: &[u8]) -> u32 {
        let (buffer, period) = (u32_at(b, 8) as usize, u32_at(b, 12) as usize);
        let Some(s) = self.streams.get_mut(id) else {
            return BAD_MSG;
        };
        if s.state == State::Running {
            return BAD_MSG;
        }
        if u32_at(b, 16) & !F_XRUNS != 0
            || b[20] != CHANNELS as u8
            || b[21] != S16
            || b[22] != HZ_48000
        {
            return NOT_SUPP;
        }
        if period < MAX_ADVANCE * FRAME
            || !period.is_multiple_of(FRAME)
            || buffer < period
            || buffer > MAX_BUFFER
            || !buffer.is_multiple_of(period)
        {
            return BAD_MSG;
        }
        s.let_go(id < OUTS);
        s.period = period;
        s.state = State::Set;
        OK
    }

    /// Takes a buffer with samples to play, or one with room for recorded samples. A buffer that
    /// breaks a rule goes back at once with an error.
    fn transfer(&mut self, playing: bool, mut e: E) {
        let mut id = [0u8; 4];
        // There is no room for a status, so nothing can be answered: dropping the buffer gives it
        // back.
        if e.writable() < 8 {
            return;
        }
        if e.readable() < 4 || !e.read(&mut id) {
            return finish(e, BAD_MSG, 0);
        }
        let id = u32::from_le_bytes(id) as usize;
        if id >= STREAMS || (id < OUTS) != playing {
            return empty(e, playing, BAD_MSG);
        }
        let s = &mut self.streams[id];
        let bytes = if playing {
            e.readable()
        } else {
            e.writable() - 8
        };
        // The stream must be prepared, and the buffer must hold whole frames and no more than a
        // period.
        if matches!(s.state, State::Idle | State::Set)
            || bytes == 0
            || bytes > s.period
            || !bytes.is_multiple_of(FRAME)
        {
            return empty(e, playing, BAD_MSG);
        }
        if s.held.len() >= MAX_HELD || (playing && s.samples.len() * 2 + bytes > MAX_BUFFER) {
            return empty(e, playing, IO_ERR);
        }
        if playing {
            let b = &mut self.scratch[..bytes];
            if !e.read(b) {
                return finish(e, IO_ERR, 0);
            }
            s.samples
                .extend(b.chunks_exact(2).map(|x| i16::from_le_bytes([x[0], x[1]])));
        }
        s.held.push_back(Held {
            element: e,
            frames: bytes / FRAME,
        });
    }

    /// Lets time pass: as long as the samples in `heard` last, but at most [`MAX_ADVANCE`] frames.
    /// Apps that record get `heard`, and what the apps played is written to `played`, which has the
    /// same length.
    pub fn advance(&mut self, heard: &[i16], played: &mut [i16]) {
        let n = heard.len().min(played.len()).min(MAX_ADVANCE * CHANNELS) / CHANNELS * CHANNELS;
        let (heard, played) = (&heard[..n], &mut played[..n]);
        let mix = &mut self.mix[..n];
        mix.fill(0);
        for (i, s) in self.streams.iter_mut().enumerate() {
            if s.state != State::Running {
                continue;
            }
            if i < OUTS {
                let have = n.min(s.samples.len());
                for (m, v) in mix.iter_mut().zip(s.samples.drain(..have)) {
                    *m += v as i32;
                }
                s.played(have / CHANNELS, self.delay);
            } else {
                // If an app does not fetch its samples, the oldest are dropped, so that the card
                // never grows.
                let over = (s.samples.len() + n).saturating_sub(MAX_BUFFER / 2);
                s.samples.drain(..over.min(s.samples.len()));
                s.samples.extend(heard);
                while s.held.len() > 1 && s.ended(false) {
                    s.hand_over(&mut self.scratch);
                }
            }
        }
        // Add the faded ends of stopped streams, and keep what is left of them for the next step.
        let fades = n.min(self.tail.len());
        for (m, t) in mix.iter_mut().zip(&self.tail[..fades]) {
            *m += t;
        }
        self.tail.copy_within(fades.., 0);
        let rest = self.tail.len() - fades;
        self.tail[rest..].fill(0);
        self.limiter.run(mix, played);
        self.tell_lost(n / CHANNELS);
        // Note for how long something was heard.
        self.sounding = if played.iter().any(|v| *v != 0) {
            crate::RATE
        } else {
            self.sounding.saturating_sub(n / CHANNELS)
        };
    }

    /// Tells the Space about the streams that ran out.
    fn tell_lost(&mut self, frames: usize) {
        let mut unread = false;
        for (i, s) in self.streams.iter_mut().enumerate() {
            if s.state != State::Running || s.held.len() != 1 || !s.ended(i < OUTS) {
                s.goes_on();
                continue;
            }
            s.without += frames;
            unread |= s.told && s.without >= UNREAD;
            if s.told || s.without < LOST {
                continue;
            }
            s.told = true;
            if let Some(mut e) = self.events.pop() {
                let mut b = [0u8; 8];
                b[..4].copy_from_slice(&XRUN.to_le_bytes());
                b[4..].copy_from_slice(&(i as u32).to_le_bytes());
                let _ = e.write(&b);
            }
        }
        if unread {
            self.give_last();
        }
    }

    /// Gives back the last buffers of the streams whose Space was told that they ran out.
    fn give_last(&mut self) {
        for (i, s) in self.streams.iter_mut().enumerate() {
            if !std::mem::take(&mut s.told) || s.held.len() != 1 || !s.ended(i < OUTS) {
                continue;
            }
            s.without = 0;
            if i >= OUTS {
                s.hand_over(&mut self.scratch);
            } else if let Some(h) = s.held.pop_front() {
                finish(h.element, OK, self.delay);
            }
        }
    }

    /// Sets the delay that apps are told of, in frames.
    pub fn set_delay(&mut self, frames: usize) {
        self.delay = (frames.min(crate::RATE) * FRAME) as u32;
    }

    /// Drops what was recorded and not handed to an app yet (at *Stop*, *Mute me* and when a Space
    /// locks).
    pub fn forget_heard(&mut self) {
        for s in &mut self.streams[OUTS..] {
            s.samples.clear();
        }
    }
}

/// Gives back a buffer unused. One for recording is filled with zeros where the samples would be,
/// so that the status is where the driver reads it, and no memory of the Mac's can appear in
/// between.
fn empty<E: Element>(mut e: E, playing: bool, status: u32) {
    if !playing {
        let zeros = [0u8; 512];
        while e.writable() > 8 {
            let n = (e.writable() - 8).min(zeros.len());
            if !e.write(&zeros[..n]) {
                break;
            }
        }
    }
    finish(e, status, 0);
}
