// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests with real windows that a question can be answered while other windows are behind it, and
//! cannot while one is in front.
//!
//! What counts as in front depends on how macOS lists its windows, which no made-up list can tell.
//! So this test is never quiet. Its windows stand past the right edge of the screen with two points
//! of them on it, let clicks through and don't take the front, so they disturb nobody.
//!
//! How it works:
//! 1. AppKit needs the main thread, so this is a program with a `main` of its own.
//! 2. It starts itself again for a window of another program, in front of the question or behind it.
//!
//! Where it fits:
//! - It tests `src/guard.m` with the alert that `src/question.m` makes.
//! - On a Mac without a screen it says so and tests nothing.

#[cfg(not(target_os = "macos"))]
fn main() {}

#[cfg(target_os = "macos")]
fn main() {
    use sealedoff_platform_macos::question::{test, Answer};
    use std::process::{Child, Command};

    /// How long another program's window stays, and how long to wait for the button, in seconds.
    const STAYS: f64 = 30.0;
    const WAIT: f64 = 10.0;

    let args: Vec<String> = std::env::args().collect();
    if let Some(place) = args.get(1).filter(|a| *a == "front" || *a == "behind") {
        test::window(place == "front", STAYS);
        return;
    }
    let window = |place: &str| -> Child {
        let me = std::env::current_exe().unwrap();
        Command::new(me).arg(place).spawn().unwrap()
    };
    let gone = |mut c: Child| {
        c.kill().unwrap();
        c.wait().unwrap();
    };
    let check = |what: &str, ok: bool| {
        println!("{} {what}", if ok { "ok  " } else { "FAIL" });
        ok
    };

    let behind = window("behind");
    if !test::show() {
        gone(behind);
        println!("skip: this Mac has no screen");
        return;
    }
    let mut ok = check(
        "with a window behind it, yes counts",
        test::until(true, WAIT),
    );
    let front = window("front");
    ok &= check(
        "with one in front, yes is off and the question says why",
        test::until(false, WAIT),
    );
    gone(front);
    ok &= check(
        "once that is gone, yes counts again",
        test::until(true, WAIT),
    );
    ok &= check("a press on yes is a yes", test::press(true) == Answer::Yes);

    let front = window("front");
    std::thread::sleep(std::time::Duration::from_secs(1));
    test::show();
    ok &= check(
        "covered from the start, yes stays off",
        test::until(false, WAIT),
    );
    ok &= check(
        "and a no is not held against the user",
        test::press(false) == Answer::Covered,
    );
    gone(front);
    test::show();
    ok &= check("in full view again, yes counts", test::until(true, WAIT));
    ok &= check("and a no is a no", test::press(false) == Answer::No);
    gone(behind);
    if !ok {
        std::process::exit(1);
    }
}
