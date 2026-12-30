// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks that playing at a pace that is not quite the card's has no gaps or clicks, and that the
//! card's clock is steady.
//!
//! Where it fits:
//! - Tests `src/player.rs`, with the resampler in it, and `src/clock.rs`.

use sealedoff_sound::{Clock, Player, Ring, MAX_ADVANCE};

/// Plays `seconds` of a tone that is put in at 48 kHz and taken out in blocks of `block` frames by
/// a device that runs `ppm` parts per million faster. Returns the sound, and the player, which
/// counts how often it ran short.
fn play(seconds: usize, ppm: f64, block: usize) -> (Vec<f32>, Player) {
    let (ring, mut p) = (Ring::new(1 << 15), Player::default());
    let mut out = Vec::new();
    let (mut put, mut t) = (0u64, 0f64);
    while t < seconds as f64 {
        t += block as f64 / (48_000.0 * (1.0 + ppm / 1e6));
        while put + 240 <= (t * 48_000.0) as u64 {
            let b: Vec<i16> = (put..put + 240)
                .flat_map(|i| [((i as f64 * 0.05).sin() * 8000.0) as i16; 2])
                .collect();
            ring.put(&b);
            put += 240;
        }
        let mut b = vec![0f32; block * 2];
        p.render(&ring, 1.0, &mut b);
        out.extend(b);
    }
    (out, p)
}

#[test]
fn ten_minutes_on_a_clock_of_its_own_never_run_short() {
    // Quartz clocks are within about 100 parts per million; this tries three times that, both ways.
    std::thread::scope(|s| {
        for ppm in [-300.0, 0.0, 300.0] {
            for block in [512, 557, 1024] {
                s.spawn(move || {
                    let (out, p) = play(600, ppm, block);
                    assert_eq!(p.short, 0, "{ppm} ppm, blocks of {block}");
                    let step = out[96_000..]
                        .windows(3)
                        .map(|w| (w[2] - w[0]).abs())
                        .fold(0.0, f32::max);
                    assert!(step < 0.0125, "a click: {step}");
                });
            }
        }
    });
}

#[test]
fn turning_it_off_and_running_out_make_no_click() {
    let (ring, mut p) = (Ring::new(1 << 13), Player::default());
    ring.put(&[8000; 2 * 4000]);
    let mut all = Vec::new();
    let mut b = [0f32; 1024];
    for i in 0..12 {
        p.render(&ring, if i == 2 { 0.0 } else { 1.0 }, &mut b);
        if i == 2 {
            assert!(p.silent());
        }
        all.extend(b);
    }
    assert_eq!(p.short, 1);
    let step = all
        .windows(3)
        .map(|w| (w[2] - w[0]).abs())
        .fold(0.0, f32::max);
    assert!(step < 0.01, "{step}");
    assert!(all[all.len() - 100..].iter().all(|v| v.abs() < 1e-6));
}

#[test]
fn the_clock_is_steady_and_never_bursts_after_a_stall() {
    let mut c = Clock::default();
    let mut total = 0;
    for ms in (0..=10_000u64).step_by(5) {
        total += c.due(ms * 1_000_000);
    }
    assert_eq!(total, 480_000);
    // 30 ms late: that is caught up on, 10 ms at a time.
    assert_eq!(c.due(10_030_000_000), MAX_ADVANCE);
    assert_eq!(c.due(10_030_000_000), MAX_ADVANCE);
    assert_eq!(c.due(10_030_000_000), MAX_ADVANCE);
    assert_eq!(c.due(10_030_000_000), 0);
    // After an hour asleep there is one step, and then the clock goes on from the present.
    assert_eq!(c.due(3_610_000_000_000), MAX_ADVANCE);
    assert_eq!(c.due(3_610_000_000_000), 0);
    assert_eq!(c.due(3_610_005_000_000), 240);
}
