// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs the process that plays one Space.
//!
//! The process has that Space's samples, the volume and the Mac's sound output. It has no key, no
//! file, no network, nothing of another Space, and no right to a microphone. What arrives from the
//! Space is only ever read as samples.
//!
//! How it works:
//! 1. The process checks that the engine started it, and shuts itself into a sandbox.
//! 2. It receives a second socket, the *link*, on which the Space's samples arrive.
//! 3. One thread reads the link, puts the samples into a ring buffer, and opens the Mac's output
//!    when there is something to hear ([`play`]).
//! 4. The Mac's audio thread takes the samples out of the ring ([`FromRing`]).
//! 5. The main thread reads the volume and the permitted output from the control socket, until the
//!    engine closes it.
//!
//! The output is closed again after some silence. It is also closed when the Mac's sound moves to
//! another output, until the engine permits that one: sound meant for headphones must not come out
//! of the speakers.
//!
//! Where it fits:
//! - `host.rs` starts the process and writes to the control socket.
//! - `output.rs` is the Mac's output; the ring and the format of the link are in the crate `sound`.

use crate::device::{self, Where};
use crate::host::TOLD_BYTES;
use crate::output::{Output, Source};
use sealedoff_hypervisor::process::{recv_fd, CONTROL_FD};
use sealedoff_sound::link::{Reader, MAX_FRAMES, MAX_MESSAGE};
use sealedoff_sound::{loudness, Player, Ring, CHANNELS, RATE};
use std::ffi::{c_char, c_void, CStr, CString};
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

/// After this many frames of silence (10 seconds) the output is closed, so that an app that plays
/// silence for hours does not keep the Mac awake.
const LET_GO_AFTER: usize = RATE * 10;
/// How many frames the output stays open after the sound was turned off, so that it can fade out.
const FADED: usize = RATE / 5;

/// The sandbox of this process. It allows playing sound, and nothing else: no file of the user's
/// can be read, and the service that grants the microphone (tccd) can't even be asked.
pub const PROFILE: &str = r#"(version 1)
(deny default)
(import "system.sb")
(allow file-read* (subpath "/System") (subpath "/usr/lib") (subpath "/private/var/db/dyld") (subpath "/Library/Apple") (subpath "/Library/Audio/Plug-Ins/HAL"))
(allow mach-lookup
  (global-name "com.apple.audio.coreaudiod")
  (global-name "com.apple.audio.audiohald")
  (global-name "com.apple.audio.AudioComponentRegistrar"))
"#;

extern "C" {
    // Apple calls this function deprecated and does not document profiles of one's own, but there
    // is no other way for a program to shut itself in. If it ever stops working, the process ends
    // and the Space is silent.
    fn sandbox_init(profile: *const c_char, flags: u64, error: *mut *mut c_char) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFBundleGetMainBundle() -> *const c_void;
    fn CFBundleGetIdentifier(bundle: *const c_void) -> *const c_void;
}

/// Prints why the process can't go on, and ends it.
fn fail(what: &str) -> ! {
    eprintln!("sealedoff-play: {what}");
    std::process::exit(1)
}

/// What the threads of this process share.
struct Shared {
    /// The volume, as the bits of an `f32`.
    gain: AtomicU32,
    /// How often the audio thread ran out of samples in the middle of sound.
    short: AtomicU32,
    /// The id of the one output that may be used, or 0 for any.
    allowed: AtomicU64,
    /// Counts how often the Mac's sound has moved to another output.
    moved: AtomicU32,
}

/// The source of the Mac's output: it takes samples from the ring and applies the volume. The audio
/// thread owns it.
struct FromRing {
    ring: Arc<Ring>,
    shared: Arc<Shared>,
    player: Player,
}

