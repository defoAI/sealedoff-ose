// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Appliances: small virtual machines without windows that stand between a Space and the internet.
//!
//! An appliance is a firewall, a Pi-hole, Tor or a VPN. A Space's record can name several; together
//! they are its *chain*, listed nearest the Space first. A program inside the Space cannot go around them,
//! because the Space's network link leads to the first appliance and nowhere else:
//!
//! ```text
//!   Space ──link──▶ [filter + gate] ──vsock──▶ appliance 1 ──link──▶ … ──▶ appliance n ──link──▶ broker ──▶ Mac
//! ```
//!
//! How it works:
//! 1. The network device of each VM is a link that the engine serves ([`crate::net`]). The Space's
//!    link passes the engine's filter, which drops UDP other than DNS to the gateway, ICMP and
//!    IPv6, and then a gate.
//! 2. Each appliance's link leads to the next appliance. The last one leads to the broker on the
//!    Mac, under the policy of its kind: Tor, for example, gets addresses only and no name lookups.
//! 3. A thread for each chain, the guard, connects it and checks it before the gate opens. It then
//!    watches the chain, and closes the gate as soon as an appliance is not ready or a link breaks.
//!
//! The files beside this one:
//! - `chain.rs`: starts and stops a Space's appliances, and changes how a Space reaches the
//!   internet.
//! - `guard.rs`: the thread that watches a chain, with the checks in `guard/checks.rs`.
//! - `test_server.rs`: a local VPN server for tests.
//!
//! This file has the types they share: [`ApplianceKind`], [`Internet`] (a Space's way to the
//! internet, as its record keeps it) and [`NetStatus`] (what the screen shows of it).
//!
//! Where it fits:
//! - A Space's record holds an [`Internet`], and the app changes it with `set_internet`.
//! - What runs inside an appliance is in `crates/guest-agent`; its image is a stock template
//!   (`templates/stock.rs`).

mod chain;
mod guard;
#[cfg(feature = "dev-hooks")]
mod test_server;

pub(crate) use guard::Chain;
#[cfg(feature = "dev-hooks")]
pub use test_server::VpnTestServer;

pub(crate) use crate::session::CONTROL_PORT;
use crate::EngineError;
use sealedoff_netbroker::{Policy, Transport};
use sealedoff_protocol::{ApplianceRole, NetRules};
use serde::{Deserialize, Serialize};

/// The stock template a Tor gateway is built from (`tor` and `curl` on the signed base).
pub const TOR_TEMPLATE: &str = "tor-gateway";
/// The stock template a VPN appliance is built from (WireGuard's tools, `ip`, OpenVPN, curl).
pub const VPN_TEMPLATE: &str = "vpn-gateway";
/// The stock template a Pi-hole is built from (Pi-hole's own program and one blocklist).
pub const PIHOLE_TEMPLATE: &str = "pihole";
/// A name on Pi-hole's list, which the check that it filters asks for.
pub const STOPPED_HOST: &str = "ad.doubleclick.net";
/// The local VPN test server's template (for `vpn-test` of the developer's command line only). The
/// name is known to every build, because an older build may have left this template in a record.
pub const VPN_TEST_TEMPLATE: &str = "vpn-test-server";
/// The most appliances that one chain may have.
pub const MAX_CHAIN: usize = 5;
/// The number of processors of one appliance VM.
pub const APPLIANCE_CPUS: u32 = 1;
/// The memory of one appliance VM, in MB. Tor's client needs well under this.
pub const APPLIANCE_MEMORY_MB: u64 = 384;
/// The site the checks ask: the Tor Project's own check service.
pub const CHECK_HOST: &str = "check.torproject.org";
/// Why a Space cannot use a VPN yet: no file was chosen. [`crate::vpnfile::refusal`] compares with
/// this text to recognise the refusal, so the wording is changed only here.
pub(crate) const CHOOSE_VPN: &str = "choose the VPN's file first";
/// Why a VPN cannot stand anywhere but last in a chain. [`crate::vpnfile::refusal`] compares with
/// this text, as with [`CHOOSE_VPN`].
pub(crate) const VPN_LAST: &str = "a VPN goes last: only the Mac carries its tunnel";

