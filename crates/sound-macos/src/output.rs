// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Plays samples on one output of the Mac.
//!
//! This uses Apple's *output unit*, a component of AudioToolbox. It takes one format, stereo at 48
//! kHz, and converts that to what the device wants. The unit is bound to one device and never moves
//! to another by itself, so that sound meant for headphones can't reach the speakers.
//!
//! How it works:
//! 1. [`Output::new`] makes the unit for a device, sets the format, and names the function that
//!    supplies samples.
//! 2. After [`Output::start`], macOS calls that function on its audio thread whenever it needs
//!    more, and the function asks the [`Source`].
//! 3. Dropping the [`Output`] stops the unit first, and frees the source only after that.
//!
//! Where it fits:
//! - `play.rs` opens an output when there is something to hear, and supplies the source.
//! - Which device to use is found out in `device.rs`.

use std::ffi::c_void;
use std::ptr::null_mut;

// The property for the device that the unit plays on (kAudioOutputUnitProperty_CurrentDevice).
const CURRENT_DEVICE: u32 = 2000;
/// The property for the format of the samples (kAudioUnitProperty_StreamFormat).
const STREAM_FORMAT: u32 = 8;
/// The property for the function that supplies samples (kAudioUnitProperty_SetRenderCallback).
const SET_RENDER_CALLBACK: u32 = 23;
/// The unit as a whole (kAudioUnitScope_Global), and what goes into it (kAudioUnitScope_Input).
const GLOBAL: u32 = 0;
const INPUT: u32 = 1;
/// Samples are floating-point numbers without gaps (kAudioFormatFlagIsFloat and
/// kAudioFormatFlagIsPacked).
const FLOAT_AND_PACKED: u32 = 1 | 8;
/// Core Audio's error for a wrong argument (kAudio_ParamError).
const PARAM_ERROR: i32 = -50;
/// The error of [`Output::new`] when macOS has no output unit at all. Core Audio does not use this
/// number.
const NO_UNIT: i32 = -1;

/// Turns four letters into the number that Core Audio uses for them.
const fn code(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}

/// Describes which component to find. The layout is Apple's AudioComponentDescription.
#[repr(C)]
struct Description {
    kind: u32,
    subtype: u32,
    maker: u32,
    flags: u32,
    mask: u32,
}

/// Describes the format of samples. The layout is Apple's AudioStreamBasicDescription.
#[repr(C)]
struct Format {
    rate: f64,
    id: u32,
    flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels: u32,
    bits: u32,
    reserved: u32,
}

/// A list with one buffer to fill with samples. The layout is Apple's AudioBufferList.
#[repr(C)]
pub(crate) struct Buffers {
    count: u32,
    channels: u32,
    bytes: u32,
    data: *mut c_void,
}

/// The function that Core Audio calls for more samples.
type Render = extern "C" fn(*mut c_void, *mut u32, *const c_void, u32, u32, *mut Buffers) -> i32;

/// Such a function, with the pointer that is passed to it. The layout is Apple's
/// AURenderCallbackStruct.
#[repr(C)]
struct Callback {
    render: Render,
    with: *mut c_void,
}

#[link(name = "AudioToolbox", kind = "framework")]
extern "C" {
    fn AudioComponentFindNext(after: *mut c_void, what: *const Description) -> *mut c_void;
    fn AudioComponentInstanceNew(component: *mut c_void, unit: *mut *mut c_void) -> i32;
    fn AudioComponentInstanceDispose(unit: *mut c_void) -> i32;
    fn AudioUnitSetProperty(
        unit: *mut c_void,
        property: u32,
        scope: u32,
        element: u32,
        data: *const c_void,
        size: u32,
    ) -> i32;
    fn AudioUnitInitialize(unit: *mut c_void) -> i32;
    fn AudioOutputUnitStart(unit: *mut c_void) -> i32;
    fn AudioOutputUnitStop(unit: *mut c_void) -> i32;
}

/// Supplies the samples that an [`Output`] plays.
pub trait Source: Send {
    /// Fills `out` with the next stereo frames at 48 kHz. Called on the Mac's audio thread, so it
    /// must not wait for anything.
    fn fill(&mut self, out: &mut [f32]);
}

