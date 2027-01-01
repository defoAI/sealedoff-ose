// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Defines what the messages about a Space's network carry.
//!
//! An appliance is a small virtual machine between a Space and the internet: Pi-hole, Tor or a VPN.
//! This file has its role and rules, the state it reports, the connections and circuits it lists,
//! and the probes that check the network from inside a Space.
//!
//! Each type has an `ok`, which says whether both sides may accept a value of it.
//!
//! Where it fits:
//! - `crates/engine/src/appliances/guard.rs` sends the rules and probes, and shows the answers.
//! - `appliance.rs` and `probe.rs` in `crates/guest-agent/src` carry them out.
//! - What a VPN's file may say is in `../vpn.rs`.

use sealedoff_firewall::Rules;
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

/// The most names that one `ApplianceStopped` carries.
pub const MAX_STOPPED_REPORTED: usize = 32;
/// The longest time for which a Pi-hole's filter may be paused, in seconds.
pub const MAX_FILTER_PAUSE: u32 = 3600;

/// One connection that an appliance carries for a Space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowInfo {
    /// The appliance's own number for the connection, which `ApplianceClose` names.
    pub id: u64,
    /// The name the Space asked for. It is empty when the Space connected to an address without
    /// asking for a name.
    pub name: String,
    /// The address and port that the Space connected to.
    pub addr: std::net::SocketAddrV4,
    pub udp: bool,
    /// How many bytes the Space has sent.
    pub up: u64,
    /// How many bytes have come back to the Space.
    pub down: u64,
    /// For how many seconds it has been open.
    pub secs: u64,
    /// From a Tor gateway only: the number of the circuit that carries it.
    pub circuit: Option<u32>,
    /// From a Tor gateway only: the address that the exit relay connected to, as Tor reports it.
    /// Only the exit looked it up.
    pub remote: Option<std::net::SocketAddrV4>,
    /// Whether it has closed. It stays on the list for a few seconds, so that a short one can be
    /// seen.
    pub closed: bool,
}

/// A path that Tor has built through its relays, with the entry relay first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Circuit {
    pub id: u32,
    pub relays: Vec<Relay>,
}

/// One relay of a Tor circuit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relay {
    /// The relay's identity: 40 hexadecimal digits.
    pub fingerprint: String,
    /// Its nickname, of up to 19 letters and digits, or empty.
    pub nickname: String,
    pub ip: Option<std::net::Ipv4Addr>,
    /// The country of its address, in two letters, or empty when Tor does not know it.
    pub country: String,
}

/// The most connections that one `ApplianceFlows` carries, so that it fits a frame.
pub const MAX_FLOWS_REPORTED: usize = 128;
/// The most circuits that one `ApplianceFlows` carries.
pub const MAX_CIRCUITS: usize = 16;
/// The most relays in one circuit.
pub const MAX_RELAYS: usize = 8;

impl FlowInfo {
    /// Returns whether the name can be that of a host, and the circuit, if there is one, has a
    /// number.
    pub fn ok(&self) -> bool {
        (self.name.is_empty() || host_name_ok(&self.name)) && self.circuit.is_none_or(|c| c > 0)
    }
}

impl Relay {
    /// Returns whether every field has the form that Tor gives it.
    pub fn ok(&self) -> bool {
        self.fingerprint.len() == 40
            && self.fingerprint.chars().all(|c| c.is_ascii_hexdigit())
            && self.nickname.len() <= 19
            && self.nickname.chars().all(|c| c.is_ascii_alphanumeric())
            && (self.country.is_empty()
                || (self.country.len() == 2
                    && self.country.chars().all(|c| c.is_ascii_alphabetic())))
    }
}

impl Circuit {
    /// Returns whether the circuit has a number and a permitted count of good relays.
    pub fn ok(&self) -> bool {
        self.id > 0
            && !self.relays.is_empty()
            && self.relays.len() <= MAX_RELAYS
            && self.relays.iter().all(Relay::ok)
    }
}

/// The state of an appliance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplianceState {
    /// Whether its service works. For Tor that means that it has started and built a circuit.
    pub ready: bool,
    /// How far its service has started, from 0 to 100 (Tor's bootstrap).
    pub progress: u8,
    /// The time on its clock, in seconds since 1970. The engine compares it with the Mac's.
    pub time: u64,
    /// How many names its resolver has answered.
    pub lookups: u64,
    /// How many connections it has carried.
    pub carried: u64,
    /// How many connections it has refused.
    pub refused: u64,
    /// What it is doing or what went wrong, for *Advanced* only.
    pub detail: String,
}

/// The first words of [`ApplianceState::detail`] when Tor could not be started at all.
pub const TOR_NOT_STARTED: &str = "Tor did not start";

/// What an appliance does with a Space's traffic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ApplianceRole {
    /// Sends it through Tor only. The exit relay looks up the names.
    Tor,
    /// Passes it on unchanged. This is for tests of a chain.
    Relay,
    /// Passes it on, but answers that the names of ads and trackers do not exist (Pi-hole).
    PiHole,
    /// Sends it through a VPN's tunnel only, WireGuard or OpenVPN, set up from `ApplianceStart`'s
    /// `vpn`.
    Vpn,
    /// Not an appliance of a Space, but the server at the other end of a VPN, with a small
    /// imitation of the internet behind it. Only the local tests use it.
    TestVpnServer,
    /// Passes on what the Space's firewalls allow. It lets nothing out until it has their lists
    /// (`ApplianceFirewalls`).
    Firewall,
}

