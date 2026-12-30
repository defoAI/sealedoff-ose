// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Writes the page's errors and slow commands into the development log, and watches the main
//! thread. It is compiled into a `dev-log` build only, so a shipped app has none of it.
//!
//! Where it fits:
//! - `engine/mod.rs` adds the plugin and starts the watch. `devlog.js` is the script in the page.
//! - The log itself is in `crates/devlog`.

use crate::shell::Handle;
use sealedoff_command::command;
use sealedoff_devlog::event;

/// Starts a thread that logs when the app's main thread was too busy to answer at once. The main
/// thread draws every Space's windows and takes every key press.
pub fn watch_main_thread(app: Handle) {
    use std::time::{Duration, Instant};
    let _ = std::thread::Builder::new()
        .name("so-main-watch".into())
        .spawn(move || loop {
            std::thread::sleep(Duration::from_secs(1));
            let timed = Instant::now();
            let (tx, rx) = std::sync::mpsc::channel();
            app.run_on_main_thread(move || {
                let _ = tx.send(());
            });
            // Ten seconds without an answer is a hang. It is logged once, and then waited out.
            if rx.recv_timeout(Duration::from_secs(10)).is_err() {
                event!(
                    Error,
                    "app",
                    "-",
                    "the main thread has not answered for 10 s"
                );
                let _ = rx.recv();
            }
            if timed.elapsed() >= Duration::from_millis(100) {
                let took = sealedoff_devlog::ms(timed.elapsed());
                event!(Warn, "app", "-", "the main thread was busy took={took}");
            }
        });
}

/// Logs one line from the page. The page never sends a command's arguments, which may be a password
/// or text.
#[command]
pub fn dev_log(level: String, what: String) {
    match level.as_str() {
        "error" => event!(Error, "screen", "-", "{what}"),
        "warn" => event!(Warn, "screen", "-", "{what}"),
        "debug" => event!(Debug, "screen", "-", "{what}"),
        _ => event!(Info, "screen", "-", "{what}"),
    }
}
