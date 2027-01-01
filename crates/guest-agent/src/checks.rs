// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The programs that the self-tests run in a Space.
//!
//! They belong to the developer's CLI (`sound-check`, `memory-check`, `services`, `desktop`) and are only in an
//! image built with the feature `checks`, which `scripts/build-space-image.sh --checks` turns on. A
//! shipped image has none of them.
//!
//! Where it fits:
//! - Called by `launch.rs`, for the messages `Launch` and `Install`.

use crate::sys::Done;

/// One program for the tests, with the packages it needs.
struct DevApp {
    id: &'static str,
    packages: &'static [&'static str],
    argv: &'static [&'static str],
}

/// Every program the self-tests can start.
const DEV_APPS: &[DevApp] = &[
    // A short tone through the Space's sound device. Its package is installed for this start only.
    DevApp {
        id: "dev.sealedoff.audio-check",
        packages: &["alsa-utils"],
        argv: &[
            "/usr/bin/speaker-test",
            "-c",
            "2",
            "-t",
            "sine",
            "-f",
            "440",
            "-l",
            "1",
        ],
    },
    // A program that starts copies of itself without end, and twelve programs that each take a
    // gigabyte that does not compress. They test the limits on a Space's tasks and memory.
    DevApp {
        id: "dev.sealedoff.tasks-check",
        packages: &[],
        argv: &["/bin/sh", "-c", "f() { f | f & }; f"],
    },
    DevApp {
        id: "dev.sealedoff.memory-check",
        packages: &[],
        argv: &[
            "/bin/sh",
            "-c",
            "for i in 1 2 3 4 5 6 7 8 9 10 11 12; do tail -c 1000000000 /dev/urandom & done; wait",
        ],
    },
    DevApp {
        id: "dev.sealedoff.probe-client",
        packages: &[],
        argv: &["/usr/libexec/sealedoff/probe-client"],
    },
];

/// Returns the command that runs the check `id`.
pub(crate) fn argv(id: &str) -> Option<Vec<String>> {
    let check = DEV_APPS.iter().find(|a| a.id == id)?;
    Some(check.argv.iter().map(|s| s.to_string()).collect())
}

/// The "check" that runs a script a test brought into the home, as an app would run it.
const SCRIPT_CHECK: &str = "dev.sealedoff.script-check";
/// The script, which comes in as a project called `check`.
const SCRIPT: &str = "/home/user/projects/check/run.sh";

/// Runs the test's script as the Space's user, waits until it ends, and returns the end of what it
/// printed.
fn script() -> Done {
    use crate::children::Start;
    let mut cmd = std::process::Command::new("/bin/sh");
    cmd.args(["-c", &format!("exec 2>&1; . {SCRIPT}")])
        .env("PATH", crate::sys::PATH)
        .env("DOCKER_HOST", "unix:///run/docker.sock")
        .env("XDG_RUNTIME_DIR", "/run")
        .current_dir("/home/user/projects/check");
    crate::user::run_as_user(&mut cmd);
    let out = cmd.run_for_output().map_err(|e| e.to_string())?;
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    // An answer holds a thousand characters, and the end says how it went.
    let from = said.chars().count().saturating_sub(900);
    let end: String = said.chars().skip(from).collect();
    match out.status.success() {
        true => Ok(format!("installed\n{end}")),
        false => Err(format!("the script failed\n{end}")),
    }
}

/// Installs what the check `id` needs. The packages last for this start only, because a Space's
/// root disk is thrown away.
pub(crate) fn install(id: &str) -> Done {
    if id == SCRIPT_CHECK {
        return script();
    }
    let check = DEV_APPS
        .iter()
        .find(|a| a.id == id)
        .ok_or_else(|| format!("not a development app: {id}"))?;
    if !check.packages.is_empty() {
        let args = [&["add", "--update-cache", "--no-progress"], check.packages].concat();
        crate::packages::apk(&args).map_err(|e| format!("could not install {id}: {e}"))?;
    }
    Ok(format!("installed {id}"))
}