/// What an appliance does with the traffic that goes through it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApplianceKind {
    /// The Space's traffic leaves only through Tor.
    Tor,
    /// Carries traffic on as it is, under the Space's own rules like any first appliance. It hides
    /// nothing, and [`Internet::own_address`] says so. No screen offers it.
    Relay,
    /// The names of ads and trackers do not exist for the Space. It must come before Tor in a
    /// chain, because after Tor there are no names left to look at.
    #[serde(rename = "pihole")]
    PiHole,
    /// The Space's traffic leaves only through a VPN tunnel (WireGuard or OpenVPN). Always last
    /// in a chain: its own traffic is UDP to its servers, which only the Mac carries.
    Vpn,
    /// Lets out only what every firewall of the Space allows. Always first in a chain, where names
    /// and real addresses can still be seen. It is not named in a record's [`Internet`]: a Space has
    /// it when its record names firewalls ([`crate::SpaceRecord::chain`]).
    Firewall,
}

impl ApplianceKind {
    /// Every kind of appliance.
    pub const ALL: [ApplianceKind; 5] = [
        ApplianceKind::Tor,
        ApplianceKind::Relay,
        ApplianceKind::PiHole,
        ApplianceKind::Vpn,
        ApplianceKind::Firewall,
    ];

    /// Returns the name of the kind in records, VM names and the app's strings.
    pub fn key(self) -> &'static str {
        match self {
            ApplianceKind::Tor => "tor",
            ApplianceKind::Relay => "relay",
            ApplianceKind::PiHole => "pihole",
            ApplianceKind::Vpn => "vpn",
            ApplianceKind::Firewall => "firewall",
        }
    }

    /// Returns the kind that [`Self::key`] names `s`, if there is one.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "tor" => Some(ApplianceKind::Tor),
            "relay" => Some(ApplianceKind::Relay),
            "pihole" => Some(ApplianceKind::PiHole),
            "vpn" => Some(ApplianceKind::Vpn),
            "firewall" => Some(ApplianceKind::Firewall),
            _ => None,
        }
    }

    /// Returns the id of the template that this appliance's VM boots.
    pub fn template(self) -> &'static str {
        match self {
            ApplianceKind::Tor => TOR_TEMPLATE,
            // Both are only the agent, which every template has.
            ApplianceKind::Relay | ApplianceKind::Firewall => "empty",
            ApplianceKind::PiHole => PIHOLE_TEMPLATE,
            ApplianceKind::Vpn => VPN_TEMPLATE,
        }
    }

    /// Returns the key of the check that shows this appliance to be ready ([`step_keys`]). A relay
    /// has no check of its own.
    fn step(self) -> &'static str {
        match self {
            ApplianceKind::Relay => "start",
            kind => kind.key(),
        }
    }

    /// Returns the role that the appliance's agent is told to play.
    fn role(self) -> ApplianceRole {
        match self {
            ApplianceKind::Tor => ApplianceRole::Tor,
            ApplianceKind::Relay => ApplianceRole::Relay,
            ApplianceKind::PiHole => ApplianceRole::PiHole,
            ApplianceKind::Vpn => ApplianceRole::Vpn,
            ApplianceKind::Firewall => ApplianceRole::Firewall,
        }
    }

    /// Returns the broker's policy when this appliance is the last of a chain: what the appliance
    /// itself may reach.
    pub fn last_hop_policy(self) -> Policy {
        match self {
            // Tor needs addresses only (relays); a name lookup from it would be a leak.
            ApplianceKind::Tor => Policy::Addresses,
            ApplianceKind::Relay | ApplianceKind::PiHole | ApplianceKind::Firewall => {
                Policy::Direct
            }
            // Only the VPN's servers. The guard fills them in from the VPN's file when the chain
            // starts.
            ApplianceKind::Vpn => Policy::Endpoints(Vec::new()),
        }
    }
}

/// Returns the Mac broker's policy for the last appliance of `chain`. A relay after Tor carries
/// Tor's own traffic, which needs addresses only. The rule that Tor gets no name lookups therefore
/// holds for the whole chain, so that the Mac never looks up a name for a Tor gateway.
pub fn chain_last_hop_policy(chain: &[ApplianceKind]) -> Policy {
    match chain.last() {
        Some(ApplianceKind::Relay) if chain.contains(&ApplianceKind::Tor) => Policy::Addresses,
        Some(k) => k.last_hop_policy(),
        None => Policy::Direct,
    }
}

/// Returns the policy of a VPN appliance: it may reach its file's servers, each over the transport
/// the file names.
fn endpoints(servers: Vec<sealedoff_protocol::vpn::Server>) -> Policy {
    let of = |(addr, transport)| match transport {
        "tcp" => (addr, Transport::Tcp),
        _ => (addr, Transport::Udp),
    };
    Policy::Endpoints(servers.into_iter().map(of).collect())
}

