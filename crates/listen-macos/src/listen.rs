// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs `sealedoff-listen`, the one program with the right to the microphone.
//!
//! Because of that right the listener is careful on both sides. It works only for SealedOff itself,
//! since any other program could otherwise start it and record through it. It can't write a file,
//! use the network or start a program, so what it hears can go only to the Space it was started
//! for. It reads nothing that a Space sends.
//!
//! How it works:
//! 1. The listener connects to the socket whose path it was given, and checks that SealedOff's app
//!    is at the other end.
//! 2. It receives the link to the Space's sound card, and the id of the microphone.
//! 3. It shuts itself into a sandbox.
//! 4. `listen.m` opens the microphone, and calls [`samples`] with its sound and [`say`] with what
//!    happened.
//! 5. It ends when SealedOff closes the socket or is silent for a second, or when the Space closes
//!    the link.
//!
//! Where it fits:
//! - `host.rs` is the other end of the socket.
//! - The crate `peer-macos` finds out who is at the other end; the format of the link is in the
//!   crate `sound`.

use crate::{mac, says, LEASE, MAX_ID};
use sealedoff_hypervisor::process::recv_fd;
use sealedoff_sound::link::{encode, MAX_FRAMES, MAX_MESSAGE};
use std::ffi::{c_char, CString};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::{Mutex, OnceLock};

/// The bundle id of the engine, as in `crates/api`. Nobody else may have the microphone opened.
const OWNER: &str = "com.defoai.sealedoff.engine";

/// The sandbox of the listener.
///
/// It forbids writing files, using the network, starting programs and reading the user's folders.
/// Everything else is allowed: to open a microphone, macOS asks many of its own services that Apple
/// does not list, and if one were missing the microphone would just be silent.
const PROFILE: &str = r#"(version 1)
(allow default)
(deny file-write*)
(deny network*)
(deny process-exec*)
(deny process-fork)
(deny file-read-data (subpath "/Users") (subpath "/Volumes"))
"#;

extern "C" {
    // Apple calls this function deprecated and does not document profiles of one's own, but there
    // is no other way for a program to shut itself in. If it ever stops working, no microphone is
    // opened.
    fn sandbox_init(profile: *const c_char, flags: u64, error: *mut *mut c_char) -> i32;
}

/// Enters the sandbox, before a microphone is opened. If that fails the program ends, and the Space
/// hears nothing.
fn confine() {
    // SAFETY: this takes no argument, and only reads which program this is.
    unsafe { mac::so_know_myself() };
    let profile = CString::new(PROFILE).unwrap_or_default();
    let mut err: *mut c_char = std::ptr::null_mut();
    // SAFETY: the profile outlives the call, and `err` is a local variable that the call may fill.
    if unsafe { sandbox_init(profile.as_ptr(), 0, &mut err) } != 0 {
        fail("no sandbox");
    }
}

/// The link to the Space's sound card. It is set once, before the microphone opens.
static LINK: OnceLock<OwnedFd> = OnceLock::new();
/// The socket to SealedOff, for [`say`].
static ENGINE: OnceLock<Mutex<UnixStream>> = OnceLock::new();

/// Prints why the listener can't go on, and ends it.
fn fail(what: &str) -> ! {
    eprintln!("sealedoff-listen: {what}");
    std::process::exit(1)
}

/// Tells SealedOff what happened, as one of the numbers in [`says`]. Called by `listen.m`.
extern "C" fn say(what: u8) {
    if let Some(e) = ENGINE.get() {
        let _ = e
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .write_all(&[what]);
    }
}

/// Sends sound from the microphone to the Space. Called by `listen.m` with `frames` samples of one
/// channel, which is sent as both of the Space's channels.
extern "C" fn samples(mono: *const i16, frames: usize) {
    let Some(link) = LINK.get() else { return };
    // SAFETY: the caller passes `frames` samples that stay valid until this returns.
    let mono = unsafe { std::slice::from_raw_parts(mono, frames) };
    for part in mono.chunks(MAX_FRAMES) {
        let mut both = [0i16; MAX_FRAMES * 2];
        for (o, v) in both.chunks_exact_mut(2).zip(part) {
            o.fill(*v);
        }
        let mut m = [0u8; MAX_MESSAGE];
        let n = encode(&both[..part.len() * 2], &mut m);
        // SAFETY: this reads `n` bytes of `m`, which has at least as many.
        let sent =
            unsafe { libc::send(link.as_raw_fd(), m.as_ptr().cast(), n, libc::MSG_DONTWAIT) };
        // If the socket is full, the Space's sound card is behind and misses this part. Any other
        // error means that the Space has closed the link, so the listener ends.
        if sent < 0 && std::io::Error::last_os_error().raw_os_error() != Some(libc::ENOBUFS) {
            std::process::exit(0);
        }
    }
}

