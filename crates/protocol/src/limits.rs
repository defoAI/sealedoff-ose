// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Limits how many messages a second a guest may send.
//!
//! A Space that has been taken over could flood its connection. That must not slow the Mac or
//! another Space, so messages over the limit are dropped and counted.
//!
//! How it works:
//! 1. Each kind of message has a bucket of tokens, which fills at its limit per second and never
//!    holds more than one second's worth.
//! 2. A message takes one token from the bucket of its kind. When the bucket is empty, the message
//!    is dropped.
//! 3. The kinds do not share, so a flood of one kind never holds up another.
//!
//! Where it fits:
//! - The Mac keeps one limiter for each connection: `crates/engine/src/session.rs`, and `events.rs`
//!   and `elsewhere.rs` in `crates/desktop-macos`.

use crate::GuestMsg;
use std::time::Instant;

/// How many messages a guest may send in a second, by kind. As many may come at once.
#[derive(Debug, Clone, Copy)]
pub struct RateLimits {
    /// New pictures, and windows that open, change size or close. It is enough for two windows at
    /// 120 Hz, with room to spare.
    pub damage: u32,
    /// Offers of copied text.
    pub clipboard: u32,
    /// Answers of the agent, and its signs of life during long work.
    pub notification: u32,
    /// Answers to pings. The Mac decides how many there are, so this only stops pongs that nobody
    /// asked for.
    pub pong: u32,
    /// Everything that has no limit of its own, such as the greeting and most answers.
    pub other: u32,
    /// Icons after a catalog. A catalog of 703 apps has 235 such messages, sent one straight after
    /// the other, so the limit is far above that.
    pub icons: u32,
    /// Requests that ask the user something or start something on the Mac: to open a file or link
    /// elsewhere, and to send files. A person makes a few in a minute.
    pub asks: u32,
    /// News of the text cursor. The compositor sends at most one for each frame.
    pub typing: u32,
}

impl Default for RateLimits {
    fn default() -> Self {
        Self {
            damage: 480,
            clipboard: 10,
            notification: 5,
            pong: 20_000,
            other: 100,
            icons: 2_000,
            asks: 2,
            typing: 240,
        }
    }
}

/// One bucket of tokens: what is left of one kind's allowance.
#[derive(Debug, Clone, Copy)]
struct Bucket {
    /// How many messages may be sent now. It can hold a part of one.
    tokens: f64,
    /// How many tokens are added in a second; also the most it holds.
    per_sec: f64,
}

impl Bucket {
    /// Makes a full bucket for `per_sec` messages a second.
    fn new(per_sec: u32) -> Self {
        Self {
            tokens: per_sec as f64,
            per_sec: per_sec as f64,
        }
    }

    /// Adds the tokens for `elapsed` seconds.
    fn refill(&mut self, elapsed: f64) {
        self.tokens = (self.tokens + elapsed * self.per_sec).min(self.per_sec);
    }

    /// Takes one token. Returns whether there was one.
    fn take(&mut self) -> bool {
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// The kinds of message that have a limit of their own, in the order of the buckets of a
/// [`RateLimiter`].
#[derive(Debug, Clone, Copy)]
enum Kind {
    Damage,
    Clipboard,
    Notification,
    Pong,
    Other,
    Icons,
    Asks,
    Typing,
}

/// Decides, for one connection to a guest, which of its messages may be handled.
#[derive(Debug)]
pub struct RateLimiter {
    /// One bucket for each [`Kind`], in its order.
    buckets: [Bucket; 8],
    /// When the buckets were last filled.
    last: Instant,
    /// How many messages were dropped because they were over their limit.
    pub dropped: u64,
}

impl RateLimiter {
    /// Makes a limiter with a full bucket of each kind.
    pub fn new(limits: RateLimits) -> Self {
        Self {
            buckets: [
                Bucket::new(limits.damage),
                Bucket::new(limits.clipboard),
                Bucket::new(limits.notification),
                Bucket::new(limits.pong),
                Bucket::new(limits.other),
                Bucket::new(limits.icons),
                Bucket::new(limits.asks),
                Bucket::new(limits.typing),
            ],
            last: Instant::now(),
            dropped: 0,
        }
    }

    /// Returns whether `msg` may be handled at the time `now`, and counts it as dropped if not.
    /// Tests pass a time of their own.
    pub fn allow_at(&mut self, msg: &GuestMsg, now: Instant) -> bool {
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        let kind = match msg {
            // What happens to a window counts together with its pictures. A live resize at 120 Hz
            // sends one message for each frame, and if a resize or a close were dropped, the Mac
            // would go on showing old memory. In one bucket they are limited together, and no other
            // kind can use up their allowance.
            GuestMsg::WindowDamage { .. }
            | GuestMsg::WindowCreated { .. }
            | GuestMsg::WindowResized { .. }
            | GuestMsg::WindowClosed { .. } => Kind::Damage,
            GuestMsg::ClipboardOffer { .. } => Kind::Clipboard,
            GuestMsg::Notification { .. } => Kind::Notification,
            GuestMsg::Pong { .. } => Kind::Pong,
            GuestMsg::Icons { .. } | GuestMsg::Tools { .. } => Kind::Icons,
            GuestMsg::OpenElsewhere { .. } | GuestMsg::SendOffer { .. } => Kind::Asks,
            GuestMsg::TextField { .. } => Kind::Typing,
            _ => Kind::Other,
        };
        // Every bucket fills with the time that has passed; the message pays from its own.
        for b in &mut self.buckets {
            b.refill(elapsed);
        }
        let ok = self.buckets[kind as usize].take();
        if !ok {
            self.dropped += 1;
        }
        ok
    }

    /// Returns whether `msg` may be handled now. As [`Self::allow_at`], with the present time.
    pub fn allow(&mut self, msg: &GuestMsg) -> bool {
        self.allow_at(msg, Instant::now())
    }
}
