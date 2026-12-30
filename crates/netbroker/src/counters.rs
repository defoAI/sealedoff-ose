// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Counts what a running broker has carried and refused, for other threads to read.
//!
//! The app shows the counts, the open connections and the last refused names. A guest chooses the
//! names it asks for, so only harmless characters of them are kept.
//!
//! Where it fits:
//! - The broker writes them; the engine reads them for the app and for its network checks.
//! - [`on_list`] is the one rule for whether a name is on a list of websites, for allowed names and
//!   blocked ones.

use std::net::SocketAddrV4;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// What a running broker has carried and refused. Other threads read it while the broker runs.
#[derive(Debug, Default)]
pub struct Counters {
    /// Bytes from the internet to the guest (`down`) and from the guest to the internet (`up`).
    pub down: AtomicU64,
    pub up: AtomicU64,
    /// Connections open now.
    pub open: AtomicU64,
    /// Connections and names refused so far.
    pub refused: AtomicU64,
    /// Connections opened so far. The network checks compare it before and after a probe.
    pub opened: AtomicU64,
    /// DNS names answered so far.
    pub names: AtomicU64,
    /// The names or addresses refused last, newest at the end, for display only.
    pub recent_refused: std::sync::Mutex<std::collections::VecDeque<String>>,
    /// The connections that are open now or closed a moment ago, updated a few times a second.
    pub flows: std::sync::Mutex<Vec<FlowView>>,
}

/// One connection, as the app shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FlowView {
    /// The broker's number for the connection, by which it can be closed.
    pub id: u64,
    /// The name the guest asked for to get this address, if it did, with host-name characters only.
    pub name: Option<String>,
    /// The address and port it goes to.
    pub dst: SocketAddrV4,
    /// Bytes from the guest to the internet (`up`) and back (`down`).
    pub up: u64,
    pub down: u64,
    /// When the connection opened, in seconds since 1970.
    pub opened: u64,
    /// Whether the Mac is still making the connection.
    pub connecting: bool,
    /// The local port of the outgoing socket. Inside a Tor gateway this is the port that Tor sees
    /// its SOCKS client use, by which the connection is matched with Tor's stream.
    pub local_port: Option<u16>,
    /// Whether the connection has closed.
    pub closed: bool,
}

/// How long a closed connection stays in the list. Most connections last less than a second and
/// could not be seen otherwise.
pub const KEEP_CLOSED: Duration = Duration::from_secs(10);
/// The most closed connections kept in the list.
pub const MAX_CLOSED: usize = 64;

/// The most names one Space may block.
pub const MAX_BLOCKED: usize = 512;

/// Returns `name` in lower case if it is a host name that may be shown: letters, digits, `-` and
/// `.`, at most 253 characters and no empty label. Returns `None` for anything else.
pub fn clean_host_name(name: &str) -> Option<String> {
    let n = name.trim_end_matches('.').to_ascii_lowercase();
    let ok = !n.is_empty()
        && n.len() <= 253
        && !n.starts_with('-')
        && n.split('.').all(|l| !l.is_empty() && l.len() <= 63)
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.');
    ok.then_some(n)
}

/// Returns whether `name` is on `list`, or is a subdomain of a name on it.
pub fn on_list(list: &[String], name: &str) -> bool {
    let n = name.trim_end_matches('.').to_ascii_lowercase();
    list.iter()
        .any(|b| n == *b || n.ends_with(&format!(".{b}")))
}

/// How many refused names are remembered.
pub const RECENT_REFUSED: usize = 8;

/// Returns the Space that this broker serves, for the development log. Whoever runs a broker gives
/// its thread a name that ends in the Space's, so this is the last word of the thread's name.
pub(crate) fn whose() -> String {
    let t = std::thread::current();
    let name = t.name().unwrap_or("-");
    name.rsplit(' ').next().unwrap_or("-").to_string()
}

impl Counters {
    /// Counts something that was refused, and keeps its name for the app to show.
    pub(crate) fn refused(&self, what: &str) {
        // The log never has the name, because it is a site the Space visits.
        sealedoff_devlog::event!(Debug, "net", &whose(), "refused a connection or a name");
        self.refused.fetch_add(1, Ordering::Relaxed);
        // A refused address can be here as well as a name, so `:` is allowed too. At most 64
        // characters are kept.
        let clean: String = what
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || ".-_:".contains(*c))
            .take(64)
            .collect();
        if clean.is_empty() {
            return;
        }
        let mut r = self.recent_refused.lock().unwrap();
        r.retain(|x| *x != clean);
        r.push_back(clean);
        while r.len() > RECENT_REFUSED {
            r.pop_front();
        }
    }
}
