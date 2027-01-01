// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The Rust half of a Linux Space's sound card: it connects the card to the processes that play and
//! listen.
//!
//! How the card behaves towards the guest is in `crates/sound`, which has no clock and no socket.
//! This file gives it both. The guest's buffers and the timer come from the Objective-C half,
//! `sound.m`.
//!
//! How it works:
//! 1. [`CardHandle::attach`] adds the card to a VM's configuration. It is silent until a link is
//!    taken.
//! 2. [`CardHandle::link`] makes a socket for one purpose: the sound that is played, the sound that
//!    is heard, or what the Space is doing.
//! 3. At each step of the timer, [`SoundCard::tick`] takes the time that has passed, reads as much
//!    from the microphone's link, moves the card on, and sends out what the apps played.
//!
//! Sending never waits. If a reader is too slow it loses sound, so that nothing outside can hold up
//! the VM.
//!
//! Where it fits:
//! - `apple.rs` attaches the card and hands out the links.
//! - The links lead to `sealedoff-play` (`crates/sound-macos`) and `sealedoff-listen`
//!   (`crates/listen-macos`), and to the engine.

use sealedoff_hypervisor::{SoundLink, SOUND_LISTENING, SOUND_PLAYING};
use sealedoff_sound::card::{Card, Element, Now};
use sealedoff_sound::link::{encode, Reader, MAX_MESSAGE};
use sealedoff_sound::{Clock, CHANNELS, MAX_ADVANCE, RATE};
use std::ffi::c_void;
use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::{Arc, Mutex};

/// One buffer that the guest lent, given back when this is dropped. The pointer is a retained
/// `VZVirtioQueueElement` that belongs to this value alone.
struct Buffer(*mut c_void);

impl Drop for Buffer {
    fn drop(&mut self) {
        // SAFETY: the element is retained, and is given up once, here.
        unsafe { so_snd_return(self.0) }
    }
}

impl Element for Buffer {
    fn readable(&self) -> usize {
        // SAFETY: the element is retained until this value is dropped.
        unsafe { so_snd_readable(self.0) }
    }
    fn writable(&self) -> usize {
        // SAFETY: the element is retained until this value is dropped.
        unsafe { so_snd_writable(self.0) }
    }
    fn read(&mut self, into: &mut [u8]) -> bool {
        // SAFETY: the element is retained until this value is dropped, and `into` is passed with
        // its own length.
        unsafe { so_snd_read(self.0, into.as_mut_ptr().cast(), into.len()) != 0 }
    }
    fn write(&mut self, from: &[u8]) -> bool {
        // SAFETY: the element is retained until this value is dropped, and `from` is passed with
        // its own length.
        unsafe { so_snd_write(self.0, from.as_ptr().cast(), from.len()) != 0 }
    }
}

/// The most frames of microphone sound that wait for the Space's apps: 60 ms. What is older is
/// dropped, so a hold-up never becomes a delay that stays.
const HEARD_ROOM: usize = RATE * 60 / 1000;
/// How many frames must have arrived before the first of them is handed over: 20 ms.
const HEARD_READY: usize = RATE * 20 / 1000;
/// How many frames are still sent after the last stream has stopped, so that its fade is heard: 100
/// ms.
const AFTER: usize = RATE / 10;

/// The link that the microphone's sound arrives on. Without one the apps hear silence.
struct Hearing {
    link: OwnedFd,
    reader: Reader,
    /// Whether enough sound had arrived to begin handing it over. False again once the link has run
    /// dry.
    flows: bool,
}

/// The sound card of one VM, with its clock and its links.
pub struct SoundCard {
    card: Card<Buffer>,
    clock: Clock,
    /// The link for what the apps play.
    played: Option<OwnedFd>,
    /// The link for what the Space is doing with the card.
    state: Option<OwnedFd>,
    /// The link for what the microphone hears.
    hearing: Option<Hearing>,
    /// The state last sent on `state`.
    said: u8,
    /// Frames still to be sent on `played` ([`AFTER`]).
    after: usize,
}

