// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Finds out whether there is a newer SealedOff, and says so.
//!
//! SealedOff does not update itself. Without this, somebody whose version has a known fault would never
//! hear of the one without it.
//!
//! How it works:
//! 1. Once a day the engine fetches one small file from SealedOff's website, over HTTPS. The request
//!    says nothing about the user, the Mac or this version. The website sees the Mac's internet
//!    address, as it does with any visitor.
//! 2. Of that file only a version number is read, and only if it has the form of one. Nothing is
//!    downloaded or opened. So whoever controlled the website could at most name a version that does not
//!    exist.
//! 3. If it is higher than this version, the menu bar panel and the Updates page say so, and there is
//!    one notification for it.
//!
//! Nothing is asked before the terms are agreed, or while the user has updates turned off or paused.
//!
//! Where it fits: `updates.rs` calls [`look`] once a minute, and shows [`known`].

use sealedoff_desktop_macos::Strings;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Where the newest version is written down. The website is published with it.
const WHERE: &str = "https://sealedoff.app/version.json";
/// How often it is looked at, and how soon again when it could not be read.
const EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const AGAIN: Duration = Duration::from_secs(60 * 60);
/// The most that is read of it.
const MOST: usize = 1024;

/// The version of a release: three numbers.
type Version = [u32; 3];

/// What is known: when to look next, and the newer version, if there is one.
static STATE: Mutex<(Option<Instant>, Option<String>)> = Mutex::new((None, None));

/// Returns the newer version, as the last look found it.
pub(crate) fn known() -> Option<String> {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).1.clone()
}

/// Looks for a newer version, if it is time. Returns true if one is known now that was not before. This
/// waits for the network, so it must not run on the main thread or with a lock held.
pub(crate) fn look() -> bool {
    {
        let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
        if s.0.is_some_and(|next| Instant::now() < next) {
            return false;
        }
        s.0 = Some(Instant::now() + AGAIN);
    }
    let Some(there) = fetch().and_then(|b| read(&b)) else {
        return false;
    };
    let newer = version(crate::shell::VERSION)
        .is_some_and(|here| there > here)
        .then(|| there.map(|n| n.to_string()).join("."));
    let mut s = STATE.lock().unwrap_or_else(|e| e.into_inner());
    s.0 = Some(Instant::now() + EVERY);
    let news = newer.is_some() && newer != s.1;
    s.1 = newer;
    news
}

/// Tells the user once about the version that [`look`] found.
pub(crate) fn tell(d: &sealedoff_desktop_macos::Desktop) {
    let Some(version) = known() else {
        return;
    };
    if !d.engine.lock().unwrap().tell_once(&version) {
        return;
    }
    let t = Strings::load();
    crate::notify::show(
        "sealedoff.newer",
        &t.t("newer.title", &[("version", &version)]),
        &t.t("newer.body", &[]),
        // It only tells: SealedOff opens no website by itself.
        "",
    );
}

/// Fetches the file with the Mac's own curl, which gets no settings and nothing of ours in its
/// environment. No redirect is followed.
fn fetch() -> Option<Vec<u8>> {
    let out = std::process::Command::new("/usr/bin/curl")
        .env_clear()
        .args(["-q", "--silent", "--fail", "--proto", "=https"])
        .args(["--max-time", "20", "--max-filesize", "1024"])
        .args(["--user-agent", "SealedOff", WHERE])
        .output()
        .ok()?;
    (out.status.success() && out.stdout.len() <= MOST).then_some(out.stdout)
}

/// Reads the version out of the file.
fn read(bytes: &[u8]) -> Option<Version> {
    #[derive(serde::Deserialize)]
    struct File {
        version: String,
    }
    version(&serde_json::from_slice::<File>(bytes).ok()?.version)
}

/// Reads a version written as three numbers with dots, and nothing else.
fn version(text: &str) -> Option<Version> {
    let number = |p: &str| {
        let plain = (1..=4).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit());
        plain.then(|| p.parse().ok()).flatten()
    };
    let parts: Vec<u32> = text.split('.').map(number).collect::<Option<_>>()?;
    parts.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a plain version is read, so nothing else from the website can get into a sentence.
    #[test]
    fn only_a_version_is_read() {
        assert_eq!(read(br#"{"version":"0.7.10"}"#), Some([0, 7, 10]));
        assert_eq!(read(br#"{"version":"1.2.3","more":[1]}"#), Some([1, 2, 3]));
        for bad in [
            "",
            "1.2",
            "1.2.3.4",
            "1.2.x",
            "1..3",
            "-1.2.3",
            "1.2.3 ",
            "12345.0.0",
            "1.2.3\nGo to",
        ] {
            assert_eq!(version(bad), None, "{bad:?}");
        }
        assert_eq!(read(b"<html>"), None);
    }

    #[test]
    fn a_version_is_compared_by_its_numbers() {
        assert!(version("0.10.0") > version("0.9.9"));
        assert!(
            version(crate::shell::VERSION).is_some(),
            "this version has the form of one"
        );
    }
}