/// One output of the Mac, playing what `source` supplies. Dropping it stops the sound.
pub struct Output<S: Source> {
    unit: *mut c_void,
    /// While the unit runs, only the audio thread uses this.
    source: *mut S,
}

// SAFETY: an output unit may be used and ended from any thread, one at a time, and whoever owns the
// `Output` is alone with it. The source is `Send`, and only the audio thread touches it until the
// unit has stopped.
unsafe impl<S: Source> Send for Output<S> {}

/// Fills Core Audio's buffer from the source. Core Audio calls this on its audio thread.
extern "C" fn render<S: Source>(
    with: *mut c_void,
    _flags: *mut u32,
    _time: *const c_void,
    _bus: u32,
    frames: u32,
    buffers: *mut Buffers,
) -> i32 {
    // SAFETY: Core Audio calls this only between start and stop, on one thread at a time, with a
    // buffer list that is valid for the call. `with` is the source, which `Output` keeps until the
    // unit has stopped.
    unsafe {
        let b = &mut *buffers;
        let n = (frames as usize * 2).min(b.bytes as usize / 4);
        if b.count != 1 || b.data.is_null() {
            return PARAM_ERROR;
        }
        (*(with as *mut S)).fill(std::slice::from_raw_parts_mut(b.data.cast(), n));
    }
    0
}

impl<S: Source> Output<S> {
    /// Prepares an output on `device`, which does not play yet. The error is Core Audio's own
    /// number, or [`NO_UNIT`].
    pub fn new(device: u32, source: S) -> Result<Self, i32> {
        let ok = |rc: i32| if rc == 0 { Ok(()) } else { Err(rc) };
        // SAFETY: each struct has Apple's layout, and outlives the call that copies it. `unit` is
        // written before anything uses it. From then on `out` owns the unit and the source, and
        // frees both if a later call fails.
        unsafe {
            let what = Description {
                kind: code(b"auou"),
                subtype: code(b"ahal"),
                maker: code(b"appl"),
                flags: 0,
                mask: 0,
            };
            let component = AudioComponentFindNext(null_mut(), &what);
            if component.is_null() {
                return Err(NO_UNIT);
            }
            let mut unit = null_mut();
            ok(AudioComponentInstanceNew(component, &mut unit))?;
            let out = Output {
                unit,
                source: Box::into_raw(Box::new(source)),
            };
            // Bind the unit to the device.
            ok(AudioUnitSetProperty(
                unit,
                CURRENT_DEVICE,
                GLOBAL,
                0,
                (&raw const device).cast(),
                4,
            ))?;
            // The samples are packed 32-bit floats, with both channels in one buffer.
            let format = Format {
                rate: sealedoff_sound::RATE as f64,
                id: code(b"lpcm"),
                flags: FLOAT_AND_PACKED,
                bytes_per_packet: 8,
                frames_per_packet: 1,
                bytes_per_frame: 8,
                channels: 2,
                bits: 32,
                reserved: 0,
            };
            let callback = Callback {
                render: render::<S>,
                with: out.source.cast(),
            };
            let size = std::mem::size_of::<Format>() as u32;
            ok(AudioUnitSetProperty(
                unit,
                STREAM_FORMAT,
                INPUT,
                0,
                (&raw const format).cast(),
                size,
            ))?;
            let size = std::mem::size_of::<Callback>() as u32;
            ok(AudioUnitSetProperty(
                unit,
                SET_RENDER_CALLBACK,
                INPUT,
                0,
                (&raw const callback).cast(),
                size,
            ))?;
            ok(AudioUnitInitialize(unit))?;
            Ok(out)
        }
    }

    /// Starts to play. The error is Core Audio's own number.
    pub fn start(&self) -> Result<(), i32> {
        // SAFETY: the unit exists and is set up for as long as `self` lives.
        match unsafe { AudioOutputUnitStart(self.unit) } {
            0 => Ok(()),
            e => Err(e),
        }
    }
}

impl<S: Source> Drop for Output<S> {
    fn drop(&mut self) {
        // SAFETY: this `Output` owns the unit and the source, and frees both only here.
        unsafe {
            // This returns only after the audio thread has stopped using the source.
            AudioOutputUnitStop(self.unit);
            AudioComponentInstanceDispose(self.unit);
            drop(Box::from_raw(self.source));
        }
    }
}
