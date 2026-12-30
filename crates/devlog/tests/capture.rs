// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs the log of a whole process and checks what is in the file at the end.
//!
//! The file must have the process's own lines, what it and a child process print, a long wait for a
//! lock, and a guest's console, but nothing from the guest of a Space that forgets.
//!
//! Where it fits:
//! - It is a program without the test harness, because the log takes over the stderr of the whole
//!   process. It is built only with the feature `on`.

use sealedoff_devlog as devlog;
use std::sync::Arc;
use std::time::Duration;

/// Makes the log write one of everything, ends it, and compares the file with what must and must
/// not be in it.
fn main() {
    let dir = std::env::temp_dir().join(format!("so-capture-{}", std::process::id()));
    let consoles = dir.join("logs");
    std::fs::create_dir_all(&consoles).unwrap();
    std::fs::write(consoles.join("work.console.log"), "from an earlier run\n").unwrap();
    let file = dir.join("dev.log");
    std::env::set_var("SEALEDOFF_LOG_FILE", &file);
    std::env::set_var("SEALEDOFF_LOG", "info");
    devlog::start("test");
    devlog::private("t_1");
    devlog::follow_consoles(&consoles);

    // Something this process prints, and something a child process prints.
    eprintln!("SealedOff: work: it went wrong");
    std::process::Command::new("sh")
        .args(["-c", "echo said by a child >&2"])
        .status()
        .unwrap();
    devlog::event!(Debug, "test", "-", "below the level");

    // One span that ends well, and one that is dropped before its end.
    let mut s = devlog::span("space", "work", || "start".into());
    s.step("key unlocked");
    s.end(None::<&String>);
    drop(devlog::span("space", "work", || "forgotten".into()));

    // A thread that has to wait for a lock.
    let l = Arc::new(devlog::Lock::new(0));
    let slow = l.lock().unwrap();
    let waiter = {
        let l = l.clone();
        std::thread::spawn(move || *l.lock().unwrap() += 1)
    };
    std::thread::sleep(Duration::from_millis(150));
    drop(slow);
    waiter.join().unwrap();
    assert_eq!(*l.lock().unwrap(), 1);

    // Two guests' consoles: a line that arrives in two halves, and one of a Space that forgets.
    use std::io::Write;
    let add = |name: &str, text: &str| {
        let f = std::fs::File::options()
            .create(true)
            .append(true)
            .open(consoles.join(name));
        f.unwrap().write_all(text.as_bytes()).unwrap();
    };
    add("work.console.log", "agent ready\nhalf a li");
    add("t_1.console.log", "a secret place\n");
    std::thread::sleep(Duration::from_millis(600));
    add("work.console.log", "ne\n");
    std::thread::sleep(Duration::from_millis(600));

    let _ = std::thread::spawn(|| panic!("on purpose")).join();
    eprintln!("the last words");
    let now = std::time::Instant::now();
    devlog::took("test", "-", now, Duration::ZERO, || "slow".into());
    devlog::took("test", "-", now, Duration::from_secs(60), || "quick".into());
    devlog::finish();

    // The file has every line it should have, and none it should not.
    let got = std::fs::read_to_string(&file).unwrap();
    for want in [
        "INFO  log     - ==== test started",
        "WARN  stderr  - work: it went wrong",
        "INFO  stderr  - said by a child",
        "INFO  space   work start: begins",
        "INFO  space   work start: key unlocked took=",
        "INFO  space   work start: done took=",
        "WARN  space   work forgotten: left early took=",
        "waited for the engine lock, held by crates/devlog/tests/capture.rs:",
        "held the engine lock took=",
        "INFO  guest   work agent ready",
        "INFO  guest   work half a line",
        "ERROR panic   - in thread",
        "the last words",
        "INFO  test    - slow took=",
    ] {
        assert!(got.contains(want), "no {want:?} in:\n{got}");
    }
    assert!(got.trim_end().ends_with("==== ended"), "{got}");
    for never in ["below the level", "quick", "secret", "earlier run"] {
        assert!(!got.contains(never), "{never:?} in:\n{got}");
    }
    std::fs::remove_dir_all(dir).unwrap();
    println!("the development log: ok");
}
