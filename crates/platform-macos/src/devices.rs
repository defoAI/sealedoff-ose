// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Lists the USB devices plugged into the Mac, and gets one from macOS for a Space.
//!
//! This is the Rust half of `devices.m`, which explains how macOS hands over a device and why
//! SealedOff listens for one only while it is needed. This file implements [`DeviceHost`] with it,
//! and remembers what a device looked like before the Mac lost it.
//!
//! Where it fits:
//! - The app and the CLI make a [`MacDevices`] and give it to the engine, which knows only the
//!   trait.
//! - `crates/desktop-macos/src/devices.rs` goes through the steps of a handover: close, claim,
//!   release.

use crate::cstr::taken;
use sealedoff_hypervisor::process::MAX_TOKEN;
use sealedoff_hypervisor::{Claim, DeviceHost, PlatformError, Plugged, UsbIdentity};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

/// One device as `so_dev_plugged` writes it. The fields are those of [`Plugged`]; `held` says that
/// an app or a VM has the device, so the Mac can't use it.
#[derive(serde::Deserialize)]
struct Raw {
    at: u64,
    vendor: u16,
    product: u16,
    class: u8,
    interfaces: Vec<(u8, u8, u8)>,
    maker: String,
    name: String,
    serial: String,
    bytes: Option<u64>,
    open_here: bool,
    held: bool,
}

/// What each device showed when the Mac last had it: its interfaces, and a drive's size. A device
/// that the Mac can't use shows neither. The key is its port, maker, model and serial number.
type Seen = HashMap<(u64, u16, u16, String), (Vec<(u8, u8, u8)>, Option<u64>)>;

/// The devices plugged into this Mac.
#[derive(Default)]
pub struct MacDevices {
    seen: Mutex<Seen>,
}

impl MacDevices {
    /// Makes the list without reading or taking anything.
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads what is plugged in. The flag says whether an app or a VM has the device.
    fn read(&self) -> Vec<(Plugged, bool)> {
        // SAFETY: a string made for this call, or null; it is copied and freed once.
        let Some(said) = (unsafe { taken(so_dev_plugged()) }) else {
            return Vec::new();
        };
        let raw: Vec<Raw> = match serde_json::from_str(&said) {
            Ok(r) => r,
            Err(e) => {
                sealedoff_devlog::event!(
                    Error,
                    "device",
                    "-",
                    "what is plugged in could not be read: {e}"
                );
                Vec::new()
            }
        };
        let mut seen = self.seen.lock().unwrap();
        // Forget what was unplugged, so that the next device in that port is read afresh.
        seen.retain(|k, _| {
            raw.iter().any(|r| {
                (r.at, r.vendor, r.product, r.serial.as_str()) == (k.0, k.1, k.2, k.3.as_str())
            })
        });
        raw.into_iter()
            .map(|r| {
                // A device without interfaces is one the Mac can't use now: fill in what it showed
                // before.
                let key = (r.at, r.vendor, r.product, r.serial.clone());
                let (interfaces, bytes) = if r.interfaces.is_empty() {
                    seen.get(&key).cloned().unwrap_or((Vec::new(), r.bytes))
                } else {
                    let entry = seen.entry(key).or_default();
                    entry.0 = r.interfaces.clone();
                    if r.bytes.is_some() {
                        entry.1 = r.bytes;
                    }
                    (r.interfaces, r.bytes.or(entry.1))
                };
                (
                    Plugged {
                        at: r.at,
                        identity: UsbIdentity {
                            vendor: r.vendor,
                            product: r.product,
                            class: r.class,
                            interfaces,
                        },
                        maker: r.maker,
                        name: r.name,
                        serial: r.serial,
                        bytes,
                        open_here: r.open_here,
                    },
                    r.held,
                )
            })
            .collect()
    }
}

impl DeviceHost for MacDevices {
    fn can_take(&self) -> bool {
        so_dev_can_take() == 1
    }

