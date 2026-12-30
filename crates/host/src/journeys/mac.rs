// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes up the Mac that a journey runs on: its USB devices, sound output, microphones, power and
//! network.
//!
//! A journey must have the same result on every Mac, and must not use the devices of the Mac it
//! runs on. So the app asks the functions here, which answer with what a journey has set.
//!
//! Where it fits:
//! - Asked by `../engine/paths.rs` (devices), `../microphone.rs`, `../output.rs`, `../alwayson.rs`
//!   (power) and `../jobs.rs` (network).
//! - The commands are called mostly by the Mac app's journeys.

use super::enabled;
use crate::shell::Shared;
use sealedoff_command::command;
use sealedoff_hypervisor::{DeviceHost, Plugged, UsbIdentity};
use sealedoff_listen_macos::Microphone;
use std::sync::{Arc, Mutex};

/// The microphones the app finds in place of the Mac's own.
static MADE_UP: Mutex<Vec<Microphone>> = Mutex::new(Vec::new());

/// The drives the app finds plugged in: the number of the port, the maker and the name.
static PLUGGED: Mutex<Vec<(u64, String, String)>> = Mutex::new(Vec::new());

/// Returns the made-up microphones, or `None` if no test runs.
pub fn microphones() -> Option<Vec<Microphone>> {
    enabled().then(|| MADE_UP.lock().unwrap().clone())
}

/// Pretends that the Mac now plays on headphones (`personal` is true) or on other speakers. Without
/// `personal` it plays on [`SPEAKERS`] again, as at the start of every run.
#[command]
pub fn test_output(app: Shared<'_>, personal: Option<bool>) {
    let made_up = |personal| sealedoff_engine::sound::OutputNow { id: 1, personal };
    app.desktop
        .output_is(Some(personal.map_or(SPEAKERS, made_up)));
}

/// The made-up speakers that every run starts with, so that it does not depend on what this Mac
/// plays on.
pub const SPEAKERS: sealedoff_engine::sound::OutputNow = sealedoff_engine::sound::OutputNow {
    id: 2,
    personal: false,
};

/// Returns whether the Mac is on power. During a test it always is.
pub fn on_power() -> bool {
    enabled() || sealedoff_platform_macos::on_power()
}

/// Returns whether this run must do without the network, so that it fetches nothing even on a Mac
/// that has one.
pub fn needs_no_network() -> bool {
    enabled() && !super::test_network()
}

/// Returns what tells the app about USB devices: the made-up drives during a test, otherwise the
/// Mac's own.
pub fn devices() -> Arc<dyn DeviceHost> {
    match enabled() {
        true => Arc::new(Desk),
        false => Arc::new(sealedoff_platform_macos::devices::MacDevices::new()),
    }
}

/// The made-up drives. None can be handed to a Space, just as in a copy of SealedOff that Apple's
/// permission is missing from.
struct Desk;

impl DeviceHost for Desk {
    fn plugged(&self) -> Vec<Plugged> {
        let all = PLUGGED.lock().unwrap();
        all.iter()
            .map(|(at, maker, name)| Plugged {
                at: *at,
                identity: UsbIdentity {
                    vendor: 0x1209,
                    product: 1,
                    class: 0,
                    // The numbers by which a USB device says that it is a drive.
                    interfaces: vec![(8, 6, 80)],
                },
                maker: maker.clone(),
                name: name.clone(),
                serial: String::new(),
                bytes: Some(32_000_000_000),
                open_here: false,
            })
            .collect()
    }
}

/// Sets which drives are plugged in: the number of the port, the maker and the name of each.
#[command]
pub fn test_devices(all: Vec<(u64, String, String)>) {
    *PLUGGED.lock().unwrap() = all;
}

/// Sets which microphones the Mac has: the id and the name of each. In a development build,
/// `sealedoff-listen` hears a tone of 440 Hz from the microphone `test:tone`.
#[command]
pub fn test_microphones(all: Vec<(String, String)>) {
    let all = all.into_iter();
    let all = all.map(|(id, name)| sealedoff_listen_macos::Microphone { id, name });
    *MADE_UP.lock().unwrap() = all.collect();
}