/// Returns whether the program at the other end of `sock` is the SealedOff app that this listener
/// is part of. Otherwise any program could start the listener and hear through its right to the
/// microphone.
fn is_sealedoff(sock: &UnixStream) -> bool {
    if cfg!(feature = "any-owner") {
        eprintln!("sealedoff-listen: a development build: any owner will do");
        return true;
    }
    // The listener lies at SealedOff.app/Contents/Resources/<its
    // own>.app/Contents/MacOS/sealedoff-listen, so the app is six folders up.
    let Ok(me) = std::env::current_exe().and_then(|p| p.canonicalize()) else {
        return false;
    };
    let Some(owner) = me.ancestors().nth(6) else {
        return false;
    };
    sealedoff_peer_macos::is(sock.as_raw_fd(), OWNER, owner).is_some()
}

/// Runs the listener from its start to its end.
pub fn main() -> ! {
    // Connect to SealedOff, and make sure that it is SealedOff.
    let Some(at) = std::env::args_os().nth(1) else {
        fail("SealedOff starts this by itself");
    };
    let mut sock = UnixStream::connect(at).unwrap_or_else(|e| fail(&e.to_string()));
    if !is_sealedoff(&sock) {
        fail("it was not SealedOff that started this");
    }
    if sock.write_all(&[says::READY]).is_err() {
        fail("SealedOff is gone");
    }
    // From here on, no wait for SealedOff lasts longer than this.
    if sock.set_read_timeout(Some(LEASE)).is_err() {
        fail("no lease");
    }
    // Receive the link to the Space, and which microphone to open.
    let link = recv_fd(&sock).unwrap_or_else(|e| fail(&e.to_string()));
    let mut n = [0u8; 2];
    let mut id = vec![0u8; MAX_ID];
    let read = sock.read_exact(&mut n).and_then(|()| {
        let n = u16::from_le_bytes(n) as usize;
        if n > MAX_ID {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        id.truncate(n);
        sock.read_exact(&mut id)
    });
    let Ok(which) = read.and_then(|()| CString::new(id).map_err(Into::into)) else {
        fail("no microphone named");
    };
    // Enter the sandbox, before anything is recorded.
    confine();
    let _ = LINK.set(link);
    if let Ok(s) = sock.try_clone() {
        let _ = ENGINE.set(Mutex::new(s));
    }
    // When SealedOff closes the socket or is silent for too long, the listener ends, and the
    // microphone closes with it.
    std::thread::spawn(move || {
        let mut b = [0u8; 16];
        while matches!(sock.read(&mut b), Ok(1..)) {}
        std::process::exit(0);
    });
    /// A build for tests plays a tone, and opens no microphone.
    #[cfg(feature = "tone")]
    if which.as_bytes() == b"test:tone" {
        tone();
    }
    let which = (!which.is_empty()).then_some(which);
    // SAFETY: `which` is copied before the function begins its endless work, and the two callbacks
    // are functions of this program.
    unsafe {
        mac::so_listen(
            which.as_ref().map_or(std::ptr::null(), |w| w.as_ptr()),
            samples,
            say,
        )
    }
}

/// Takes the place of a microphone that hears a tone of 440 Hz, for tests. It first checks that the
/// sandbox really forbids files, the network and other programs.
#[cfg(feature = "tone")]
fn tone() -> ! {
    let out = std::env::temp_dir().join("so-ear-out");
    let left = std::fs::write(out, b"heard").is_ok()
        || UnixStream::pair().is_err()
        || std::net::TcpStream::connect("127.0.0.1:9")
            .is_err_and(|e| e.kind() != std::io::ErrorKind::PermissionDenied)
        || std::process::Command::new("/usr/bin/true").status().is_ok();
    if left {
        fail("the sandbox lets something out");
    }
    say(says::OPEN);
    let start = std::time::Instant::now();
    let mut step = 0u64;
    loop {
        let b: Vec<i16> = (0..240)
            .map(|i| (((step * 240 + i) as f64 * 0.0576).sin() * 8000.0) as i16)
            .collect();
        samples(b.as_ptr(), b.len());
        let next = start + std::time::Duration::from_millis(5 * step + 5);
        std::thread::sleep(next.saturating_duration_since(std::time::Instant::now()));
        step += 1;
    }
}
