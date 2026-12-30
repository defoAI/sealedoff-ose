// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Shows what a Space is connected to, and lets the user act on it.
//!
//! The list comes from the broker that makes the Space's connections: the engine's own, or the one
//! in the first appliance, which with Tor also reports the path of each connection. From the page
//! *Network*, the user can close a connection, block a website, let a website through the Pi-hole,
//! pause the Pi-hole, ask Tor for a new path, or record the Space's packets.
//!
//! How it works:
//! - `connections` puts the view together. It does not wait for anything: an appliance's list is
//!   the one its guard asked for last.
//! - A blocked website is kept on the Space's record, so it also holds at the next start, and is
//!   given to the broker or the appliance at once.
//! - A packet record is written by the Space's link itself.
//!
//! Where it fits:
//! - Called by `crates/host/src/engine/network.rs` and by `crates/cli`.
//! - The connections are in `crates/netbroker`; `appliances/guard.rs` asks an appliance for its
//!   own. The records are in `packets.rs`.

use crate::packets::{Ended, RecordInfo, Recorder};
use crate::{EngineError, SpaceManager};
use sealedoff_netbroker::clean_host_name;
use sealedoff_policy::Endpoint;
use serde::Serialize;
use std::path::Path;

/// One connection, for the screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Connection {
    /// The broker's number for it, by which it is closed.
    pub id: u64,
    /// The website, as the Space asked for it. `None` if the Space used an address directly.
    pub name: Option<String>,
    /// The address it goes to. Behind Tor this is a made-up address of the gateway's, because the
    /// Space must not learn the real one.
    pub addr: String,
    pub port: u16,
    pub udp: bool,
    pub up: u64,
    pub down: u64,
    /// How many seconds ago it was opened.
    pub secs: u64,
    /// The Tor circuit that carries it.
    pub circuit: Option<u32>,
    /// Behind Tor, the address that the exit reached, as Tor reports it. It is not looked up on the
    /// Mac.
    pub remote: Option<String>,
    /// Whether the Mac is still connecting.
    pub connecting: bool,
    /// Whether it closed a moment ago. The broker still lists it for a few seconds.
    pub closed: bool,
}

/// One relay of a Tor circuit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RelayView {
    pub fingerprint: String,
    pub nickname: String,
    pub ip: Option<String>,
    /// Two lower-case letters, or empty.
    pub country: String,
}

/// One path through Tor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CircuitView {
    pub id: u32,
    /// The relays, beginning with the entry.
    pub relays: Vec<RelayView>,
}

/// The network of a Space at this moment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SpaceNet {
    pub id: String,
    /// Whether it has no network now, because it is not running or has no internet.
    pub none: bool,
    /// The appliance that reported this (`tor`, `vpn`, …). `None` if it comes from the engine's own
    /// broker.
    pub via: Option<&'static str>,
    pub connections: Vec<Connection>,
    pub circuits: Vec<CircuitView>,
    /// The names or addresses it was refused last, the newest at the end.
    pub refused: Vec<String>,
    /// The names that the user blocked.
    pub blocked: Vec<String>,
    /// The packet record that is running, or the last one.
    pub record: Option<RecordInfo>,
}

