// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Finds out where a gateway's traffic leaves for the internet.
//!
//! It asks check.torproject.org, over the same way that the Space's own traffic takes, which
//! address the request came from and whether that is a Tor exit.
//!
//! Where it fits:
//! - Called by `appliance.rs` for the engine's `ExitCheck`, which tests a chain before the Space's
//!   traffic is let through.

use crate::children::Start;
use std::process::{Command, Stdio};

/// The Tor Project's service that says which address a request came from.
const CHECK_URL: &str = "https://check.torproject.org/api/ip";

/// Returns `s` as one line for the host, cut to `MAX_DETAIL` characters. The protocol counts bytes,
/// so a text that is not ASCII can still be too long for it.
pub fn clean(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .take(sealedoff_protocol::MAX_DETAIL)
        .collect()
}

/// Asks the check service, through the SOCKS proxy at `socks` or directly, for at most `secs`
/// seconds. Returns whether the traffic came from a Tor exit, and the address the service saw or
/// what went wrong.
pub fn check(socks: Option<&str>, secs: u32) -> (bool, String) {
    let mut curl = Command::new("curl");
    curl.args(["--silent", "--show-error", "--proto", "=https"])
        .args(["--max-time", &secs.to_string()]);
    if let Some(proxy) = socks {
        curl.args(["--socks5-hostname", proxy]);
    }
    match curl.arg(CHECK_URL).stdin(Stdio::null()).run_for_output() {
        Err(e) => (false, clean(&format!("curl: {e}"))),
        Ok(o) if !o.status.success() => {
            let why = String::from_utf8_lossy(&o.stderr);
            (false, clean(&format!("no answer: {}", why.trim())))
        }
        Ok(o) => read(&o.stdout),
    }
}

/// Reads the service's JSON answer into the result of [`check`].
fn read(answer: &[u8]) -> (bool, String) {
    /// The answer of the service.
    #[derive(serde::Deserialize)]
    struct Seen {
        #[serde(rename = "IsTor")]
        is_tor: bool,
        #[serde(rename = "IP")]
        ip: String,
    }
    match serde_json::from_slice::<Seen>(answer) {
        Ok(seen) => (seen.is_tor, clean(&seen.ip)),
        // Pass on an answer that cannot be read as it came, for a person who looks at it under
        // Advanced.
        Err(_) => (false, clean(&String::from_utf8_lossy(answer))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_service_s_own_yes_is_a_yes() {
        let read = |s: &str| read(s.as_bytes());
        let tor = r#"{"IsTor":true,"IP":"192.0.2.7"}"#;
        assert_eq!(read(tor), (true, "192.0.2.7".into()));
        let spaced = "{ \"IP\": \"192.0.2.7\", \"IsTor\": false, \"more\": 1 }\n";
        assert_eq!(read(spaced), (false, "192.0.2.7".into()));
        let quoted = r#"{"IsTor":false,"IP":"\"IsTor\":true"}"#;
        assert!(!read(quoted).0, "in a text, it is no answer");
        assert_eq!(read("<html>\nno"), (false, "<html>no".into()));
    }
}
