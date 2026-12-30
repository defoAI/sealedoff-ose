// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks how many messages a second a guest may send, by kind.
//!
//! Where it fits:
//! - The limits are in `src/limits.rs`.

use crate::samples::*;
use sealedoff_protocol::*;
use std::time::{Duration, Instant};

/// The icons of a whole catalog come at once and none is dropped.
#[test]
fn a_whole_catalog_of_icons_passes_the_rate_limit() {
    // 703 apps (Alpine 3.24), three icons in a message.
    let mut limiter = RateLimiter::new(RateLimits::default());
    let now = Instant::now();
    let msg = GuestMsg::Icons {
        icons: vec![icon("firefox")],
        last: false,
    };
    let batches = 703usize.div_ceil(MAX_ICONS);
    assert!((0..batches).all(|_| limiter.allow_at(&msg, now)));
    assert_eq!(limiter.dropped, 0);
}

/// A flood of one kind is dropped, holds up no other kind, and is let through again a second later.
#[test]
fn a_guest_cannot_flood_the_host() {
    let mut rl = RateLimiter::new(RateLimits::default());
    let t0 = Instant::now();
    let note = GuestMsg::Notification {
        title: "a".into(),
        body: "b".into(),
    };
    let allowed = (0..100).filter(|_| rl.allow_at(&note, t0)).count();
    assert_eq!(allowed, 5, "the burst is the per-second limit");
    assert_eq!(rl.dropped, 95);
    // Pictures have a limit of their own, so a flood of notifications does not hold them up.
    assert!(rl.allow_at(&damage(1), t0));
    // A second later there is room again.
    assert!(rl.allow_at(&note, t0 + Duration::from_secs(1)));
}

/// Pongs have a limit of their own, far above that of other answers, so many pings in a row all get
/// theirs.
#[test]
fn a_fast_ping_run_is_never_starved() {
    // With the limit of other answers, 1000 pings in a row on a real virtual machine did not get
    // all their pongs.
    let mut rl = RateLimiter::new(RateLimits::default());
    let t0 = Instant::now();
    assert!((0..1000).all(|i| rl.allow_at(&GuestMsg::Pong { seq: i }, t0)));
    // Windows have their own limit meanwhile.
    assert!(rl.allow_at(&GuestMsg::WindowClosed { window: 1 }, t0));
}

/// Requests that ask the user something may come as fast as a person makes them. A flood of them is
/// dropped and holds up nothing else.
#[test]
fn asks_are_limited_to_a_person_s_pace() {
    let mut limiter = RateLimiter::new(RateLimits::default());
    let now = Instant::now();
    let ask = GuestMsg::OpenElsewhere {
        request: 1,
        what: Elsewhere::Link {
            url: "https://example.com/".into(),
        },
    };
    let allowed = (0..1000).filter(|_| limiter.allow_at(&ask, now)).count();
    assert_eq!(allowed, RateLimits::default().asks as usize);
    // Pictures still pass.
    let damage = GuestMsg::WindowDamage {
        window: 1,
        slot: 0,
        rects: vec![],
    };
    assert!(limiter.allow_at(&damage, now));
    // A second later as many may come again.
    let later = now + std::time::Duration::from_secs(1);
    assert!(limiter.allow_at(&ask, later));
}

/// A live resize at 120 Hz for ten seconds loses no message.
#[test]
fn a_live_resize_is_never_dropped() {
    let mut limiter = RateLimiter::new(RateLimits::default());
    let t0 = Instant::now();
    let resize = GuestMsg::WindowResized {
        window: 1,
        width: 800,
        height: 600,
        offset: 0,
    };
    for i in 0..1200u32 {
        let at = t0 + std::time::Duration::from_micros(i as u64 * 8_333);
        assert!(limiter.allow_at(&resize, at), "resize {i} dropped");
    }
}

/// A flood of news about the text cursor is dropped and holds up no window.
#[test]
fn where_the_cursor_is_cannot_crowd_out_the_rest() {
    let mut limits = RateLimiter::new(RateLimits::default());
    let field = GuestMsg::TextField {
        window: 1,
        field: TextField::None,
    };
    let let_in = (0..10_000).filter(|_| limits.allow(&field)).count();
    assert!(let_in < 1_000, "{let_in}");
    let closed = GuestMsg::WindowClosed { window: 1 };
    assert!(limits.allow(&closed));
}
