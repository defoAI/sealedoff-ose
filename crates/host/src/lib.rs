// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs SealedOff's engine as a program of its own, with its menu bar icon and its questions.
//!
//! The Mac app around it is another program, which is not trusted: it calls the commands that these
//! files define over a socket (`door.rs`), and `control/sure.rs` decides which of them the user is
//! asked about first. Each Space's virtual machine runs in a process of its own,
//! `sealedoff-vmm` (VM-1), and its windows open on the Mac through the desktop session
//! (`sealedoff-desktop-macos`), which also decides every paste between Spaces (PO-1).
//!
//! How it works:
//! 1. This file refuses, at compile time, a release build that has a feature meant only for
//!    development.
//! 2. `run` hands over to `engine`, which opens the engine and registers the commands.
//! 3. The app's page asks for the `overview` every second and draws from it. Slow work, such as unlocking
//!    or installing, runs away from the UI thread.
//!
//! Where it fits:
//! - `main.rs` calls `run`, and nothing else is in the program.
//! - What is decided and kept is in `crates/engine`; what the Mac draws is in
//!   `crates/platform-macos`.
//!
//! The files and folders beside this one:
//! - `engine/`: opens the engine, holds the app's state, and has most of the page's commands.
//! - `spaces.rs`: what the page shows of every Space, as plain data.
//! - `jobs.rs`: runs builds, installs and updates one after another.
//! - `clone.rs`: another Space like one that is there, with or without its files.
//! - `ready.rs`: templates that hold a Space's data, and the copying of that data.
//! - `spacefile.rs`: adds a Space from a Space file, and saves one as a file.
//! - `updates.rs`: the Updates page, and the restarts that put updates to use.
//! - `addapps.rs`: restarts a Space for an app that was just added to it.
//! - `waysin.rs`: the master password and the recovery key.
//! - `secrets.rs`: the windows in which a password or a key is typed or shown.
//! - `terms.rs`: the terms, and the user's agreement to them.
//! - `advanced.rs`: Rules, Snapshots, the Audit log, and Engine & keys.
//! - `alwayson.rs`: Spaces that keep running, the menu bar icon, and quitting.
//! - `menubar/`: the panel under the menu bar icon.
//! - `devices.rs` and `microphone.rs`: that panel's sections for USB devices and for the
//!   microphone.
//! - `output.rs`: follows where the Mac plays sound, for the Spaces that play.
//! - `notify.rs`: the app's notifications.
//! - `newer.rs`: finds out about a newer SealedOff, and says when it is installed.
//! - `renew.rs`: gets that version, checks it and puts it in this one's place.
//! - `control/`: the socket through which an assistant works SealedOff.
//! - `util.rs`: threads, times and file names that several of these need.
//! - `devlog.rs`: the page's half of the development log.
//! - `journeys/`: commands for the tests that click through the app. `journeys_off.rs` takes its
//!   place in every other build.
//!
//! # Development builds
//!
//! A development build is one with debug assertions. A release build trusts only what is in its
//! signed bundle. A development build takes the Space image and the VM program from this checkout,
//! and keeps its state in a folder of its own. These environment variables name others:
//! - `SEALEDOFF_STATE`: the state folder (`~/Library/Application Support/SealedOff Spaces-dev`).
//! - `SEALEDOFF_IMAGE`: the signed Space image (`.cache/guest/space`).
//! - `SEALEDOFF_IMAGE_KEY`: the public key it is checked with (`.cache/keys/image.pub`).
//! - `SEALEDOFF_VMM`: the VM program (`target/release/sealedoff-vmm`, which
//!   `scripts/sealedoff-dev.sh` builds and signs).
//! - `SEALEDOFF_KEYS=se`: keeps keys in the Secure Enclave, with Touch ID, in a build with the
//!   feature `dev-keys`. Such a build otherwise uses a key store that protects nothing; every other
//!   build always uses the Secure Enclave.
//!
//! # Locks
//!
//! Locks are taken with `.lock().unwrap()`, as in the engine. A release build ends the whole
//! program on a panic (`Cargo.toml`), so none of its threads ever finds a poisoned lock; in a
//! development build a poisoned lock is a failure that should be seen.
//!
//! Two kinds of code take a poisoned lock as it is. One is work that must go on even then, because
//! it closes something or gives it back: locking with the Mac, wiping a copied secret, clearing the
//! mark that a Space is busy. The other is what runs for an assistant, where nothing may panic.
#![deny(clippy::undocumented_unsafe_blocks)]

// An optimised app that still trusted the checkout and the environment could be mistaken for a
// release, so the build stops here.
#[cfg(all(release_profile, debug_assertions))]
compile_error!("a release build has no debug assertions: they make it a development build");

// A shipped app keeps no log of what its Spaces do.
#[cfg(all(feature = "dev-log", not(debug_assertions)))]
compile_error!("the development log is for development builds: build without --features dev-log");

// The journeys answer the Mac's questions and pass for the user's Touch ID, so a release must not
// contain them.
#[cfg(all(feature = "ui-test", not(debug_assertions)))]
compile_error!("the journeys are never in a release: build without --features ui-test");

// The development key store keeps what opens its keys beside them, so it protects nothing.
#[cfg(all(feature = "dev-keys", not(debug_assertions)))]
compile_error!("a release keeps its keys in the Secure Enclave: build without --features dev-keys");

pub mod call;
mod spaces;

#[cfg(target_os = "macos")]
mod addapps;
#[cfg(target_os = "macos")]
mod advanced;
#[cfg(target_os = "macos")]
mod alwayson;
#[cfg(target_os = "macos")]
mod clone;
#[cfg(target_os = "macos")]
mod control;
#[cfg(target_os = "macos")]
mod devices;
#[cfg(all(target_os = "macos", feature = "dev-log"))]
mod devlog;
#[cfg(target_os = "macos")]
mod door;
#[cfg(target_os = "macos")]
mod engine;
#[cfg(target_os = "macos")]
mod jobs;
#[cfg(target_os = "macos")]
mod menubar;
#[cfg(target_os = "macos")]
mod microphone;
#[cfg(target_os = "macos")]
mod newer;
mod notify;
mod output;
#[cfg(target_os = "macos")]
mod pause;
#[cfg(target_os = "macos")]
mod ready;
#[cfg(target_os = "macos")]
mod renew;
#[cfg(target_os = "macos")]
mod secrets;
#[cfg(target_os = "macos")]
pub mod shell;
#[cfg(target_os = "macos")]
mod spacefile;
#[cfg(target_os = "macos")]
mod terms;
#[cfg(target_os = "macos")]
mod updates;
#[cfg(target_os = "macos")]
mod util;
#[cfg(target_os = "macos")]
mod waysin;
// The journeys' own commands are compiled only with `--features ui-test`. Every other build has the
// stand-in, which does nothing.
#[cfg(all(target_os = "macos", feature = "ui-test"))]
mod journeys;
#[cfg(all(target_os = "macos", not(feature = "ui-test")))]
#[path = "journeys_off.rs"]
mod journeys;

/// Runs the app until it quits.
#[cfg(target_os = "macos")]
pub fn run() {
    engine::run();
}

/// Says that the app needs macOS. The crate still compiles elsewhere, so that it can be checked
/// there.
#[cfg(not(target_os = "macos"))]
pub fn run() {
    eprintln!("SealedOff's app runs on macOS only");
}