/// How a Space reaches the internet.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Internet {
    /// Directly: through the engine's broker, under the Space's own settings.
    #[default]
    Normal,
    /// Not at all, until this is changed. The Space starts without a network device, and the link
    /// of one that is running carries nothing.
    Off,
    /// Never: the Space has no network device at any start, and this cannot be changed. It is
    /// chosen when the Space is made.
    Airgapped,
    /// Through these appliances, nearest the Space first.
    Through(Vec<ApplianceKind>),
}

/// Why a list of appliances is not a possible chain. A VPN that is not last is reported as
/// [`EngineError::Vpn`] instead, because the user can act on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BadChain {
    #[error("a chain has 1 to {MAX_CHAIN} appliances")]
    Length,
    #[error("an appliance appears twice")]
    Twice,
    #[error("Pi-hole goes before Tor: after it there are no names to check")]
    PiHoleAfterTor,
    #[error("a Space gets its firewalls by their names, and they always come first")]
    Firewall,
}

impl Internet {
    /// Returns the appliances on this way to the internet, nearest the Space first. Empty for every
    /// other way.
    pub fn appliances(&self) -> &[ApplianceKind] {
        match self {
            Internet::Through(k) => k,
            _ => &[],
        }
    }

    /// Returns whether websites see the Mac's own address: online, with neither Tor nor a VPN in
    /// the path. A Pi-hole hides nothing.
    pub fn own_address(&self) -> bool {
        !matches!(self, Internet::Off | Internet::Airgapped) && !self.hides_address()
    }

    /// Returns whether Tor or a VPN stands between the Space and the websites it reaches.
    pub fn hides_address(&self) -> bool {
        let k = self.appliances();
        k.contains(&ApplianceKind::Tor) || k.contains(&ApplianceKind::Vpn)
    }

    /// Checks that this way to the internet can work: the chain is not too long, has each kind at
    /// most once, and has an order in which every appliance does its job.
    pub fn check(&self) -> Result<(), EngineError> {
        let k = self.appliances();
        if matches!(self, Internet::Through(_)) && (k.is_empty() || k.len() > MAX_CHAIN) {
            return Err(BadChain::Length.into());
        }
        let mut seen = std::collections::HashSet::new();
        if !k.iter().all(|x| seen.insert(*x)) {
            return Err(BadChain::Twice.into());
        }
        if k.contains(&ApplianceKind::Firewall) {
            return Err(BadChain::Firewall.into());
        }
        // A VPN's tunnel is UDP to its servers: only the Mac carries that, so it goes last
        // ("Tor, then the VPN"; never a VPN through Tor, which carries no UDP).
        if k.iter()
            .position(|x| *x == ApplianceKind::Vpn)
            .is_some_and(|i| i + 1 != k.len())
        {
            return Err(EngineError::Vpn(VPN_LAST.into()));
        }
        // Names pass Tor's exit unseen, so a Pi-hole behind it would stop nothing.
        let at = |kind| k.iter().position(|x| *x == kind);
        if let (Some(tor), Some(pihole)) = (at(ApplianceKind::Tor), at(ApplianceKind::PiHole)) {
            if pihole > tor {
                return Err(BadChain::PiHoleAfterTor.into());
            }
        }
        Ok(())
    }
}

/// Returns the VM name of a Space's appliance of `kind`: `<space>.<kind>`. A chain holds each kind
/// once. The disks are named after the VM, so an appliance keeps its disk when the chain is
/// reordered.
pub fn vm_name(space: &str, kind: ApplianceKind) -> String {
    format!("{space}.{}", kind.key())
}

/// Returns the rules that the appliance nearest the Space enforces, taken from the Space's own
/// policy.
pub fn rules_of(p: &Policy) -> NetRules {
    match p {
        Policy::Allowlist(n) => NetRules::Allowlist(n.clone()),
        Policy::Direct | Policy::Addresses | Policy::Endpoints(_) => NetRules::Direct,
    }
}

// What the screen shows.

/// The state of a Space's way to the internet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NetState {
    /// Directly through the engine's broker, without appliances.
    Normal,
    /// No internet.
    Off,
    /// Never any internet.
    Airgapped,
    /// An appliance's template is being built (first use, or after an update).
    Preparing,
    /// The checks are running. Only name lookups and traffic that looks like a probe reach the
    /// first appliance ([`crate::net::Gate::Probes`]), and from there it can only go through the
    /// chain.
    Checking,
    /// No check failed: the gate is open. A check that could show nothing says so
    /// ([`CheckState::NotRun`]).
    On,
    /// An appliance stopped working. Nothing leaves until it is ready and checked again.
    Waiting,
    /// A check did not pass; nothing leaves until a check passes.
    Failed,
}