impl Source for FromRing {
    fn fill(&mut self, out: &mut [f32]) {
        let gain = f32::from_bits(self.shared.gain.load(Ordering::Relaxed));
        let before = self.player.short;
        self.player.render(&self.ring, gain, out);
        if self.player.short != before {
            self.shared.short.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// Runs the process from its start to its end.
pub fn main() -> ! {
    // If anything but the engine starts the program, such as a double click, there is no control
    // socket and nothing to do.
    // SAFETY: a `stat` consists of plain numbers, for which all zeros is a valid value.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: this fills `st` with what is known about a file descriptor, whether that is open or
    // not.
    let there = unsafe { libc::fstat(CONTROL_FD, &mut st) } == 0;
    if !there || st.st_mode & libc::S_IFMT != libc::S_IFSOCK {
        fail("SealedOff starts this by itself");
    }
    // SAFETY: the descriptor is open and a socket, and nothing else in this process uses it.
    let mut control = unsafe { UnixStream::from_raw_fd(CONTROL_FD) };
    // Core Audio asks which program this is, and crashes if the sandbox hides the answer. So the
    // answer is fetched before the sandbox is entered, and macOS remembers it.
    // SAFETY: both functions only read. What they return belongs to the bundle and is not released
    // here.
    unsafe {
        let bundle = CFBundleGetMainBundle();
        if !bundle.is_null() {
            CFBundleGetIdentifier(bundle);
        }
    }
    let profile = CString::new(PROFILE).unwrap_or_default();
    // Enter the sandbox. Without one the process ends, and the Space is silent.
    let mut err: *mut c_char = std::ptr::null_mut();
    // SAFETY: the profile outlives the call, and `err` is a local variable that the call may fill.
    if unsafe { sandbox_init(profile.as_ptr(), 0, &mut err) } != 0 {
        if err.is_null() {
            fail("no sandbox");
        }
        // SAFETY: this is a C string from the system. It is never freed, since the process ends
        // here.
        fail(&unsafe { CStr::from_ptr(err) }.to_string_lossy());
    }
    // Receive the link, and follow which output the Mac uses.
    let link = recv_fd(&control).unwrap_or_else(|e| fail(&e.to_string()));
    let shared = Arc::new(Shared {
        gain: AtomicU32::new(0f32.to_bits()),
        short: AtomicU32::new(0),
        allowed: AtomicU64::new(0),
        moved: AtomicU32::new(0),
    });
    device::on_a_thread_of_its_own();
    let m = shared.clone();
    device::on_change(move || {
        m.moved.fetch_add(1, Ordering::SeqCst);
    });
    // Play on a thread of its own. When the Space's end of the link is closed, the process is no
    // longer needed.
    let theirs = shared.clone();
    std::thread::spawn(move || {
        play(link, theirs);
        std::process::exit(0);
    });
    // Read each new volume and permitted output, until the engine closes the socket.
    let mut said = [0u8; TOLD_BYTES];
    while control.read_exact(&mut said).is_ok() {
        let g = if said[0] == 1 { loudness(said[1]) } else { 0.0 };
        let mut to = [0u8; 8];
        to.copy_from_slice(&said[2..]);
        shared
            .allowed
            .store(u64::from_le_bytes(to), Ordering::SeqCst);
        shared.gain.store(g.to_bits(), Ordering::Relaxed);
    }
    // The engine no longer needs the process. The sound fades out and is not cut off.
    shared.gain.store(0f32.to_bits(), Ordering::Relaxed);
    std::thread::sleep(std::time::Duration::from_millis(60));
    let short = shared.short.load(Ordering::Relaxed);
    if short > 0 {
        eprintln!("sealedoff-play: ran short {short} times");
    }
    std::process::exit(0)
}

/// Reads samples from `link` and plays them, until the link closes or carries something that is no
/// sound.
fn play(link: OwnedFd, shared: Arc<Shared>) {
    let ring = Arc::new(Ring::new(1 << 15));
    let mut output: Option<Output<FromRing>> = None;
    // The output that the Mac uses, and the value of `moved` when that was looked up.
    let mut seen = shared.moved.load(Ordering::SeqCst);
    let mut to = Where::now();
    let mut reader = Reader::new(MAX_FRAMES);
    let mut samples = [0i16; MAX_FRAMES * CHANNELS];
    // `quiet` counts the frames since there was last something to hear. `wait` is how many frames
    // have to pass before a failed output is tried again.
    let (mut quiet, mut wait) = (0usize, 0usize);
    let mut m = [0u8; MAX_MESSAGE + 1];
    loop {
        // SAFETY: this writes to `m` at most as many bytes as `m` has.
        let n = unsafe { libc::recv(link.as_raw_fd(), m.as_mut_ptr().cast(), m.len(), 0) };
        if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        // The Space has ended and closed its end, or the link failed.
        if n <= 0 {
            let e = (n < 0).then(std::io::Error::last_os_error);
            eprintln!("sealedoff-play: its link closed {e:?}");
            return;
        }
        if reader.push(&m[..n as usize]).is_err() {
            eprintln!("sealedoff-play: its link carried {n} bytes that are no sound");
            return;
        }
        let frames = reader.take(&mut samples);
        let got = &samples[..frames * CHANNELS];
        // Count how long there has been nothing to hear, because the Space is silent or its sound
        // is off.
        let off = f32::from_bits(shared.gain.load(Ordering::Relaxed)) == 0.0;
        if !off && got.iter().any(|s| *s != 0) {
            quiet = 0;
        } else {
            quiet += frames;
        }
        wait = wait.saturating_sub(frames);
        // If the Mac's sound has moved, look up where to, and close the old output.
        let moved = shared.moved.load(Ordering::SeqCst);
        if moved != seen {
            (seen, to, output) = (moved, Where::now(), None);
        }
        // Use the output only if the engine permits it.
        let allowed = shared.allowed.load(Ordering::SeqCst);
        let on = to.filter(|w| allowed == 0 || allowed == w.id);
        if on.is_none() {
            output = None;
        }
        // Pass the samples on, and close the output after enough silence. If there is no output yet
        // and there is something to hear, open one with an empty ring.
        if output.is_some() {
            ring.put(got);
            if quiet > if off { FADED } else { LET_GO_AFTER } {
                output = None;
            }
        } else if let (Some(on), 0, 0) = (on, quiet, wait) {
            let source = FromRing {
                ring: ring.clone(),
                shared: shared.clone(),
                player: Player::default(),
            };
            while !ring.is_empty() {
                ring.skip();
            }
            ring.put(got);
            match Output::new(on.device, source).and_then(|o| o.start().map(|()| o)) {
                Ok(o) => output = Some(o),
                Err(e) => {
                    // There may be no output at all. It is tried again after one more second of
                    // sound.
                    eprintln!("sealedoff-play: the Mac's output: {e}");
                    wait = RATE;
                }
            }
        }
    }
}