// SAFETY: only the guest's buffers are not `Send` by themselves. They are taken, used and returned
// on the device's queue alone, and a card is only reached with its lock held.
unsafe impl Send for SoundCard {}

/// The card, shared by the [`CardHandle`] and `sound.m`.
type Shared = Arc<Mutex<SoundCard>>;

impl SoundCard {
    /// Returns the state of the card as the byte that is sent on the state link.
    fn flags(now: Now) -> u8 {
        let mut f = 0;
        if now.sounding {
            f |= SOUND_PLAYING;
        }
        if now.listening {
            f |= SOUND_LISTENING;
        }
        f
    }

    /// Sends the Space's state if it has changed. Returns whether the clock must run.
    fn settle(&mut self) -> bool {
        let now = self.card.now();
        let flags = Self::flags(now);
        if flags != self.said {
            self.said = flags;
            keep(&mut self.state, &[flags]);
        }
        if now.playing {
            self.after = AFTER;
        }
        let runs = now.playing || now.listening || self.after > 0;
        if !runs {
            self.clock.stop();
        }
        runs
    }

    /// Moves the sound on by the time that has passed since the last step. Returns whether the
    /// clock must run.
    fn tick(&mut self) -> bool {
        let frames = self.clock.due(uptime());
        if frames > 0 {
            let mut heard = [0i16; MAX_ADVANCE * CHANNELS];
            let mut played = [0i16; MAX_ADVANCE * CHANNELS];
            let n = frames * CHANNELS;
            self.hear(&mut heard[..n]);
            self.card.advance(&heard[..n], &mut played[..n]);
            if self.after > 0 {
                let mut m = [0u8; MAX_MESSAGE];
                let len = encode(&played[..n], &mut m);
                keep(&mut self.played, &m[..len]);
                self.after = self.after.saturating_sub(frames);
            }
        }
        self.settle()
    }

    /// Fills `into` with the next samples from the microphone's link. Leaves it as it is, which is
    /// silence, if there are none.
    fn hear(&mut self, into: &mut [i16]) {
        let Some(h) = &mut self.hearing else { return };
        let mut m = [0u8; MAX_MESSAGE + 1];
        // Take what has arrived, but only so many messages, so that a sender can't hold the card
        // up.
        for _ in 0..16 {
            // SAFETY: the socket is open, and `m` is passed with its own length.
            let got = unsafe {
                libc::recv(
                    h.link.as_raw_fd(),
                    m.as_mut_ptr().cast(),
                    m.len(),
                    libc::MSG_DONTWAIT,
                )
            };
            if got < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock {
                break;
            }
            // The other end has closed, or sent something that is no message of this link. Nothing
            // more is accepted from it.
            if got <= 0 || h.reader.push(&m[..got as usize]).is_err() {
                return self.deafen();
            }
        }
        // Hand sound over only once enough has arrived to go on evenly.
        h.flows = if h.flows {
            !h.reader.is_empty()
        } else {
            h.reader.len() >= HEARD_READY
        };
        if h.flows {
            h.reader.take(into);
        }
    }

    /// Closes the microphone's link. The apps hear silence from now on, also in place of what was
    /// heard before and not yet handed to them.
    fn deafen(&mut self) {
        self.hearing = None;
        self.card.forget_heard();
    }

    /// Makes a new link of the kind `which` and returns its other end. A link of that kind made
    /// earlier is closed. `None` if no socket can be made.
    fn link(&mut self, which: SoundLink) -> Option<OwnedFd> {
        let (ours, theirs) = pair()?;
        match which {
            SoundLink::Played => self.played = Some(ours),
            SoundLink::State => {
                self.state = Some(ours);
                keep(&mut self.state, &[self.said]);
            }
            SoundLink::Heard => {
                self.deafen();
                self.hearing = Some(Hearing {
                    link: ours,
                    reader: Reader::new(HEARD_ROOM),
                    flows: false,
                });
            }
        }
        Some(theirs)
    }
}