/// How far one check has come.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckState {
    Waiting,
    Running,
    Passed,
    Failed,
    /// The check says nothing either way, because one before it failed or because there was no
    /// answer to go by.
    NotRun,
}

/// One check. `key` names it (the app's strings say it in words); `detail` is for Advanced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CheckStep {
    pub key: &'static str,
    pub state: CheckState,
    pub detail: String,
}

/// One appliance of a chain, as the screen shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ApplianceView {
    pub kind: ApplianceKind,
    pub vm: String,
    /// Whether it keeps its state between starts, such as Tor's entry guards. The appliances of a
    /// Space that forgets keep nothing.
    pub keeps: bool,
}

/// A Space's way to the internet as the screen shows it: how it stands, and each check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NetStatus {
    pub state: NetState,
    pub steps: Vec<CheckStep>,
    /// When the last check passed (seconds since 1970).
    pub checked_at: Option<u64>,
    /// Tor's bootstrap, 0–100.
    pub progress: u8,
    /// The address check.torproject.org saw (Advanced).
    pub exit: Option<String>,
    pub appliances: Vec<ApplianceView>,
    /// Whether the gate is open now (Advanced).
    pub gate: &'static str,
    /// What the chain's Pi-hole stopped. `None` without a Pi-hole, or before it first answered.
    pub stopped: Option<Stopped>,
}

/// What a Pi-hole has stopped since it started. This is kept in memory only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Stopped {
    pub count: u64,
    /// The names stopped last, each once, the newest at the end.
    pub recent: Vec<String>,
    /// For how many more seconds the Pi-hole lets everything through; 0 when it is filtering.
    pub paused_secs: u32,
}

/// Returns the keys of the checks that a chain of `kinds` runs, in the order the screen lists them.
///
/// A chain of a firewall alone asks no website: there is nothing to show about the way out, which is
/// the Mac's own, and a Space that may reach only one place should not make the Mac ask another.
pub fn step_keys(kinds: &[ApplianceKind]) -> Vec<&'static str> {
    if kinds == [ApplianceKind::Firewall] {
        return vec!["start", "firewall", "leaks", "closed"];
    }
    let tor = kinds.contains(&ApplianceKind::Tor);
    let vpn = kinds.contains(&ApplianceKind::Vpn);
    let mut k = vec!["start"];
    if kinds.contains(&ApplianceKind::Firewall) {
        k.push("firewall");
    }
    if kinds.contains(&ApplianceKind::PiHole) {
        k.push("pihole");
    }
    if tor {
        k.extend(["clock", "tor"]);
    }
    if vpn {
        k.push("vpn");
    }
    if tor {
        k.push("exit");
    }
    k.extend(["names", "path"]);
    if vpn && !tor {
        k.push("exit");
    }
    k.push("leaks");
    if kinds.iter().any(|k| *k != ApplianceKind::Relay) {
        k.push("closed");
    }
    k
}

impl NetStatus {
    /// Returns the status of a chain of `kinds` at its start, with every check still to be done.
    pub fn fresh(state: NetState, kinds: &[ApplianceKind], views: Vec<ApplianceView>) -> Self {
        NetStatus {
            state,
            steps: step_keys(kinds)
                .into_iter()
                .map(|key| CheckStep {
                    key,
                    state: CheckState::Waiting,
                    detail: String::new(),
                })
                .collect(),
            checked_at: None,
            progress: 0,
            exit: None,
            appliances: views,
            gate: "probes",
            stopped: None,
        }
    }

