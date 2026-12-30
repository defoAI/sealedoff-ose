// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps the mixed sound of a Space within full scale.
//!
//! Several apps together can be louder than a sample can say. Sound below the ceiling passes
//! through unchanged, bit for bit. Louder sound is turned down smoothly, beginning 2 ms before the
//! peak, so the limiter delays everything by those 2 ms.
//!
//! How it works:
//! 1. Each frame waits in a delay line, together with the gain it needs.
//! 2. The gain follows the smallest one needed by any waiting frame, and rises again slowly.
//! 3. The last gains are averaged, so that the change is gradual.
//!
//! Where it fits:
//! - `card.rs` runs it over the mix of each step.

use crate::{CHANNELS, RATE};

/// How far ahead it looks, in frames, which is also the delay it adds.
pub const AHEAD: usize = RATE / 500;
/// The loudest sample it lets through: −1 dBFS.
const CEILING: f32 = 29_204.0;
/// How much the gain rises in one frame: back to full in about 200 ms.
const RELEASE: f32 = 1.0 / (RATE as f32 * 0.2);

/// The frames that wait, and the gains worked out for them.
pub struct Limiter {
    /// The samples of the waiting frames.
    delay: [i32; AHEAD * CHANNELS],
    /// The gain that each of the waiting frames needs.
    asked: [f32; AHEAD],
    /// The last gains, whose average is applied.
    slope: [f32; AHEAD],
    /// The gain now, before averaging.
    held: f32,
    /// The place in the rings for the next frame.
    at: usize,
    /// How many frames have passed since anything was over the ceiling or turned down.
    calm: usize,
}

impl Default for Limiter {
    fn default() -> Self {
        Limiter {
            delay: [0; AHEAD * CHANNELS],
            asked: [1.0; AHEAD],
            slope: [1.0; AHEAD],
            held: 1.0,
            at: 0,
            calm: AHEAD,
        }
    }
}

impl Limiter {
    /// Limits the frames in `from` and writes them to `to`. Both have the same number of whole
    /// frames.
    pub fn run(&mut self, from: &[i32], to: &mut [i16]) {
        for (f, t) in from
            .chunks_exact(CHANNELS)
            .zip(to.chunks_exact_mut(CHANNELS))
        {
            let peak = f.iter().map(|v| v.unsigned_abs()).max().unwrap_or(0) as f32;
            let ask = if peak > CEILING { CEILING / peak } else { 1.0 };
            let at = self.at;
            let old: [i32; CHANNELS] = std::array::from_fn(|c| self.delay[at * CHANNELS + c]);
            self.delay[at * CHANNELS..][..CHANNELS].copy_from_slice(f);
            self.asked[at] = ask;
            self.at = (at + 1) % AHEAD;
            if ask == 1.0 && self.held == 1.0 {
                self.calm = (self.calm + 1).min(2 * AHEAD);
            } else {
                self.calm = 0;
            }
            // Nothing was turned down for longer than it looks ahead and averages, so the samples
            // pass unchanged.
            if self.calm >= 2 * AHEAD {
                self.slope[at] = 1.0;
                for (o, v) in t.iter_mut().zip(old) {
                    *o = clamp(v);
                }
                continue;
            }
            let need = self.asked.iter().copied().fold(1.0f32, f32::min);
            self.held = need.min((self.held + RELEASE).min(1.0));
            self.slope[at] = self.held;
            let gain = self.slope.iter().sum::<f32>() / AHEAD as f32;
            for (o, v) in t.iter_mut().zip(old) {
                *o = clamp((v as f32 * gain).round() as i32);
            }
        }
    }
}

/// Cuts a sample to what 16 bits can hold.
fn clamp(v: i32) -> i16 {
    v.clamp(i16::MIN as i32, i16::MAX as i32) as i16
}
