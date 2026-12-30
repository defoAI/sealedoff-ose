// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests what a Space that keeps running needs from the Mac: staying awake, the login item, and the
//! end of the session.
//!
//! Where it fits:
//! - The functions are in `src/lib.rs`, over `src/alwayson.m`. The first test asks macOS's own
//!   `pmset` whether the Mac is really held awake.
#![cfg(target_os = "macos")]

use sealedoff_platform_macos::{login_item_state, on_power, session_ending, KeepAwake, LoginItem};
use std::process::Command;

/// Returns what `pmset` lists as keeping the Mac awake.
fn assertions() -> String {
    String::from_utf8_lossy(
        &Command::new("pmset")
            .args(["-g", "assertions"])
            .output()
            .unwrap()
            .stdout,
    )
    .into_owned()
}

#[test]
fn keep_awake_holds_the_mac_from_idle_sleep_until_dropped() {
    let reason = format!("SealedOff test {}", std::process::id());
    let held = KeepAwake::hold(&reason).expect("macOS gives the assertion");
    let now = assertions();
    assert!(now.contains(&reason), "pmset lists it while held");
    assert!(
        now.lines()
            .any(|l| l.contains(&reason) && l.contains("PreventUserIdleSystemSleep")),
        "as idle-sleep prevention: {now}"
    );
    drop(held);
    assert!(!assertions().contains(&reason), "and not once dropped");
}

/// A program outside an app bundle registers nothing, so the tests never change the Mac's login
/// items.
#[test]
fn a_test_binary_has_no_bundle_to_register_and_the_session_is_not_ending() {
    assert_eq!(login_item_state(), LoginItem::NoBundle);
    assert!(!session_ending());
    // Only that this call returns is tested, since the Mac may be plugged in or not.
    let _ = on_power();
}