    /// Returns the status of a Space without appliances, which has no checks.
    pub fn plain(state: NetState) -> Self {
        NetStatus {
            state,
            steps: Vec::new(),
            checked_at: None,
            progress: 0,
            exit: None,
            appliances: Vec::new(),
            gate: if matches!(state, NetState::Off | NetState::Airgapped) {
                "nothing"
            } else {
                "open"
            },
            stopped: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chain_is_one_to_four_different_appliances() {
        assert!(Internet::Normal.check().is_ok());
        assert!(Internet::Off.check().is_ok());
        assert!(Internet::Through(vec![ApplianceKind::Tor]).check().is_ok());
        assert!(
            Internet::Through(vec![ApplianceKind::Relay, ApplianceKind::Tor])
                .check()
                .is_ok()
        );
        assert!(Internet::Through(vec![]).check().is_err());
        assert!(
            Internet::Through(vec![ApplianceKind::Tor, ApplianceKind::Tor])
                .check()
                .is_err()
        );
    }

    /// A Pi-hole is accepted in every order in which it can stop names, and refused after Tor,
    /// where it would stop nothing.
    #[test]
    fn a_pihole_comes_before_tor() {
        use ApplianceKind::*;
        let ok = |k: &[ApplianceKind]| Internet::Through(k.to_vec()).check().is_ok();
        let own = |k: &[ApplianceKind]| Internet::Through(k.to_vec()).own_address();
        assert!(own(&[PiHole]) && !own(&[PiHole, Tor]) && !own(&[PiHole, Vpn]));
        assert!(ok(&[PiHole]) && ok(&[PiHole, Tor]) && ok(&[PiHole, Vpn]));
        assert!(ok(&[PiHole, Tor, Vpn]) && ok(&[Relay, PiHole, Tor]));
        assert!(!ok(&[Tor, PiHole]) && !ok(&[Tor, PiHole, Vpn]));
        assert!(!ok(&[Vpn, PiHole]) && !ok(&[PiHole, PiHole]));
        let json = serde_json::to_string(&Internet::Through(vec![PiHole, Tor])).unwrap();
        assert_eq!(json, r#"{"through":["pihole","tor"]}"#);
        for k in ApplianceKind::ALL {
            assert_eq!(ApplianceKind::parse(k.key()), Some(k));
            assert!(step_keys(&[k]).contains(&k.step()), "{k:?}");
        }
    }

    #[test]
    fn the_record_reads_back_and_old_records_mean_normal() {
        for i in [
            Internet::Normal,
            Internet::Off,
            Internet::Through(vec![ApplianceKind::Tor, ApplianceKind::Relay]),
        ] {
            let j = serde_json::to_string(&i).unwrap();
            assert_eq!(serde_json::from_str::<Internet>(&j).unwrap(), i);
        }
        assert_eq!(
            serde_json::to_string(&Internet::Through(vec![ApplianceKind::Tor])).unwrap(),
            r#"{"through":["tor"]}"#
        );
    }

    #[test]
    fn tor_checks_more_than_a_relay() {
        assert_eq!(
            step_keys(&[ApplianceKind::Tor]),
            ["start", "clock", "tor", "exit", "names", "path", "leaks", "closed"]
        );
        assert_eq!(
            step_keys(&[ApplianceKind::Relay]),
            ["start", "names", "path", "leaks"]
        );
        assert_eq!(vm_name("work", ApplianceKind::Tor), "work.tor");
        assert_eq!(ApplianceKind::Tor.last_hop_policy(), Policy::Addresses);
    }

    /// An appliance after Tor also reaches addresses only, so that Tor's traffic never gets a name
    /// lookup from the Mac.
    #[test]
    fn after_tor_the_last_hop_has_addresses_only() {
        use ApplianceKind::*;
        assert_eq!(chain_last_hop_policy(&[Tor]), Policy::Addresses);
        assert_eq!(chain_last_hop_policy(&[Tor, Relay]), Policy::Addresses);
        assert_eq!(
            chain_last_hop_policy(&[Relay]),
            Policy::Direct,
            "a relay alone"
        );
        assert_eq!(
            chain_last_hop_policy(&[Vpn]),
            Policy::Endpoints(Vec::new()),
            "a VPN: its servers only"
        );
    }

    /// A VPN appliance reaches its servers over the transport its file names, no other.
    #[test]
    fn a_vpn_s_servers_keep_the_transport_of_its_file() {
        let of = |kind, text: &str| {
            let (_, servers) =
                sealedoff_protocol::vpn::with_addresses(kind, text, &|_| None).unwrap();
            endpoints(servers)
        };
        // The example key of WireGuard's own manual: nobody's.
        let key = "yAnz5TF+lXXJte14tji3zlMNq+hd2rYUIgJBgB3fBmk=";
        let wg = format!("[Interface]\nPrivateKey = {key}\nAddress = 10.0.0.2/32\n[Peer]\nPublicKey = {key}\nEndpoint = 203.0.113.5:443\n");
        assert_eq!(
            of(sealedoff_protocol::VpnKind::WireGuard, &wg),
            Policy::Endpoints(vec![("203.0.113.5:443".parse().unwrap(), Transport::Udp)])
        );
        let ovpn = "client\nproto udp\nremote 203.0.113.5 1194\nremote 203.0.113.6 443 tcp\n";
        assert_eq!(
            of(sealedoff_protocol::VpnKind::OpenVpn, ovpn),
            Policy::Endpoints(vec![
                ("203.0.113.5:1194".parse().unwrap(), Transport::Udp),
                ("203.0.113.6:443".parse().unwrap(), Transport::Tcp),
            ])
        );
    }
}