/// Sends `message` on `link` without waiting. If the reader is behind, the message is lost. If the
/// reader has gone, the link is closed.
fn keep(link: &mut Option<OwnedFd>, message: &[u8]) {
    let Some(fd) = link else { return };
    // SAFETY: the socket is open, and `message` is passed with its own length.
    let rc = unsafe {
        libc::send(
            fd.as_raw_fd(),
            message.as_ptr().cast(),
            message.len(),
            libc::MSG_DONTWAIT,
        )
    };
    if rc < 0 {
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::WouldBlock && e.raw_os_error() != Some(libc::ENOBUFS) {
            *link = None;
        }
    }
}

/// The size of a link's buffers, in bytes: room for about 60 ms of sound.
const LINK_ROOM: libc::c_int = 16 * 1024;

/// Returns the two ends of a new link. Writing to one whose other end has gone gives an error, not
/// a signal that would end the process.
fn pair() -> Option<(OwnedFd, OwnedFd)> {
    let ends = crate::apple::datagram_pair(LINK_ROOM).ok()?;
    let on: libc::c_int = 1;
    for end in [&ends.0, &ends.1] {
        // SAFETY: `end` is an open descriptor, and the `int` is passed with its size.
        let rc = unsafe {
            libc::setsockopt(
                end.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_NOSIGPIPE,
                (&raw const on).cast(),
                std::mem::size_of_val(&on) as libc::socklen_t,
            )
        };
        if rc != 0 {
            return None;
        }
    }
    Some(ends)
}

/// Returns for how many nanoseconds this Mac has been awake since it started.
fn uptime() -> u64 {
    // SAFETY: the call takes a number and returns a number.
    unsafe { clock_gettime_nsec_np(libc::CLOCK_UPTIME_RAW) }
}

/// The sound card of a VM, as `apple.rs` keeps it with the VM. Dropping it ends the card.
pub struct CardHandle {
    /// The device (a handle from `sound.m`).
    handle: *mut c_void,
    shared: Shared,
}

// SAFETY: the handle belongs to this value alone, and any thread may release it, because that waits
// for the device's queue. The rest is behind a lock.
unsafe impl Send for CardHandle {}

impl CardHandle {
    /// Adds a card to a VM's configuration. No sound leaves it until a link is taken.
    ///
    /// # Safety
    ///
    /// `configuration` must be a live `VZVirtualMachineConfiguration`.
    pub unsafe fn attach(configuration: *mut c_void) -> CardHandle {
        let shared: Shared = Arc::new(Mutex::new(SoundCard {
            card: Card::default(),
            clock: Clock::default(),
            played: None,
            state: None,
            hearing: None,
            said: 0,
            after: 0,
        }));
        // A second reference to the card, for `sound.m`.
        let theirs = Arc::into_raw(shared.clone()) as *mut c_void;
        let config = Card::<Buffer>::config();
        // SAFETY: the caller promises a live configuration. `config` is passed with its own length
        // and copied. `theirs` is a reference of its own, which `so_snd_release` gives up.
        let handle =
            unsafe { so_snd_attach(configuration, theirs, config.as_ptr().cast(), config.len()) };
        CardHandle { handle, shared }
    }

    /// Makes a new link and returns its other end; see [`SoundLink`]. `None` if no socket can be
    /// made.
    pub fn link(&self, which: SoundLink) -> Option<OwnedFd> {
        self.shared.lock().unwrap().link(which)
    }
}

impl Drop for CardHandle {
    fn drop(&mut self) {
        // SAFETY: the handle is from `so_snd_attach`, and is released once, here.
        unsafe { so_snd_release(self.handle) }
    }
}

// The functions that `sound.m` calls, on the device's queue. Their `card` is the reference that
// `attach` gave to it, which stays valid until `sound.m` returns it with `so_snd_free`.

/// Runs `f` on the card with its lock held, and returns its answer as a C `int`.
///
/// # Safety
///
/// `card` must be the reference that [`CardHandle::attach`] made, not yet freed.
unsafe fn with(card: *mut c_void, f: impl FnOnce(&mut SoundCard) -> bool) -> i32 {
    // SAFETY: `Arc::into_raw` made the pointer from this type, and it has not been freed.
    let shared = unsafe { &*(card as *const Mutex<SoundCard>) };
    f(&mut shared.lock().unwrap()) as i32
}

