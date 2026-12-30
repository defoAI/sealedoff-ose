// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks the limiter, the resampler and the link with signals whose result is known.
//!
//! Where it fits:
//! - Tests `src/limiter.rs`, `src/resample.rs` and `src/link.rs`, and `loudness` in `src/lib.rs`.

use sealedoff_sound::link::{encode, Reader, Rubbish, MAX_FRAMES, MAX_MESSAGE};
use sealedoff_sound::{loudness, Limiter, Resampler};

/// Returns how far below a sine of `hz` everything else in the left channel of `x` is, in dB.
fn purity(x: &[f32], hz: f64, rate: f64) -> f64 {
    let n = x.len() / 2;
    let (mut a, mut b) = (0f64, 0f64);
    let w = 2.0 * std::f64::consts::PI * hz / rate;
    // A least-squares fit of the sine and the cosine.
    let (mut ss, mut cc, mut sc) = (0f64, 0f64, 0f64);
    for i in 0..n {
        let (s, c, v) = ((w * i as f64).sin(), (w * i as f64).cos(), x[2 * i] as f64);
        a += v * s;
        b += v * c;
        ss += s * s;
        cc += c * c;
        sc += s * c;
    }
    let d = ss * cc - sc * sc;
    let (p, q) = ((a * cc - b * sc) / d, (b * ss - a * sc) / d);
    let (mut good, mut rest) = (0f64, 0f64);
    for i in 0..n {
        let g = p * (w * i as f64).sin() + q * (w * i as f64).cos();
        good += g * g;
        rest += (x[2 * i] as f64 - g).powi(2);
    }
    10.0 * (rest / good).log10()
}

#[test]
fn resampling_keeps_a_tone_clean_at_any_nudge() {
    for (from, to, hz) in [
        (48_000.0, 44_100.0, 997.0),
        (48_000.0, 44_100.0, 10_000.0),
        (48_000.0, 48_000.0, 997.0),
        (44_100.0, 48_000.0, 997.0),
        (16_000.0, 48_000.0, 997.0),
        (48_000.0, 96_000.0, 10_000.0),
    ] {
        for nudge in [1.0, 1.0003, 0.9997] {
            let mut r = Resampler::new(from, to);
            let mut i = 0f64;
            let mut out = vec![0f32; 2 * 20_000];
            r.run(nudge, &mut out, || {
                let v = (0.89 * (2.0 * std::f64::consts::PI * hz * i / from).sin()) as f32;
                i += 1.0;
                [v, v]
            });
            let db = purity(&out[2000..], hz * nudge, to);
            assert!(db < -80.0, "{from}→{to} {hz} Hz ×{nudge}: {db:.1} dB");
        }
    }
}

#[test]
fn the_limiter_leaves_what_fits_alone_and_holds_what_does_not() {
    let mut l = Limiter::default();
    let quiet: Vec<i32> = (0..4800).map(|i| (i * 37) % 50_000 - 25_000).collect();
    let mut out = vec![0i16; quiet.len()];
    l.run(&quiet, &mut out);
    let late = 2 * sealedoff_sound::limiter::AHEAD;
    assert!(out[late..].iter().zip(&quiet).all(|(o, q)| *o as i32 == *q));
    let loud: Vec<i32> = (0..48_000)
        .flat_map(|i| [(120_000.0 * (i as f32 * 0.05).sin()) as i32; 2])
        .collect();
    let mut out = vec![0i16; loud.len()];
    l.run(&loud, &mut out);
    let peak = out.iter().map(|v| v.unsigned_abs()).max().unwrap();
    assert!((27_000..=29_300).contains(&peak), "{peak}");
    // There is no step larger than a turned-down sine of that size has itself.
    let step = out
        .windows(3)
        .map(|w| (w[2] as i32 - w[0] as i32).abs())
        .max()
        .unwrap();
    assert!(step < 2_200, "{step}");
}

#[test]
fn a_link_takes_whole_messages_and_nothing_else() {
    let mut m = [0u8; MAX_MESSAGE];
    let n = encode(&[1, 2, 3, 4], &mut m);
    let mut r = Reader::new(1000);
    assert_eq!(r.push(&m[..n]), Ok(()));
    let mut out = [9i16; 6];
    assert_eq!(r.take(&mut out), 2);
    assert_eq!(out, [1, 2, 3, 4, 0, 0]);
    for bad in [
        &m[..n - 1],
        &m[..2],
        &[],
        &[0x5D, 0, 0],
        &[0x5E, 1, 0, 0, 0, 0, 0],
    ] {
        assert_eq!(r.push(bad), Err(Rubbish));
    }
    let full = [7i16; MAX_FRAMES * 2];
    let n = encode(&full, &mut m);
    for _ in 0..50 {
        r.push(&m[..n]).unwrap();
    }
    assert_eq!(r.len(), 1000, "a flood drops the oldest");
}

#[test]
fn the_slider_follows_hearing() {
    assert_eq!(loudness(0), 0.0);
    assert_eq!(loudness(100), 1.0);
    assert_eq!(loudness(255), 1.0);
    assert!((loudness(50) - 0.125).abs() < 1e-6);
}
