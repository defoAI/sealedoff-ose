// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The programs that the self-tests run in a Space.
//!
//! They belong to the developer's CLI (`sound-check`, `memory-check`, `desktop`) and are only in an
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

/// Installs what the check `id` needs. The packages last for this start only, because a Space's
/// root disk is thrown away.
pub(crate) fn install(id: &str) -> Done {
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