/// Takes one buffer that the guest put into queue number `queue`. Returns whether the clock must
/// run.
///
/// # Safety
///
/// `card` as for [`with`]. `element` must be a retained `VZVirtioQueueElement`, which then belongs
/// to the card.
#[no_mangle]
unsafe extern "C" fn so_snd_take(card: *mut c_void, queue: u16, element: *mut c_void) -> i32 {
    let buffer = Buffer(element);
    // SAFETY: the caller promises that the card is as `with` requires.
    unsafe {
        with(card, |c| {
            c.card.take(queue as usize, buffer);
            c.settle()
        })
    }
}

/// Moves the sound on by one step of the clock. Returns whether the clock must go on.
///
/// # Safety
///
/// `card` as for [`with`].
#[no_mangle]
unsafe extern "C" fn so_snd_tick(card: *mut c_void) -> i32 {
    // SAFETY: the caller promises that the card is as `with` requires.
    unsafe { with(card, SoundCard::tick) }
}

/// Gives every buffer back and returns the card to its first state.
///
/// # Safety
///
/// `card` as for [`with`].
#[no_mangle]
unsafe extern "C" fn so_snd_reset(card: *mut c_void) {
    // SAFETY: the caller promises that the card is as `with` requires.
    unsafe {
        with(card, |c| {
            c.card.reset();
            c.after = 0;
            c.settle()
        })
    };
}

/// Gives up the reference to the card that `sound.m` had.
///
/// # Safety
///
/// `card` as for [`with`]. `into` must be a place for `room` bytes.
#[no_mangle]
unsafe extern "C" fn so_snd_save(card: *mut c_void, into: *mut c_void, room: usize) -> usize {
    let mut state = Vec::new();
    // SAFETY: the caller promises about the card what `with` requires.
    unsafe {
        with(card, |c| {
            state = c.card.save();
            c.after = 0;
            c.settle()
        })
    };
    if state.len() > room {
        return 0;
    }
    // SAFETY: the state fits, as was just checked, and the two can't overlap, because `state` was
    // made here.
    unsafe { std::ptr::copy_nonoverlapping(state.as_ptr(), into.cast(), state.len()) };
    state.len()
}

/// # Safety
///
/// `card` as for [`with`]. `from` must hold `len` bytes, and may be null when `len` is 0.
#[no_mangle]
unsafe extern "C" fn so_snd_restore(card: *mut c_void, from: *const c_void, len: usize) -> i32 {
    let state = match len {
        0 => &[][..],
        // SAFETY: the caller promises that `from` holds `len` bytes.
        _ => unsafe { std::slice::from_raw_parts(from.cast::<u8>(), len) },
    };
    // SAFETY: the caller promises about the card what `with` requires.
    unsafe { with(card, |c| c.card.restore(state)) }
}

/// # Safety
///
/// `card` as for [`with`]. It must not be used again.
#[no_mangle]
unsafe extern "C" fn so_snd_free(card: *mut c_void) {
    // SAFETY: `Arc::into_raw` made the pointer from this type, and it is given up here.
    drop(unsafe { Arc::from_raw(card as *const Mutex<SoundCard>) });
}

// The same declarations as in `ffi.h`, except for the clock, which is the system's. What each
// function does is written above its definition in `sound.m`.
extern "C" {
    fn clock_gettime_nsec_np(clock: libc::clockid_t) -> u64;
    fn so_snd_attach(
        configuration: *mut c_void,
        card: *mut c_void,
        config: *const c_void,
        config_len: usize,
    ) -> *mut c_void;
    fn so_snd_release(handle: *mut c_void);
    fn so_snd_readable(e: *mut c_void) -> usize;
    fn so_snd_writable(e: *mut c_void) -> usize;
    fn so_snd_read(e: *mut c_void, into: *mut c_void, n: usize) -> i32;
    fn so_snd_write(e: *mut c_void, from: *const c_void, n: usize) -> i32;
    fn so_snd_return(e: *mut c_void);
}
