// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Plays a very quiet tone on the Space's sound card, and listens to its microphone.
//!
//! It uses the kernel's sound interface (ALSA) directly, without a library, by the calls that a
//! library would make.
//!
//! How it works:
//! 1. The card is opened, and [`ask_for`] says which kind of sound it is to take or give.
//! 2. The sound is written or read one period at a time.
//! 3. If the card has run out of sound or was not read in time, it is made ready again.
//!
//! Where it fits:
//! - `client.rs` calls [`play`], [`hear`] and [`heard`] for the keys `y`, `k` and `j`.
//! - The sound card is SealedOff's own, in `crates/hv-apple/src/sound.rs`.

use std::fs::OpenOptions;
use std::os::fd::AsRawFd;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// Frames in a second. A frame is one sample for the left and one for the right.
const RATE: u32 = 48_000;
/// Frames that are written or read at a time: 10 ms.
const PERIOD: u32 = 480;
/// The tone's largest sample. That is about 60 dB below the loudest there is.
const LOUD: f64 = 33.0;

// The kernel's `struct snd_pcm_hw_params` is used as an array of 32-bit words: the flags, 8 masks
// of 8 words, 21 intervals of 3 words, and then what is asked for and what is given back.
/// The size of that structure in words. It is 608 bytes on a 64-bit system.
const WORDS: usize = 608 / 4;
/// The `ioctl` that sets the kind of sound.
const HW_PARAMS: u32 = 0xc260_4111;
/// The `ioctl` that makes the card ready to start, also after an error.
const PREPARE: u32 = 0x4140;
/// The `ioctl` that plays frames.
const WRITEI: u32 = 0x4018_4150;
/// The `ioctl` that records frames.
const READI: u32 = 0x8018_4151;
/// The flag of an interval that may only hold a whole number.
const INTEGER: u32 = 1 << 2;

/// Returns the request for stereo sound of 16 bits at [`RATE`], in 4 periods of [`PERIOD`].
fn ask_for() -> [u32; WORDS] {
    let mut w = [0u32; WORDS];
    // At first every value is allowed. Then two masks are narrowed: whole frames one after the
    // other, and samples of 16 bits (`S16_LE`).
    w[1..65].fill(u32::MAX);
    for (mask, bit) in [(0, 3), (1, 2)] {
        w[1 + mask * 8..9 + mask * 8].fill(0);
        w[1 + mask * 8] = 1 << bit;
    }
    for i in 0..12 {
        w[66 + i * 3] = u32::MAX;
    }
    // These intervals are set to one value each: channels, rate, frames in a period, and periods.
    for (interval, v) in [(2, 2), (3, RATE), (5, PERIOD), (7, 4)] {
        let at = 65 + interval * 3;
        (w[at], w[at + 1], w[at + 2]) = (v, v, INTEGER);
    }
    w[128] = u32::MAX; // `rmask`: the kernel is to look at every parameter
    w
}

/// The kernel's `struct snd_xferi`: the frames to play, or the room for those recorded.
#[repr(C)]
struct Frames {
    /// How many frames were moved, written by the kernel.
    result: libc::c_long,
    buf: *const i16,
    /// How many frames are in `buf`.
    frames: libc::c_ulong,
}

/// Makes the `ioctl` named `what` on the card `fd`, with `with` as its argument.
fn call<T>(fd: i32, what: u32, with: *mut T) -> std::io::Result<()> {
    // SAFETY: `with` is what the kernel reads and writes for `what`: the 608 bytes of settings, one
    // [`Frames`] with room for the frames it names, or nothing.
    match unsafe { libc::ioctl(fd, what as _, with) } {
        0.. => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

/// Plays the tone for `seconds`, and returns when all of it is written. Fails if the card cannot be
/// opened or refuses the sound.
pub fn play(seconds: u32) -> std::io::Result<()> {
    let card = OpenOptions::new().write(true).open("/dev/snd/pcmC0D0p")?;
    let fd = card.as_raw_fd();
    call(fd, HW_PARAMS, ask_for().as_mut_ptr())?;
    call(fd, PREPARE, std::ptr::null_mut::<u8>())?;
    for period in 0..seconds * RATE / PERIOD {
        let tone: Vec<i16> = (0..PERIOD)
            .flat_map(|i| {
                let t = f64::from(period * PERIOD + i) / f64::from(RATE);
                let v = ((t * 440.0 * std::f64::consts::TAU).sin() * LOUD) as i16;
                [v, v]
            })
            .collect();
        let mut x = Frames {
            result: 0,
            buf: tone.as_ptr(),
            frames: PERIOD.into(),
        };
        if call(fd, WRITEI, &mut x).is_err() {
            // The card ran out of sound. It is made ready, and the tone goes on with the next
            // period.
            call(fd, PREPARE, std::ptr::null_mut::<u8>())?;
        }
    }
    Ok(())
}

/// Whether the microphone is to be used. [`listen`] stops when this becomes false.
static HEARS: AtomicBool = AtomicBool::new(false);
/// The loudest sample since [`heard`] was last called.
static LOUDEST: AtomicU32 = AtomicU32::new(0);

/// Starts using the microphone on a thread of its own, or stops it if it is in use.
pub fn hear() {
    if HEARS.fetch_xor(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(|| {
        if let Err(e) = listen() {
            eprintln!("no microphone: {e}");
            HEARS.store(false, Ordering::SeqCst);
        }
    });
}

/// Returns the loudest sample since the last call, and whether the microphone is in use (1 or 0).
pub fn heard() -> (u32, u32) {
    let hears = HEARS.load(Ordering::SeqCst);
    (LOUDEST.swap(0, Ordering::SeqCst), hears.into())
}

/// Reads from the microphone until [`HEARS`] becomes false, and notes the loudest sample. Fails if
/// there is no microphone or it cannot be used.
fn listen() -> std::io::Result<()> {
    let card = OpenOptions::new().read(true).open("/dev/snd/pcmC0D0c")?;
    let fd = card.as_raw_fd();
    call(fd, HW_PARAMS, ask_for().as_mut_ptr())?;
    call(fd, PREPARE, std::ptr::null_mut::<u8>())?;
    while HEARS.load(Ordering::SeqCst) {
        let mut part = [0i16; PERIOD as usize * 2];
        let mut x = Frames {
            result: 0,
            buf: part.as_mut_ptr(),
            frames: PERIOD.into(),
        };
        if call(fd, READI, &mut x).is_err() {
            call(fd, PREPARE, std::ptr::null_mut::<u8>())?;
            continue;
        }
        let loudest = part.iter().map(|v| u32::from(v.unsigned_abs())).max();
        LOUDEST.fetch_max(loudest.unwrap_or(0), Ordering::SeqCst);
    }
    Ok(())
}