impl SpaceManager {
    /// Returns what Space `id` is connected to now. This waits for nothing: an appliance's list is
    /// the one that its guard asked for last, about a second old while this keeps being called.
    pub fn connections(&self, id: &str) -> Result<SpaceNet, EngineError> {
        let r = self.record(id)?;
        // A Space that is not running, or has no network device, has nothing to list.
        let mut out = SpaceNet {
            id: id.to_string(),
            none: true,
            via: None,
            connections: Vec::new(),
            circuits: Vec::new(),
            refused: Vec::new(),
            blocked: r.blocked.clone(),
            record: None,
        };
        let Some(run) = self.running.get(id) else {
            return Ok(out);
        };
        let Some(net) = &run.net else {
            return Ok(out);
        };
        // What the link itself knows: its packet record and what was refused.
        out.none = false;
        out.record = net.recorder.lock().unwrap().as_ref().map(|x| x.info());
        out.refused = net
            .counters
            .recent_refused
            .lock()
            .unwrap()
            .iter()
            .cloned()
            .collect();
        let t = crate::now();
        match &run.chain {
            // The first appliance makes the connections; its guard has its list.
            Some(chain) => {
                out.via = r.internet.appliances().first().map(|k| k.key());
                let (flows, circuits) = chain.flows();
                // The names were checked when they arrived, and are cleaned again here because they
                // are shown.
                out.connections = flows
                    .into_iter()
                    .map(|f| Connection {
                        id: f.id,
                        name: clean_host_name(&f.name),
                        addr: f.addr.ip().to_string(),
                        port: f.addr.port(),
                        udp: f.udp,
                        up: f.up,
                        down: f.down,
                        secs: f.secs,
                        circuit: f.circuit,
                        remote: f.remote.map(|r| r.to_string()),
                        connecting: false,
                        closed: f.closed,
                    })
                    .collect();
                out.circuits = circuits
                    .into_iter()
                    .map(|c| CircuitView {
                        id: c.id,
                        relays: c
                            .relays
                            .into_iter()
                            .map(|x| RelayView {
                                fingerprint: x.fingerprint,
                                nickname: x.nickname,
                                ip: x.ip.map(|i| i.to_string()),
                                country: x.country.to_ascii_lowercase(),
                            })
                            .collect(),
                    })
                    .collect();
            }
            // The engine's own broker makes them.
            None => {
                out.connections = net
                    .counters
                    .flows
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|f| Connection {
                        id: f.id,
                        name: f.name.clone(),
                        addr: f.dst.ip().to_string(),
                        port: f.dst.port(),
                        udp: false,
                        up: f.up,
                        down: f.down,
                        secs: t.saturating_sub(f.opened),
                        circuit: None,
                        remote: None,
                        connecting: f.connecting,
                        closed: f.closed,
                    })
                    .collect();
            }
        }
        Ok(out)
    }

    /// Closes one connection of Space `id`. The app that had it may open it again.
    pub fn close_connection(&self, id: &str, connection: u64) -> Result<(), EngineError> {
        self.record(id)?;
        if let Some(run) = self.running.get(id) {
            match (&run.chain, &run.net) {
                (Some(c), _) => c.close(connection),
                (None, Some(n)) => n.close(connection),
                _ => {}
            }
        }
        Ok(())
    }

    /// Blocks `name` in Space `id`. This is kept on the record, applied at once (open connections
    /// to it are closed), and noted in the feed.
    pub fn block_site(&mut self, id: &str, name: &str) -> Result<(), EngineError> {
        let name = clean_host_name(name).ok_or_else(|| EngineError::NotASite(name.into()))?;
        let r = self
            .spaces
            .get_mut(id)
            .ok_or_else(|| EngineError::NoSuchSpace(id.into()))?;
        if r.blocked.contains(&name) {
            return Ok(());
        }
        if r.blocked.len() >= sealedoff_netbroker::MAX_BLOCKED {
            return Err(EngineError::TooMany("blocked websites"));
        }
        let before = r.clone();
        r.blocked.push(name);
        r.blocked.sort();
        self.apply_blocked(id, before)?;
        self.note_or_say(
            "feed.net.blocked",
            Endpoint::Space(id.into()),
            Endpoint::Mac,
            None,
            None,
        );
        Ok(())
    }

    /// Lets Space `id` reach `name` again.
    pub fn unblock_site(&mut self, id: &str, name: &str) -> Result<(), EngineError> {
        let r = self
            .spaces
            .get_mut(id)
            .ok_or_else(|| EngineError::NoSuchSpace(id.into()))?;
        if !r.blocked.iter().any(|b| b == name) {
            return Ok(());
        }
        let before = r.clone();
        r.blocked.retain(|b| b != name);
        self.apply_blocked(id, before)?;
        self.note_or_say(
            "feed.net.unblocked",
            Endpoint::Space(id.into()),
            Endpoint::Mac,
            None,
            None,
        );
        Ok(())
    }

    /// Lets `name` and its subdomains through the Pi-hole of Space `id`, or stops them again. This
    /// is kept on the record and applied at once.
    pub fn allow_site(&mut self, id: &str, name: &str, on: bool) -> Result<(), EngineError> {
        let name = clean_host_name(name).ok_or_else(|| EngineError::NotASite(name.into()))?;
        let r = self
            .spaces
            .get_mut(id)
            .ok_or_else(|| EngineError::NoSuchSpace(id.into()))?;
        if r.pihole_allowed.contains(&name) == on {
            return Ok(());
        }
        if on && r.pihole_allowed.len() >= sealedoff_protocol::MAX_RULE_NAMES {
            return Err(EngineError::TooMany("websites let through"));
        }
        let before = r.clone();
        r.pihole_allowed.retain(|a| *a != name);
        if on {
            r.pihole_allowed.push(name);
            r.pihole_allowed.sort();
        }
        let saved = self.save_change(id, before);
        let names = self.record(id)?.pihole_allowed.clone();
        if let Some(c) = self.running.get(id).and_then(|r| r.chain.as_ref()) {
            c.allow(names);
        }
        saved?;
        let key = match on {
            true => "feed.net.letThrough",
            false => "feed.net.stoppedAgain",
        };
        self.note_or_say(key, Endpoint::Space(id.into()), Endpoint::Mac, None, None);
        Ok(())
    }

    /// Lets the Pi-hole of Space `id` pass everything for `secs` seconds; 0 ends the pause at once.
    /// The pause is not recorded, so a start always begins with the filter on.
    pub fn pause_pihole(&mut self, id: &str, secs: u32) -> Result<(), EngineError> {
        self.record(id)?;
        if let Some(c) = self.running.get(id).and_then(|r| r.chain.as_ref()) {
            c.pause_filter(secs.min(sealedoff_protocol::MAX_FILTER_PAUSE));
        }
        Ok(())
    }

    /// Saves the names that Space `id` blocks, which were those in `before`, and gives them to the
    /// Space if it runs. If they can't be saved, the Space blocks what either list holds until
    /// SealedOff ends.
    fn apply_blocked(&mut self, id: &str, before: crate::SpaceRecord) -> Result<(), EngineError> {
        let saved = self.save_change(id, before);
        let names = self.record(id)?.blocked.clone();
        if let Some(run) = self.running.get(id) {
            if let Some(c) = &run.chain {
                c.block(names.clone());
            }
            if let Some(n) = &run.net {
                n.block(names);
            }
        }
        saved
    }

    /// Notes in the feed that a log of Space `id`'s connections was saved to the Mac, because it
    /// holds the websites the Space talked to.
    pub fn note_network_log(&self, id: &str) -> Result<(), EngineError> {
        if self.record(id)?.throwaway {
            return Err(EngineError::NeverRecorded);
        }
        self.record_feed("feed.net.log", Endpoint::Space(id.into()), Endpoint::Mac)
    }

    /// Lets new connections of Space `id` take a new path through Tor. Does nothing without Tor.
    pub fn new_tor_path(&self, id: &str) -> Result<(), EngineError> {
        self.record(id)?;
        if let Some(c) = self.running.get(id).and_then(|r| r.chain.as_ref()) {
            c.new_path();
        }
        Ok(())
    }

    /// Starts a packet record of Space `id`'s own link in `path`, a new file. The app offers this
    /// only under *Advanced*. It is noted in the feed, because what the record holds leaves the
    /// Space. Fails for a throwaway.
    pub fn start_record(&mut self, id: &str, path: &Path) -> Result<RecordInfo, EngineError> {
        let r = self.record(id)?;
        if r.throwaway {
            // Nothing about a throwaway may be written down.
            return Err(EngineError::NeverRecorded);
        }
        let net = self
            .running
            .get(id)
            .and_then(|x| x.net.clone())
            .ok_or_else(|| EngineError::NoNetwork(r.name.clone()))?;
        let mut slot = net.recorder.lock().unwrap();
        if slot.as_ref().is_some_and(|x| x.on()) {
            return Err(EngineError::Recording);
        }
        let rec = Recorder::create(path)?;
        let info = rec.info();
        *slot = Some(rec);
        drop(slot);
        self.note_or_say(
            "feed.net.recording",
            Endpoint::Space(id.into()),
            Endpoint::Mac,
            None,
            None,
        );
        Ok(info)
    }

    /// Stops the packet record of Space `id`. Returns the record as it ended, or `None` if there
    /// was none.
    pub fn stop_record(&mut self, id: &str) -> Result<Option<RecordInfo>, EngineError> {
        self.record(id)?;
        let Some(net) = self.running.get(id).and_then(|x| x.net.clone()) else {
            return Ok(None);
        };
        let rec = net.recorder.lock().unwrap().clone();
        Ok(rec.map(|r| {
            r.stop(Ended::Stopped);
            r.info()
        }))
    }
}
