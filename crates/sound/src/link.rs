// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The link that carries samples between SealedOff's own processes.
//!
//! One link leads from a Space's VM process to the process that plays the Space, another from the
//! process that listens to the microphone to the VM process. Each has one direction, one kind of
//! message and one Space. Which Space a message belongs to follows from the link it came on, never
//! from anything in it.
//!
//! A message is `[0x5D][number of frames, 2 bytes, little-endian][samples]`, with 1 to
//! [`MAX_FRAMES`] frames.
//!
//! Where it fits:
//! - `crates/hv-apple/src/sound.rs`, `crates/sound-macos` and `crates/listen-macos` write with
//!   [`encode`] and read with a [`Reader`].

use crate::{CHANNELS, FRAME, MAX_ADVANCE};
use std::collections::VecDeque;

/// The first byte of every message.
const MARK: u8 = 0x5D;
/// The bytes before the samples.
const HEADER: usize = 3;
/// The most frames in one message.
pub const MAX_FRAMES: usize = MAX_ADVANCE;
/// The size of the longest message in bytes.
pub const MAX_MESSAGE: usize = HEADER + MAX_FRAMES * FRAME;

/// Writes `samples` (whole frames, at most [`MAX_FRAMES`]) as one message, and returns its length.
pub fn encode(samples: &[i16], into: &mut [u8; MAX_MESSAGE]) -> usize {
    let n = (samples.len() / CHANNELS).min(MAX_FRAMES);
    into[0] = MARK;
    into[1..3].copy_from_slice(&(n as u16).to_le_bytes());
    for (o, s) in into[HEADER..]
        .chunks_exact_mut(2)
        .zip(&samples[..n * CHANNELS])
    {
        o.copy_from_slice(&s.to_le_bytes());
    }
    HEADER + n * FRAME
}

/// What came was not a message of this link. The caller must close the link and not read it again.
#[derive(Debug, PartialEq, Eq)]
pub struct Rubbish;

/// Reads messages, one in each datagram, into a ring of a fixed size. When the ring is full, the
/// oldest samples are dropped.
pub struct Reader {
    ring: VecDeque<i16>,
    /// How many samples the ring holds.
    room: usize,
}

impl Reader {
    /// Makes a reader that holds at most `frames` frames.
    pub fn new(frames: usize) -> Self {
        Reader {
            ring: VecDeque::with_capacity(frames * CHANNELS),
            room: frames * CHANNELS,
        }
    }

    /// Takes in the samples of one message, or refuses it if it is not a valid message.
    pub fn push(&mut self, message: &[u8]) -> Result<(), Rubbish> {
        let [MARK, a, b, body @ ..] = message else {
            return Err(Rubbish);
        };
        let n = u16::from_le_bytes([*a, *b]) as usize;
        if n == 0 || n > MAX_FRAMES || body.len() != n * FRAME {
            return Err(Rubbish);
        }
        let over = (self.ring.len() + n * CHANNELS).saturating_sub(self.room);
        self.ring.drain(..over.min(self.ring.len()));
        self.ring.extend(
            body.chunks_exact(2)
                .map(|x| i16::from_le_bytes([x[0], x[1]])),
        );
        Ok(())
    }

    /// Returns how many frames are waiting.
    pub fn len(&self) -> usize {
        self.ring.len() / CHANNELS
    }

    /// Returns whether no frame is waiting.
    pub fn is_empty(&self) -> bool {
        self.ring.is_empty()
    }

    /// Drops the waiting frames.
    pub fn clear(&mut self) {
        self.ring.clear();
    }

    /// Fills `to` with the waiting samples and then silence. Returns how many frames there were.
    pub fn take(&mut self, to: &mut [i16]) -> usize {
        let n = to.len().min(self.ring.len());
        for (o, v) in to.iter_mut().zip(self.ring.drain(..n)) {
            *o = v;
        }
        to[n..].fill(0);
        n / CHANNELS
    }
}