    fn plugged(&self) -> Vec<Plugged> {
        self.read().into_iter().map(|(p, _)| p).collect()
    }

    fn close_here(&self, device: &Plugged, wait: Duration) -> Result<bool, PlatformError> {
        Ok(so_dev_close_here(device.at, wait.as_secs_f64()) != 0)
    }

    fn claim(&self, device: &Plugged) -> Result<Claim, PlatformError> {
        let mut token = vec![0u8; MAX_TOKEN];
        let mut len = 0usize;
        let mut err = [0 as std::ffi::c_char; 256];
        // SAFETY: two buffers with their lengths and a number to write to, all outliving the call.
        let rc = unsafe {
            so_dev_claim(
                device.at,
                device.identity.vendor,
                device.identity.product,
                token.as_mut_ptr(),
                token.len(),
                &mut len,
                err.as_mut_ptr(),
                err.len(),
            )
        };
        match rc {
            1 => {
                token.truncate(len);
                Ok(Claim::Token(token))
            }
            0 => Ok(Claim::Waiting),
            _ => {
                // SAFETY: zeroed before the call, which ends what it writes with a NUL.
                let why = unsafe { std::ffi::CStr::from_ptr(err.as_ptr()) };
                Err(PlatformError::Backend(why.to_string_lossy().into_owned()))
            }
        }
    }

    fn release(&self, device: &Plugged) {
        so_dev_release(device.at)
    }

    fn held_idle(&self) -> Vec<Plugged> {
        if so_dev_listening() == 0 {
            return Vec::new();
        }
        self.read()
            .into_iter()
            .filter(|(_, held)| *held)
            .map(|(p, _)| p)
            .collect()
    }
}

// SAFETY: these functions are in `devices.m`, with the same types. A `safe` one takes no pointer it
// could use wrongly, and may be called on any thread.
unsafe extern "C" {
    safe fn so_dev_plugged() -> *mut std::ffi::c_char;
    safe fn so_dev_can_take() -> i32;
    safe fn so_dev_close_here(at: u64, wait: f64) -> i32;
    fn so_dev_claim(
        at: u64,
        vendor: u16,
        product: u16,
        token: *mut u8,
        cap: usize,
        len: *mut usize,
        err: *mut std::ffi::c_char,
        errcap: usize,
    ) -> i32;
    safe fn so_dev_release(at: u64);
    safe fn so_dev_listening() -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reads the ports of the Mac the test runs on. A test program is not signed to take devices.
    #[test]
    fn what_is_plugged_in_is_read_without_taking_anything() {
        let mac = MacDevices::new();
        assert!(!mac.can_take(), "a test is not signed to take devices");
        let plugged = mac.plugged();
        for p in &plugged {
            println!(
                "{:#010x} {:04x}:{:04x} class {:02x} {:?} {:?} {:?} bytes {:?} open here {}",
                p.at,
                p.identity.vendor,
                p.identity.product,
                p.identity.class,
                p.identity.interfaces,
                p.maker,
                p.name,
                p.bytes,
                p.open_here
            );
            assert_ne!(p.at, 0, "every device is in a socket");
        }
        // No two devices share a port.
        let mut at: Vec<u64> = plugged.iter().map(|p| p.at).collect();
        at.sort();
        at.dedup();
        assert_eq!(at.len(), plugged.len());
        // Nothing is listened for, so SealedOff keeps no device from the Mac.
        assert!(mac.held_idle().is_empty());
        // A device that is not plugged in has nothing to close.
        let ghost = Plugged {
            at: 0xdead_beef,
            identity: UsbIdentity {
                vendor: 1,
                product: 1,
                class: 0,
                interfaces: vec![],
            },
            maker: String::new(),
            name: String::new(),
            serial: String::new(),
            bytes: None,
            open_here: false,
        };
        assert!(mac.close_here(&ghost, Duration::from_millis(100)).unwrap());
    }
}
