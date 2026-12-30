// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Finds out which output the Mac plays on, and whether only the user can hear it.
//!
//! When headphones are unplugged, macOS moves the sound to the speakers by itself. SealedOff keeps
//! Spaces silent then, until the user agrees. For that it has to tell one output from another and
//! headphones from speakers.
//!
//! How it works:
//! - [`Where::now`] asks Core Audio for the current output, and makes an id from its name for it.
//! - [`Where::personal`] looks at how the output is connected and what it says it is.
//! - [`on_change`] calls a function whenever the Mac moves to another output.
//!
//! Where it fits:
//! - The app follows the output with it (`crates/host/src/output.rs`), and so does the player
//!   (`play.rs`).
//! - The declarations at the top are Core Audio's C functions; its constants are four letters each.

use std::ffi::{c_char, c_void};
use std::ptr::null;

/// Turns four letters into the number that Core Audio uses for them.
const fn code(s: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*s)
}

/// Core Audio's object for the Mac's sound as a whole (kAudioObjectSystemObject).
const SYSTEM: u32 = 1;
/// Core Audio's names for a property of the whole device, a property of its output side, and the
/// output that the Mac uses now.
const GLOBAL: u32 = code(b"glob");
const OUTPUT: u32 = code(b"outp");
const DEFAULT_OUTPUT: u32 = code(b"dOut");

/// Names one property of a Core Audio object. The layout is Apple's AudioObjectPropertyAddress.
#[repr(C)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

/// Core Foundation's number for the text encoding UTF-8 (kCFStringEncodingUTF8).
const UTF8: u32 = 0x0800_0100;

/// The function that Core Audio calls when a property changes.
type Listener = extern "C" fn(u32, u32, *const Address, *mut c_void) -> i32;

#[link(name = "CoreAudio", kind = "framework")]
extern "C" {
    fn AudioObjectGetPropertyDataSize(
        object: u32,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
    ) -> i32;
    fn AudioObjectGetPropertyData(
        object: u32,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
        data: *mut c_void,
    ) -> i32;
    fn AudioObjectSetPropertyData(
        object: u32,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: u32,
        data: *const c_void,
    ) -> i32;
    fn AudioObjectAddPropertyListener(
        object: u32,
        address: *const Address,
        listener: Listener,
        with: *mut c_void,
    ) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFStringGetCString(s: *const c_void, into: *mut c_char, size: isize, encoding: u32) -> u8;
    fn CFRelease(o: *const c_void);
}

/// Returns the address of property `selector` in `scope`.
fn address(selector: u32, scope: u32) -> Address {
    Address {
        selector,
        scope,
        element: 0,
    }
}

/// Reads a property that is one 32-bit number. Returns `None` if the object does not have it.
fn number(object: u32, selector: u32, scope: u32) -> Option<u32> {
    let (mut v, mut size) = (0u32, 4u32);
    let a = address(selector, scope);
    // SAFETY: the call writes at most `size` bytes, which is the size of `v`.
    let rc = unsafe {
        AudioObjectGetPropertyData(object, &a, 0, null(), &mut size, (&raw mut v).cast())
    };
    (rc == 0 && size == 4).then_some(v)
}

/// Reads a property that is a string. Returns `None` if the object does not have it.
fn text(object: u32, selector: u32) -> Option<String> {
    let mut s: *const c_void = null();
    let mut size = std::mem::size_of_val(&s) as u32;
    let a = address(selector, GLOBAL);
    // SAFETY: the first call writes a pointer to a string that this function then owns, and
    // releases once. The second writes at most as many bytes as it is told, with a zero at the end
    // if it succeeds.
    unsafe {
        let rc = AudioObjectGetPropertyData(object, &a, 0, null(), &mut size, (&raw mut s).cast());
        if rc != 0 || s.is_null() {
            return None;
        }
        let mut b = [0u8; 512];
        let ok = CFStringGetCString(s, b.as_mut_ptr().cast(), b.len() as isize, UTF8);
        CFRelease(s);
        let end = b.iter().position(|c| *c == 0)?;
        (ok != 0).then(|| String::from_utf8_lossy(&b[..end]).into_owned())
    }
}

/// Returns the output streams of `device`. A device has one for each group of channels.
fn streams(device: u32) -> Vec<u32> {
    let a = address(code(b"stm#"), OUTPUT);
    let mut size = 0u32;
    // SAFETY: the second call writes at most `size` bytes, which the first call returned and `v`
    // has room for. If the list grew in between, it is cut off.
    unsafe {
        if AudioObjectGetPropertyDataSize(device, &a, 0, null(), &mut size) != 0 {
            return Vec::new();
        }
        let mut v = vec![0u32; size as usize / 4];
        size = (v.len() * 4) as u32;
        if AudioObjectGetPropertyData(device, &a, 0, null(), &mut size, v.as_mut_ptr().cast()) != 0
        {
            return Vec::new();
        }
        v.truncate(size as usize / 4);
        v
    }
}