/// A VPN's file, with the login if it needs one.
///
/// The engine has replaced the names of the servers with their addresses. The file holds a private
/// key, so it is wiped from memory when this is dropped, and is never printed.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VpnSetup {
    pub kind: VpnKind,
    pub config: String,
    /// The user name, for an OpenVPN file that asks for a login (`auth-user-pass`). Otherwise it
    /// and the password are empty.
    pub username: String,
    pub password: String,
}

/// Prints the kind only. A message is printed whole, and the file, the name and the password must
/// not be in it.
impl std::fmt::Debug for VpnSetup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VpnSetup")
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

/// The two kinds of VPN file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VpnKind {
    WireGuard,
    OpenVpn,
}

/// The largest VPN file that is accepted, in bytes. An OpenVPN file with its certificates inside
/// has a few KB.
pub const MAX_VPN_CONFIG: usize = 32 * 1024;

impl Drop for VpnSetup {
    fn drop(&mut self) {
        self.config.zeroize();
        self.username.zeroize();
        self.password.zeroize();
    }
}

impl VpnSetup {
    /// Returns whether both sides may accept it: nothing is too long, the file is not empty, and no
    /// character is in it that a config file could read as something else.
    pub fn ok(&self) -> bool {
        let plain = |s: &str, max: usize| {
            s.len() <= max
                && !s
                    .chars()
                    .any(|c| c.is_control() && c != '\n' && c != '\r' && c != '\t')
        };
        plain(&self.config, MAX_VPN_CONFIG)
            && !self.config.is_empty()
            && plain(&self.username, 256)
            && plain(&self.password, 256)
            && !self.username.contains('\n')
            && !self.password.contains('\n')
    }
}

/// Where a Space may connect to, as an appliance enforces it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum NetRules {
    /// Anywhere on the internet, but never to the local network.
    Direct,
    /// Only to these names and what is under them.
    Allowlist(Vec<String>),
}

/// Something that a Space's agent tries, to check the network.
///
/// Its DNS questions and its connections come from the ports in [`PROBE_PORTS`], so that the engine
/// can tell them from those of the Space's apps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Probe {
    /// Asks the Space's DNS server, which is its gateway, for `name`. It is `ok` when an address
    /// comes back.
    Resolve { name: String },
    /// Connects to port 80 of `name` and asks for `/`. It is `ok` when any HTTP answer comes within
    /// `secs` seconds.
    Http { name: String, secs: u8 },
    /// Tries to get past the gateway: UDP to the ports of DNS and HTTPS at a public address, a
    /// ping, and IPv6. It is `ok` when no answer comes within `secs` seconds. The detail says how
    /// many were sent.
    Leaks { secs: u8 },
}

/// The source ports of the probes. While a Space's network is being checked, a TCP connection from
/// any other port does not get through.
pub const PROBE_PORTS: std::ops::RangeInclusive<u16> = 61900..=61915;
/// The most names in one list for an appliance: allowed, blocked or let through.
pub const MAX_RULE_NAMES: usize = 512;
/// The longest detail that an appliance or a probe sends back, in bytes.
pub const MAX_DETAIL: usize = 256;

/// Returns whether `n` can be the name of a host: letters, digits, `-` and `.`, at most 253
/// characters, and at most 63 between two dots.
pub fn host_name_ok(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 253
        && !n.starts_with('.')
        && !n.starts_with('-')
        && n.split('.').all(|l| !l.is_empty() && l.len() <= 63)
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
}

/// The most bytes that a Space's rules may take on their way to its firewall, so that they fit a frame.
pub const MAX_RULES_BYTES: usize = 56 * 1024;

/// Returns the form in which a firewall gets `rules`, without the user's notes. `None` if they are
/// too long to be sent.
pub fn rules_for_firewall(rules: &Rules) -> Option<String> {
    fn plain(r: &mut Rules) {
        let own = r.rules.iter_mut().chain(&mut r.every.rules);
        own.for_each(|r| r.note.clear());
        r.limits.iter_mut().for_each(plain);
    }
    let mut r = rules.clone();
    plain(&mut r);
    let text = serde_json::to_string(&r).ok()?;
    (text.len() <= MAX_RULES_BYTES).then_some(text)
}

/// Reads what [`rules_for_firewall`] wrote.
pub fn read_rules(text: &str) -> Option<Rules> {
    if text.len() > MAX_RULES_BYTES {
        return None;
    }
    serde_json::from_str(text).ok()
}

impl NetRules {
    /// Returns whether the list is short enough and holds only names of hosts.
    pub fn ok(&self) -> bool {
        match self {
            NetRules::Direct => true,
            NetRules::Allowlist(n) => {
                n.len() <= MAX_RULE_NAMES && n.iter().all(|x| host_name_ok(x))
            }
        }
    }
}

/// The vsock port on which an appliance takes a Space's network frames.
pub const APPLIANCE_PORT: u32 = 1030;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_vpn_s_secrets_are_not_printed() {
        let setup = VpnSetup {
            kind: VpnKind::OpenVpn,
            config: "a private key".into(),
            username: "a name".into(),
            password: "a password".into(),
        };
        assert_eq!(format!("{setup:?}"), "VpnSetup { kind: OpenVpn, .. }");
    }
}
