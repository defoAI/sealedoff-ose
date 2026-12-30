// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests the listener as an app of its own, started by macOS.
//!
//! Its microphone is a tone here, so no real microphone is opened and macOS asks nothing. The test
//! needs the listener's app bundle.
//!
//! Where it fits:
//! - `scripts/listen-test.sh` builds the bundle and runs this. Without the bundle the test does
//!   nothing.

#![cfg(target_os = "macos")]

use sealedoff_hypervisor::{Ear, ListenHost};
use sealedoff_listen_macos::Host;
use sealedoff_sound::link::{Reader, MAX_FRAMES, MAX_MESSAGE};
use std::os::unix::net::UnixDatagram;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Returns how many frames of sound arrive on `link` in the time `for_`.
fn frames(link: &UnixDatagram, for_: Duration) -> usize {
    link.set_read_timeout(Some(Duration::from_millis(50)))
        .unwrap();
    let until = Instant::now() + for_;
    let (mut n, mut b) = (0, [0u8; MAX_MESSAGE + 1]);
    while Instant::now() < until {
        if let Ok(k @ 1..) = link.recv(&mut b) {
            let mut r = Reader::new(MAX_FRAMES);
            r.push(&b[..k]).expect("samples and nothing else");
            n += r.len();
        }
    }
    n
}

/// A listener that was started by any program but its own SealedOff app gives that program no
/// sound.
fn refused(host: &Host, dir: &std::path::Path) {
    let said = Arc::new(Mutex::new(Vec::new()));
    let s = said.clone();
    let (space, link) = UnixDatagram::pair().unwrap();
    let say = Arc::new(move |e| s.lock().unwrap().push(e));
    let mut l = host.listen(link.into(), Some("test:tone"), say).unwrap();
    let t = Instant::now();
    while !l.gone() {
        assert!(t.elapsed() < Duration::from_secs(7), "it stays");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(*said.lock().unwrap(), [Ear::Failed]);
    assert_eq!(frames(&space, Duration::from_millis(100)), 0);
    let _ = std::fs::remove_dir(dir);
}

/// The listener opens, delivers sound at the right pace for longer than its lease, and is gone soon
/// after it is told to end.
#[test]
fn it_hears_for_its_one_link_until_it_is_told_to_end() {
    let Some(app) = std::env::var_os("SEALEDOFF_LISTEN_APP") else {
        eprintln!("skipped: no SEALEDOFF_LISTEN_APP");
        return;
    };
    let dir = std::path::PathBuf::from(format!("/tmp/so-ear-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let host = Host::new(app.into(), dir.clone());
    if std::env::var_os("SEALEDOFF_LISTEN_REFUSES").is_some() {
        return refused(&host, &dir);
    }
    for _ in 0..3 {
        let said = Arc::new(Mutex::new(Vec::new()));
        let s = said.clone();
        let (space, link) = UnixDatagram::pair().unwrap();
        let t = Instant::now();
        let say = Arc::new(move |e| s.lock().unwrap().push(e));
        let mut l = host.listen(link.into(), Some("test:tone"), say).unwrap();
        while said.lock().unwrap().is_empty() {
            assert!(t.elapsed() < Duration::from_secs(6), "never opened");
            std::thread::sleep(Duration::from_millis(5));
        }
        println!("open after {} ms", t.elapsed().as_millis());
        assert_eq!(*said.lock().unwrap(), [Ear::Open]);
        // This is longer than the lease, so the listener was told in time that SealedOff still
        // runs.
        let n = frames(&space, Duration::from_millis(1500));
        assert!((60_000..90_000).contains(&n), "{n} frames in 1.5 s");
        assert!(!l.gone());
        let t = Instant::now();
        l.end();
        while !l.gone() {
            assert!(t.elapsed() < Duration::from_secs(1), "it lingers");
            std::thread::sleep(Duration::from_millis(1));
        }
        println!("gone after {} ms", t.elapsed().as_millis());
        frames(&space, Duration::from_millis(60));
        assert_eq!(frames(&space, Duration::from_millis(200)), 0);
        assert_eq!(*said.lock().unwrap(), [Ear::Open], "told to end, no fault");
    }
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
    let _ = std::fs::remove_dir(&dir);
}
