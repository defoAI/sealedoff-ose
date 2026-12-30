// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps the keys of Spaces with the Mac's Secure Enclave and Touch ID (SE-1, SE-2).
//!
//! The state folder has one main key, whose private half never leaves the Secure Enclave. Each
//! Space's key is encrypted ("wrapped") for it. Wrapping needs only the public half, so making a
//! Space asks the user nothing. Unwrapping happens in the chip and asks for Touch ID or the Mac's
//! password, with the Space's name in the prompt (SE-3).
//!
//! The files beside this one:
//! - `se.rs`: the key store that the engine uses, and which key file belongs to this Mac.
//! - `finger.rs`: asks for one finger, for something an assistant wants to do.
//! - `se.swift`: every call to Apple's CryptoKit and LocalAuthentication, for both.
//!
//! Where it fits:
//! - The app opens the key store in `crates/host/src/engine/paths.rs` and gives it to the engine,
//!   which knows it only as a `KeyStore`. The developer's CLI does the same.
//! - `crates/host/src/control` asks for a finger with [`Finger`] and [`FingerKey`].

#[cfg(target_os = "macos")]
mod se;
#[cfg(target_os = "macos")]
pub use se::SecureEnclaveKeyStore;

#[cfg(target_os = "macos")]
mod finger;
#[cfg(target_os = "macos")]
pub use finger::{Finger, FingerKey};
