// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes up builds of templates, and the answers of the Mac's save and print panels.
//!
//! A real build takes minutes and may need the internet. A pretended one shows every state that a
//! build can be in within seconds. The line of jobs, its order and *Cancel* are the real ones.
//!
//! How it works:
//! 1. A journey sets how builds go with [`test_pretend`].
//! 2. `../jobs.rs` calls [`pretend_build`] when a job has its turn, and it plays the build until
//!    the journey sets another state or cancels the job.
//! 3. The panels work alike: a journey sets the next answers with [`test_file_panel`].
//!
//! Where it fits:
//! - Asked by `../jobs.rs` about builds, and by `../waysin.rs` about the recovery key's page.

use super::enabled;
use sealedoff_command::command;
use std::sync::Mutex;

/// The answer of the Mac's save, open and print panels. `None` until a journey sets one, which
/// counts as cancelled.
static PANEL: Mutex<Option<String>> = Mutex::new(None);

/// Sets what the panels answer from now on: `stick` or `mac` for a file on a USB stick or on this
/// Mac, `print` for the print panel, `startup` for a folder with a start-up script, and `cancel`.
#[command]
pub fn test_file_panel(answer: String) {
    *PANEL.lock().unwrap() = Some(answer);
}

/// Returns the file that the save or open panel chose and where it is, or `None` if no test runs.
/// The file itself is `None` if the panel was cancelled.
pub fn pretend_file() -> Option<(
    Option<std::path::PathBuf>,
    sealedoff_platform_macos::files::Place,
)> {
    use sealedoff_platform_macos::files::Place;
    if !enabled() {
        return None;
    }
    let file = crate::engine::state_dir().join("recovery-key-journey.pdf");
    Some(match PANEL.lock().unwrap().as_deref() {
        Some("stick") => (Some(file), Place::Stick),
        Some("mac") => (Some(file), Place::Mac),
        _ => (None, Place::Mac),
    })
}

/// Returns the folder that the chooser for a start-up script chose, or `None` if no test runs. The
/// folder itself is `None` if the chooser was cancelled. With the answer `startup` it is a folder made
/// here, whose script takes two seconds, says who it is, and starts a program that stays.
pub fn pretend_folder() -> Option<Option<std::path::PathBuf>> {
    use std::os::unix::fs::PermissionsExt;
    const RUN: &str =
        "#!/bin/sh\nset -eu\necho \"set up by uid $(id -u)\"\n(setsid sleep 600 &)\nsleep 2\n";
    if !enabled() {
        return None;
    }
    if PANEL.lock().unwrap().as_deref() != Some("startup") {
        return Some(None);
    }
    let at = crate::engine::state_dir().join("startup-journey");
    let run = at.join("run");
    std::fs::create_dir_all(&at)
        .and_then(|()| std::fs::write(&run, RUN))
        .and_then(|()| std::fs::write(at.join("names"), "files.startup.test\n"))
        .and_then(|()| std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o755)))
        .ok()?;
    Some(Some(at))
}

/// Returns whether the print panel printed, or `None` if no test runs.
pub fn pretend_print() -> Option<bool> {
    enabled().then(|| PANEL.lock().unwrap().as_deref() == Some("print"))
}

/// How builds are pretended: `work`, `slow`, `offline`, `disk`, `fail` or `ready`. Empty means that
/// builds are real.
static PRETEND: Mutex<String> = Mutex::new(String::new());

/// Returns how builds are pretended now.
fn pretending() -> String {
    PRETEND.lock().unwrap().clone()
}

/// Sets how builds are pretended from now on.
#[command]
pub fn test_pretend(how: String) {
    *PRETEND.lock().unwrap() = how;
}

/// Returns whether the Mac counts as having no internet.
pub fn pretend_offline() -> bool {
    pretending() == "offline"
}

/// Returns whether the running build counts as taking longer than usual.
pub fn pretend_slow() -> bool {
    pretending() == "slow"
}

/// Returns whether the reason `why`, for which a build waits, is still pretended.
pub fn pretends(why: sealedoff_engine::jobs::State) -> bool {
    use sealedoff_engine::jobs::State;
    match why {
        State::Offline => pretending() == "offline",
        State::Disk => pretending() == "disk",
        _ => false,
    }
}

/// Plays a build of `job` and returns how it ended, or as an error what it has to wait for. Returns
/// `None` if builds are real.
pub fn pretend_build(
    jobs: &sealedoff_engine::jobs::Jobs,
    job: &sealedoff_engine::jobs::Job,
) -> Option<Result<sealedoff_engine::jobs::End, sealedoff_engine::jobs::State>> {
    use sealedoff_engine::jobs::{End, State};
    if pretending().is_empty() {
        return None;
    }
    // The job gets the steps of a real build, some of them done already.
    let steps =
        sealedoff_engine::monitor::Steps::new(&["start", "index", "packages", "apps", "seal"]);
    jobs.run(job.id, steps.clone(), Vec::new());
    steps.finish("index");
    // Four times a second it looks at what the journey wants now.
    let mut done = 60;
    loop {
        if job.control.cancelled() {
            return Some(Ok(End::Cancelled));
        }
        match pretending().as_str() {
            "offline" => return Some(Err(State::Offline)),
            "disk" => return Some(Err(State::Disk)),
            "fail" => return Some(Ok(End::Failed)),
            "ready" | "" => return Some(Ok(End::Ready)),
            "slow" => {}
            _ => {
                done = (done + 3).min(340);
                steps.progress("packages", done, 351);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}
