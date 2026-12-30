// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests the real `sealedoff-play` on this Mac's real output.
//!
//! The process runs with its sandbox, as it does for users. What it plays is only just louder than
//! silence, so nobody hears it.
//!
//! Where it fits:
//! - The tests use [`PlayHost`], as the engine does, and take the place of a Space's sound card.

#![cfg(target_os = "macos")]

use sealedoff_hypervisor::{Loudness, SoundHost};
use sealedoff_sound::link::{encode, MAX_MESSAGE};
use sealedoff_sound_macos::PlayHost;
use std::os::unix::net::UnixDatagram;
use std::time::{Duration, Instant};

/// A volume for the tests: on, and very quiet, on any output.
const QUIET: Loudness = Loudness {
    on: true,
    volume: 5,
    output: 0,
};

/// The level of a tone whose samples are the smallest that are not silence.
const FAINT: f64 = 1.5;

/// Sends `ms` milliseconds of a tone at the pace of a real sound card, 5 ms at a time. Returns
/// false if the player has closed its end.
fn send(link: &UnixDatagram, ms: u64, level: f64) -> bool {
    let start = Instant::now();
    for step in 0..ms / 5 {
        let b: Vec<i16> = (0..240u64)
            .flat_map(|i| [(((step * 240 + i) as f64 * 0.0576).sin() * level) as i16; 2])
            .collect();
        let mut m = [0u8; MAX_MESSAGE];
        let n = encode(&b, &mut m);
        // The socket may be full while the player starts, as with a real card. Any other error
        // means that the player has gone.
        match link.send(&m[..n]) {
            Err(e) if e.raw_os_error() != Some(libc::ENOBUFS) => return false,
            _ => {}
        }
        let next = start + Duration::from_millis(5 * step + 5);
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
    }
    true
}

/// The player runs in its sandbox and takes samples whether its sound is on or off. It ends when
/// the Space sends something that is no sound, and when it is dropped.
#[test]
fn it_plays_confined_and_ends_with_its_link_or_its_owner() {
    let host = PlayHost {
        program: env!("CARGO_BIN_EXE_sealedoff-play").into(),
    };
    let (ours, theirs) = UnixDatagram::pair().unwrap();
    let mut p = host.play(theirs.into(), QUIET).unwrap();
    assert!(send(&ours, 1500, FAINT), "it ended while it played");
    assert!(p.alive());
    p.set(Loudness { on: false, ..QUIET });
    assert!(send(&ours, 400, FAINT));
    assert!(p.alive(), "off, it goes on taking what the Space plays");
    // If only another output than the Mac's is permitted, the player goes on taking samples and
    // waits.
    p.set(Loudness { output: 1, ..QUIET });
    assert!(send(&ours, 200, FAINT) && p.alive());
    let here = sealedoff_sound_macos::device::Where::now().map_or(0, |w| w.id);
    p.set(Loudness {
        output: here,
        ..QUIET
    });
    assert!(send(&ours, 300, FAINT) && p.alive());
    // Something that is no sound ends the player.
    ours.send(b"rubbish").unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert!(!p.alive());

    let (ours, theirs) = UnixDatagram::pair().unwrap();
    let p = host.play(theirs.into(), QUIET).unwrap();
    assert!(send(&ours, 300, FAINT));
    drop(p);
    std::thread::sleep(Duration::from_millis(400));
    assert!(!send(&ours, 5, 0.0), "let go of, it is gone");
}