/// Decides whether an output is meant for one person's ears, from how it is connected and what it
/// says it is.
///
/// Everything on Bluetooth counts as personal, since a headset often does not say what it is. A
/// speaker that is taken for headphones costs the user only one more click.
fn personal(transport: Option<u32>, source: Option<u32>, terminals: &[u32]) -> bool {
    const HEADPHONES: u32 = code(b"hdph");
    // The USB standard's numbers for headphones, a head-mounted display and a headset.
    const USB: [u32; 3] = [0x0302, 0x0304, 0x0402];
    matches!(transport, Some(t) if t == code(b"blue") || t == code(b"blea"))
        || source == Some(code(b"hdpn"))
        || terminals
            .iter()
            .any(|t| *t == HEADPHONES || USB.contains(t))
}

/// One output of the Mac. `device` is Core Audio's number for it. `id` tells it from other outputs
/// without naming it: it is the same in every process, and never 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Where {
    pub device: u32,
    pub id: u64,
}

/// Makes the id of an output from the unique name that Core Audio has for it.
fn id(uid: &str) -> u64 {
    let h = uid.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ b as u64).wrapping_mul(0x0100_0000_01b3)
    });
    h.max(1)
}

impl Where {
    /// Returns the output that the Mac uses now, or `None` if it has none.
    pub fn now() -> Option<Where> {
        Self::of(number(SYSTEM, DEFAULT_OUTPUT, GLOBAL).filter(|d| *d != 0)?)
    }

    /// Returns the output with Core Audio's number `device`, or `None` if there is none.
    pub fn of(device: u32) -> Option<Where> {
        Some(Where {
            device,
            id: id(&text(device, code(b"uid "))?),
        })
    }

    /// Returns whether only the user hears this output, as with headphones.
    pub fn personal(&self) -> bool {
        let terminals: Vec<u32> = streams(self.device)
            .into_iter()
            .filter_map(|s| number(s, code(b"term"), GLOBAL))
            .collect();
        personal(
            number(self.device, code(b"tran"), GLOBAL),
            number(self.device, code(b"ssrc"), OUTPUT),
            &terminals,
        )
    }
}

/// Lets Core Audio report changes on a thread of its own. The player has no run loop, on which they
/// would arrive otherwise.
pub(crate) fn on_a_thread_of_its_own() {
    let none: *const c_void = null();
    let a = address(code(b"rnlp"), GLOBAL);
    // SAFETY: the value of the property is one pointer, passed by its address. Null stands for no
    // run loop.
    unsafe {
        AudioObjectSetPropertyData(
            SYSTEM,
            &a,
            0,
            null(),
            std::mem::size_of_val(&none) as u32,
            (&raw const none).cast(),
        );
    }
}

/// The function to call when the output changes.
type Changed = Box<dyn Fn() + Send + Sync>;

/// Core Audio calls this when the output changes; it calls the function given to [`on_change`].
extern "C" fn changed(_: u32, _: u32, _: *const Address, with: *mut c_void) -> i32 {
    // SAFETY: `with` is the box that `on_change` made and never frees.
    unsafe { (*(with as *const Changed))() };
    0
}

/// Calls `f` whenever the Mac moves to another output, until the program ends.
pub fn on_change(f: impl Fn() + Send + Sync + 'static) {
    let f: *mut Changed = Box::into_raw(Box::new(Box::new(f)));
    let a = address(DEFAULT_OUTPUT, GLOBAL);
    // SAFETY: `f` is never freed, so it may be called for as long as the program runs.
    if unsafe { AudioObjectAddPropertyListener(SYSTEM, &a, changed, f.cast()) } != 0 {
        eprintln!("SealedOff: where this Mac plays can't be followed");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headphones_are_told_from_speakers() {
        let built_in = Some(code(b"bltn"));
        assert!(personal(built_in, Some(code(b"hdpn")), &[]));
        assert!(personal(built_in, None, &[code(b"hdph")]));
        assert!(personal(Some(code(b"usb ")), None, &[0x0301, 0x0402]));
        assert!(personal(Some(code(b"blue")), None, &[code(b"spkr")]));
        assert!(!personal(
            built_in,
            Some(code(b"ispk")),
            &[code(b"spkr"), 0]
        ));
        assert!(!personal(Some(code(b"hdmi")), None, &[]));
        assert!(!personal(None, None, &[]), "unknown is a speaker");
    }

    #[test]
    fn this_macs_output_has_an_id_that_stays() {
        // A Mac without any output has nothing to check here.
        if let Some(w) = Where::now() {
            assert_ne!(w.id, 0);
            assert_eq!(Where::of(w.device), Some(w));
        }
    }
}
