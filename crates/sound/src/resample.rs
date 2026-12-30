// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Converts sound from one sample rate to another, at a speed that can be adjusted slightly.
//!
//! The sound card keeps its own steady clock, so the Mac's side has to follow it, a little faster
//! or slower as needed. The method is a windowed-sinc filter. Its table is made once, and nothing
//! is allocated while it runs.
//!
//! Where it fits:
//! - `player.rs` uses it to follow the card's pace, with the same rate on both sides. The tests
//!   also convert between different rates.

use crate::CHANNELS;

/// How many input frames go into one output frame. More would sound cleaner and cost more time.
const TAPS: usize = 48;
/// How many positions between two input frames the table has.
const PHASES: usize = 512;

/// A resampler between two fixed rates, with the table of its filter and the last frames.
pub struct Resampler {
    /// The filter's weights: a row of [`TAPS`] for each position.
    table: Vec<f32>,
    /// The last [`TAPS`] frames, stored twice so that every window of them is contiguous.
    past: Vec<f32>,
    /// The place for the next input frame.
    at: usize,
    /// Where the next output frame lies between two input frames, from 0 to 1.
    between: f64,
    /// How far the input moves on for one output frame, in frames.
    step: f64,
}

/// Computes the modified Bessel function I₀, which the Kaiser window is made with.
fn bessel(x: f64) -> f64 {
    let (mut sum, mut term, mut k) = (1.0, 1.0, 1.0);
    while term > 1e-12 * sum {
        term *= (x / (2.0 * k)) * (x / (2.0 * k));
        sum += term;
        k += 1.0;
    }
    sum
}

impl Resampler {
    /// Makes a resampler from the rate `from` to the rate `to`, both in frames a second.
    pub fn new(from: f64, to: f64) -> Self {
        let step = from / to;
        // The cut-off is below half of the lower rate, with room for the filter's slope.
        let cut = (1.0 / step).min(1.0) * 0.92;
        let beta = 9.0;
        let mut table = vec![0f32; (PHASES + 1) * TAPS];
        // One row for each position: a sinc under a Kaiser window, scaled so that its sum is 1.
        for p in 0..=PHASES {
            let row = &mut table[p * TAPS..][..TAPS];
            let mut sum = 0.0;
            let mut exact = [0f64; TAPS];
            for (i, e) in exact.iter_mut().enumerate() {
                let x = i as f64 - (TAPS as f64 / 2.0 - 1.0) - p as f64 / PHASES as f64;
                let sinc = if x.abs() < 1e-9 {
                    1.0
                } else {
                    (std::f64::consts::PI * x * cut).sin() / (std::f64::consts::PI * x * cut)
                };
                let r = (x / (TAPS as f64 / 2.0)).clamp(-1.0, 1.0);
                *e = sinc * bessel(beta * (1.0 - r * r).sqrt()) / bessel(beta);
                sum += *e;
            }
            for (o, e) in row.iter_mut().zip(exact) {
                *o = (e / sum) as f32;
            }
        }
        Resampler {
            table,
            past: vec![0.0; 2 * TAPS * CHANNELS],
            at: 0,
            between: 0.0,
            step,
        }
    }

    /// Fills `to` with whole frames, and calls `next` for each input frame it needs. `nudge`
    /// changes the speed: 1.0 is the usual one.
    pub fn run(&mut self, nudge: f64, to: &mut [f32], mut next: impl FnMut() -> [f32; CHANNELS]) {
        let step = self.step * nudge.clamp(0.99, 1.01);
        for out in to.chunks_exact_mut(CHANNELS) {
            while self.between >= 1.0 {
                self.between -= 1.0;
                let f = next();
                for (c, v) in f.into_iter().enumerate() {
                    self.past[self.at * CHANNELS + c] = v;
                    self.past[(self.at + TAPS) * CHANNELS + c] = v;
                }
                self.at = (self.at + 1) % TAPS;
            }
            let p = self.between * PHASES as f64;
            let (row, part) = (p as usize, p.fract() as f32);
            let a = &self.table[row * TAPS..][..TAPS];
            let b = &self.table[(row + 1) * TAPS..][..TAPS];
            let past = &self.past[self.at * CHANNELS..][..TAPS * CHANNELS];
            let mut sum = [0f32; CHANNELS];
            for ((f, a), b) in past.chunks_exact(CHANNELS).zip(a).zip(b) {
                let k = a + (b - a) * part;
                for (s, v) in sum.iter_mut().zip(f) {
                    *s += v * k;
                }
            }
            out.copy_from_slice(&sum);
            self.between += step;
        }
    }
}
