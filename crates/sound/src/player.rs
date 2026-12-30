// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Plays the sound of one Space on the Mac's audio thread.
//!
//! The Space's sound card and the Mac's device are never quite equally fast. So a small stock of
//! frames is kept ready, and the resampler's speed is adjusted slightly to keep that stock at its
//! size. If sound runs short all the same, the gap is faded and the stock is made larger.
//!
//! After it is made, nothing here allocates, locks or waits, because it runs on the audio thread.
//!
//! How it works:
//! 1. The thread that reads the link puts samples in a [`Ring`].
//! 2. The audio thread calls [`Player::render`], which takes them out, resamples them, and applies
//!    the volume and the fades.
//!
//! Where it fits:
//! - Used by `crates/sound-macos/src/play.rs`, in the process that plays one Space. The samples
//!   arrive over `link.rs`.

use crate::{Resampler, CHANNELS, RATE};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

/// How many frames are kept ready: 30 ms.
const READY_FRAMES: usize = RATE * 30 / 1000;
/// The most frames kept ready, after sound has run short: 80 ms.
const MOST_READY: usize = RATE * 80 / 1000;
/// How many more frames are kept ready each time sound runs short: 10 ms.
const MORE_FRAMES: usize = RATE / 100;
/// After this long without running short, [`READY_FRAMES`] applies again from the next silence.
const SETTLED: usize = RATE * 60;
/// The most the gain changes in one frame: from none to full takes 10 ms.
const RAMP: f32 = 1.0 / (RATE as f32 / 100.0);
/// How much a fade at the edge of a gap changes in one frame: the whole fade takes 3 ms.
const EDGE: f32 = 1.0 / (RATE as f32 * 0.003);

/// Frames on their way from the thread that reads the link to the audio thread. It needs no lock,
/// because one thread puts frames in and one takes them out.
pub struct Ring {
    /// One frame in each number: the left sample in the lower half, the right one in the upper.
    frames: Vec<AtomicU32>,
    /// How many frames were put in and taken out so far.
    put: AtomicUsize,
    taken: AtomicUsize,
}

impl Ring {
    /// Makes a ring with room for `frames` frames, which must be a power of two.
    pub fn new(frames: usize) -> Self {
        assert!(frames.is_power_of_two());
        Ring {
            frames: (0..frames).map(|_| AtomicU32::new(0)).collect(),
            put: AtomicUsize::new(0),
            taken: AtomicUsize::new(0),
        }
    }

    /// Returns how many frames are waiting.
    pub fn len(&self) -> usize {
        self.put
            .load(Ordering::Acquire)
            .wrapping_sub(self.taken.load(Ordering::Acquire))
    }

    /// Returns whether no frame is waiting.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Puts `samples` in as far as there is room; the rest is lost.
    pub fn put(&self, samples: &[i16]) {
        let at = self.put.load(Ordering::Relaxed);
        let room = self.frames.len() - self.len();
        let mut n = 0;
        for f in samples.chunks_exact(CHANNELS).take(room) {
            let v = (f[0] as u16 as u32) | ((f[1] as u16 as u32) << 16);
            self.frames[at.wrapping_add(n) & (self.frames.len() - 1)].store(v, Ordering::Relaxed);
            n += 1;
        }
        self.put.store(at.wrapping_add(n), Ordering::Release);
    }

    /// Drops the next frame. Only the thread that takes frames out may call this.
    pub fn skip(&self) {
        self.take();
    }

    /// Returns the next frame and leaves it in the ring.
    fn peek(&self) -> Option<[i16; CHANNELS]> {
        if self.is_empty() {
            return None;
        }
        let at = self.taken.load(Ordering::Relaxed);
        let v = self.frames[at & (self.frames.len() - 1)].load(Ordering::Relaxed);
        Some([v as u16 as i16, (v >> 16) as u16 as i16])
    }

    /// Takes the next frame out.
    fn take(&self) -> Option<[i16; CHANNELS]> {
        let f = self.peek()?;
        self.taken.fetch_add(1, Ordering::Release);
        Some(f)
    }
}

/// The sound of one Space on its way to the Mac's output.
pub struct Player {
    resampler: Resampler,
    /// How many frames to keep ready at the moment.
    ready: usize,
    /// How full the ring is, smoothed.
    level: f64,
    /// Whether frames are being taken from the ring; false in a gap.
    playing: bool,
    /// The last frame, which is faded out when a gap begins.
    last: [f32; CHANNELS],
    /// The fade at the edges of a gap: 1 while playing, 0 in a gap.
    edge: f32,
    /// The volume now, on its way to the one asked for.
    gain: f32,
    /// Frames since sound last ran short.
    since_short: usize,
    /// How often sound ran short while something could be heard.
    pub short: u32,
}

impl Default for Player {
    fn default() -> Self {
        Player {
            resampler: Resampler::new(RATE as f64, RATE as f64),
            ready: READY_FRAMES,
            level: READY_FRAMES as f64,
            playing: false,
            last: [0.0; CHANNELS],
            edge: 0.0,
            gain: 0.0,
            since_short: 0,
            short: 0,
        }
    }
}

impl Player {
    /// Makes the next frames for the Mac, at 48 kHz. `gain` is the volume asked for (0 to 1).
    pub fn render(&mut self, ring: &Ring, gain: f32, out: &mut [f32]) {
        let frames = out.len() / CHANNELS;
        let have = ring.len();
        if !self.playing && have >= self.ready.max(frames) {
            // More may have piled up while the Mac's output was starting. Silence is dropped at
            // once, but sound never is: the speed adjustment uses it up in the next seconds.
            while ring.len() > self.ready.max(frames) && ring.peek() == Some([0; CHANNELS]) {
                ring.take();
            }
            self.playing = true;
            self.level = ring.len() as f64;
        }
        let have = ring.len() as f64;
        self.level += (have - self.level) * (frames as f64 / (RATE as f64 * 0.5)).min(1.0);
        let off = (self.level - self.ready.max(frames) as f64) / RATE as f64;
        // When the ring is 10 ms too full, it plays 0.2% faster. The change is never more than
        // 0.4%, which nobody hears.
        let nudge = 1.0 + (off * 0.2).clamp(-0.004, 0.004);

        let Player {
            resampler,
            playing,
            last,
            edge,
            short,
            since_short,
            ready,
            ..
        } = self;
        resampler.run(nudge, out, || {
            *since_short = since_short.saturating_add(1);
            if *playing {
                match ring.take() {
                    Some(f) => {
                        *edge = (*edge + EDGE).min(1.0);
                        *last = f.map(|v| v as f32 / 32768.0);
                        if *ready > READY_FRAMES && *since_short > SETTLED && f == [0; CHANNELS] {
                            *ready = READY_FRAMES;
                        }
                        return last.map(|v| v * *edge);
                    }
                    None => {
                        *playing = false;
                        // Either the Space stopped playing, which ends in silence, or sound ran
                        // short.
                        if last.iter().any(|v| *v != 0.0) {
                            *short += 1;
                            *since_short = 0;
                            *ready = (*ready + MORE_FRAMES).min(MOST_READY);
                        }
                    }
                }
            }
            *edge = (*edge - EDGE).max(0.0);
            last.map(|v| v * *edge)
        });
        // Move the volume towards the one asked for.
        for f in out.chunks_exact_mut(CHANNELS) {
            self.gain += (gain - self.gain).clamp(-RAMP, RAMP);
            for v in f {
                *v *= self.gain;
            }
        }
    }

    /// Returns whether nothing can be heard any more, because the gain has come down to none.
    pub fn silent(&self) -> bool {
        self.gain == 0.0
    }
}
