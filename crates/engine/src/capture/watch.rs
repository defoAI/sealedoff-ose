// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Follows what a Space sends and gets on its network link, and says what became of it.
//!
//! The watch sees the same frames as the broker or the appliance, on the Mac's side of the Space.
//! It takes no part in them. What became of a connection it reads from the answer: a connection
//! that was let out is accepted at once, and one that was stopped is refused at once. Which firewall
//! stopped it, it works out with the firewalls' own rules, so it need not believe an appliance.
//!
//! How it works:
//! - A lookup and its answer give a name to an address ([`Watch::names`]).
//! - A line ([`Line`]) is one lookup that led nowhere, one connection, or one packet that SealedOff
//!   carries for no Space.
//! - The last stopped lines are always kept, in memory only. All lines, and the frames themselves,
//!   are kept while a capture runs ([`super::Capture`]).
//!
//! Where it fits:
//! - `net.rs` shows it every frame. `mod.rs` beside this file starts captures and reads the lines.

use super::Capture;
use crate::firewalls::{By, Firewall, To};
use sealedoff_netbroker::{clean_host_name, dns, seen, Seen, GATEWAY};
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::{Arc, Mutex};

/// How many stopped lines are kept without a capture.
pub const RECENT: usize = 32;
/// The most addresses whose names are remembered, and the most connections that are followed.
const MOST: usize = 4096;
/// The most names remembered for one address.
const MOST_NAMES: usize = 16;

/// What a line is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum What {
    /// A name that was asked for and not found, or not looked up at all.
    Lookup,
    Connection,
    /// A packet that is neither. SealedOff carries it for no Space.
    Packet,
}

/// What became of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// Nothing has answered yet.
    Waiting,
    /// The Space's settings and firewalls let it out. An appliance after them, or the website, may
    /// still refuse it.
    LetOut,
    Stopped,
    /// A name that does not exist, or that the Space's own settings do not let it find.
    NotFound,
}

/// The firewall that stopped something, and what in it decided.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StoppedBy {
    pub firewall: String,
    pub name: String,
    /// The rule of the user's own that decided; `None` if it was something in Basic.
    pub rule: Option<u32>,
}

/// One thing that the Space did on the network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Line {
    /// When it began, in milliseconds since 1970.
    pub at: u64,
    pub what: What,
    /// The name it was for; `None` if the Space used an address of its own.
    pub name: Option<String>,
    pub ip: Option<Ipv4Addr>,
    pub port: Option<u16>,
    pub outcome: Outcome,
    /// Which firewall stopped it. `None` if it was the Space's own settings, or nothing.
    pub by: Option<StoppedBy>,
    /// How many bytes of content went out and came back.
    pub up: u64,
    pub down: u64,
    /// How often the same was tried again without a line of its own.
    pub again: u32,
}

/// The firewalls that a Space goes through: each one's id and rules.
pub type Path = Vec<(String, Firewall)>;

/// A map for the most recent things: the oldest makes room for a new one.
#[derive(Debug)]
struct Latest<K, V> {
    of: HashMap<K, V>,
    order: VecDeque<K>,
}

impl<K: Copy + Eq + std::hash::Hash, V> Latest<K, V> {
    fn new() -> Self {
        Latest {
            of: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    /// Puts `v` in the place of whatever `k` had.
    fn put(&mut self, k: K, v: V) {
        if self.of.insert(k, v).is_none() {
            self.order.push_back(k);
        }
        while self.order.len() > MOST {
            if let Some(old) = self.order.pop_front() {
                self.of.remove(&old);
            }
        }
    }
}

/// A connection that is followed: the Space's port and where it goes.
type Flow = (u16, SocketAddrV4);

/// What is known of a followed connection.
#[derive(Debug, Clone, Copy)]
struct Followed {
    outcome: Outcome,
    /// The number of its line in the capture that was running as it began.
    line: Option<usize>,
    /// Which capture that was.
    capture: u64,
}

/// Follows one Space's link.
#[derive(Debug)]
pub struct Watch {
    names: Latest<Ipv4Addr, Vec<String>>,
    flows: Latest<Flow, Followed>,
    /// The names that were asked for and not answered yet, by the number of the question and the
    /// Space's port.
    asked: Latest<(u16, u16), String>,
    /// The firewalls, to say which of them stopped something.
    path: Path,
    /// The lines that were stopped last, the newest at the end.
    recent: VecDeque<Line>,
    /// The capture that runs, or ran last, on this link.
    capture: Option<Arc<Mutex<Capture>>>,
    /// Counts the captures of this link.
    captures: u64,
}

impl Default for Watch {
    fn default() -> Self {
        Watch {
            names: Latest::new(),
            flows: Latest::new(),
            asked: Latest::new(),
            path: Vec::new(),
            recent: VecDeque::new(),
            capture: None,
            captures: 0,
        }
    }
}

/// Returns the milliseconds since 1970.
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

impl Watch {
    /// Sets the firewalls that the Space goes through from now on.
    pub fn set_path(&mut self, path: Path) {
        self.path = path;
    }

    /// Sends what follows to `capture` too.
    pub(super) fn capture(&mut self, capture: Option<Arc<Mutex<Capture>>>) {
        self.captures += 1;
        self.capture = capture;
    }

    /// Returns the lines that were stopped last, the newest at the end.
    pub fn recent(&self) -> Vec<Line> {
        self.recent.iter().cloned().collect()
    }

    /// Returns the firewall that stops a connection of the Space to `ip`, or the lookup of a name
    /// when there is no address.
    fn stopped_by(&self, name: Option<&str>, ip: Option<Ipv4Addr>, port: u16) -> Option<StoppedBy> {
        self.path.iter().find_map(|(id, f)| {
            let to = To { name, ip, port };
            let (action, by) = f.judge(to);
            let stops = match (name, ip) {
                (Some(n), None) => !f.list().may_look_up(n),
                _ => !action.allows(),
            };
            stops.then(|| StoppedBy {
                firewall: id.clone(),
                name: f.name.clone(),
                rule: match by {
                    By::Rule(n) => Some(n),
                    By::Basic(_) => None,
                },
            })
        })
    }

    /// Does `f` with the capture, if one is running, and returns what it returned.
    fn captured<T>(&self, f: impl FnOnce(&mut Capture) -> Option<T>) -> Option<T> {
        let c = self.capture.as_ref()?;
        let mut c = c.lock().unwrap_or_else(|e| e.into_inner());
        c.runs().then(|| f(&mut c))?
    }

    /// Adds a line to the capture and, if it was stopped, to the last ones. Returns its number in
    /// the capture.
    fn add(&mut self, line: Line) -> Option<usize> {
        if line.outcome == Outcome::Stopped {
            self.note_stopped(line.clone());
        }
        self.captured(|c| c.line(line))
    }

    /// Keeps a stopped line among the last ones. The same again only counts up.
    fn note_stopped(&mut self, line: Line) {
        let same = |l: &Line| {
            (l.what, &l.name, l.ip, l.port) == (line.what, &line.name, line.ip, line.port)
        };
        let before = self.recent.iter().position(same);
        let again = before
            .and_then(|i| self.recent.remove(i))
            .map_or(0, |l| l.again + 1);
        if self.recent.len() >= RECENT {
            self.recent.pop_front();
        }
        self.recent.push_back(Line { again, ..line });
    }

    /// Looks at a frame that the Space sent.
    pub fn sent(&mut self, frame: &[u8]) {
        let of = self.look_at_sent(frame);
        self.captured(|c| {
            c.frame(frame, true, of);
            Some(())
        });
    }

    /// Looks at a frame that the Space gets.
    pub fn got(&mut self, frame: &[u8]) {
        let of = self.look_at_got(frame);
        self.captured(|c| {
            c.frame(frame, false, of);
            Some(())
        });
    }

    /// Returns the number of the line that the connection `flow` has in the capture that runs now.
    fn line_of(&self, flow: &Flow) -> Option<usize> {
        let f = self.flows.of.get(flow)?;
        f.line.filter(|_| f.capture == self.captures)
    }

    /// Follows a frame from the Space. Returns the line it belongs to in the running capture.
    fn look_at_sent(&mut self, frame: &[u8]) -> Option<usize> {
        match seen(frame)? {
            // A new connection. The same SYN comes again while nothing answers.
            Seen::Tcp {
                from,
                to,
                syn: true,
                ack: false,
                ..
            } => {
                let flow = (from.port(), to);
                let waits = |f: &Followed| f.outcome == Outcome::Waiting;
                if self.flows.of.get(&flow).is_some_and(waits) {
                    if let Some(i) = self.line_of(&flow) {
                        return Some(i);
                    }
                }
                let line = self.captured(|c| {
                    c.line(Line {
                        at: now_ms(),
                        what: What::Connection,
                        name: self.names.of.get(to.ip()).and_then(|n| n.last().cloned()),
                        ip: Some(*to.ip()),
                        port: Some(to.port()),
                        outcome: Outcome::Waiting,
                        by: None,
                        up: 0,
                        down: 0,
                        again: 0,
                    })
                });
                let followed = Followed {
                    outcome: Outcome::Waiting,
                    line,
                    capture: self.captures,
                };
                self.flows.put(flow, followed);
                line
            }
            Seen::Tcp { from, to, len, .. } => {
                let i = self.line_of(&(from.port(), to))?;
                self.captured(|c| c.change(i, |l| l.up += len as u64))
            }
            // A question to the gateway.
            Seen::Udp {
                from, to, payload, ..
            } if *to.ip() == GATEWAY && to.port() == 53 => {
                let q = dns::parse(payload)?;
                self.asked.put((q.id, from.port()), q.name);
                None
            }
            // Its address, and what is meant for everybody on a network, are not the internet.
            Seen::Udp { to, .. }
                if to.port() == 67 || to.ip().is_multicast() || to.ip().is_broadcast() =>
            {
                None
            }
            Seen::Udp { to, .. } => {
                let name = self.names.of.get(to.ip()).and_then(|n| n.last().cloned());
                let line = Line {
                    at: now_ms(),
                    what: What::Packet,
                    name,
                    ip: Some(*to.ip()),
                    port: Some(to.port()),
                    outcome: Outcome::Stopped,
                    by: None,
                    up: 0,
                    down: 0,
                    again: 0,
                };
                self.add(line)
            }
        }
    }

    /// Follows a frame to the Space. Returns the line it belongs to in the running capture.
    fn look_at_got(&mut self, frame: &[u8]) -> Option<usize> {
        match seen(frame)? {
            Seen::Tcp {
                from,
                to,
                syn,
                rst,
                len,
                ..
            } => {
                let flow = (to.port(), from);
                let waiting = self.flows.of.get(&flow)?.outcome == Outcome::Waiting;
                let i = self.line_of(&flow);
                if waiting && (syn || rst) {
                    self.answered(flow, i, syn);
                }
                let i = i?;
                self.captured(|c| c.change(i, |l| l.down += len as u64))
            }
            Seen::Udp {
                from, to, payload, ..
            } if *from.ip() == GATEWAY && from.port() == 53 => {
                let id = u16::from_be_bytes([*payload.first()?, *payload.get(1)?]);
                let asked = self.asked.of.remove(&(id, to.port()))?;
                self.asked.order.retain(|k| *k != (id, to.port()));
                self.found(asked, dns::answers_a(payload, id)?, payload.get(3)? & 0x0f)
            }
            Seen::Udp { .. } => None,
        }
    }

    /// Notes that a connection was accepted, and so let out, or refused, and so stopped.
    fn answered(&mut self, flow: Flow, line: Option<usize>, accepted: bool) {
        let to = flow.1;
        let outcome = match accepted {
            true => Outcome::LetOut,
            false => Outcome::Stopped,
        };
        if let Some(f) = self.flows.of.get_mut(&flow) {
            f.outcome = outcome;
        }
        let names = self.names.of.get(to.ip()).cloned().unwrap_or_default();
        let name = names.last().cloned();
        // An address of several names was refused for each of them; the last one is named.
        let by = (!accepted)
            .then(|| self.stopped_by(name.as_deref(), Some(*to.ip()), to.port()))
            .flatten();
        if let Some(i) = line {
            let by = by.clone();
            self.captured(|c| {
                c.change(i, |l| {
                    l.outcome = outcome;
                    l.by = by;
                })
            });
        }
        if !accepted {
            self.note_stopped(Line {
                at: now_ms(),
                what: What::Connection,
                name,
                ip: Some(*to.ip()),
                port: Some(to.port()),
                outcome,
                by,
                up: 0,
                down: 0,
                again: 0,
            });
        }
    }

    /// Notes the answer to a lookup of `name`: the addresses it has, or that there is none.
    fn found(&mut self, name: String, ips: Vec<Ipv4Addr>, code: u8) -> Option<usize> {
        let name = clean_host_name(&name)?;
        for ip in &ips {
            let mut names = self.names.of.get(ip).cloned().unwrap_or_default();
            names.retain(|n| *n != name);
            if names.len() >= MOST_NAMES {
                names.remove(0);
            }
            names.push(name.clone());
            self.names.put(*ip, names);
        }
        // A name without an address of this kind is no refusal.
        if code == 0 {
            return None;
        }
        let by = self.stopped_by(Some(&name), None, 0);
        self.add(Line {
            at: now_ms(),
            what: What::Lookup,
            name: Some(name),
            ip: None,
            port: None,
            outcome: match by {
                Some(_) => Outcome::Stopped,
                None => Outcome::NotFound,
            },
            by,
            up: 0,
            down: 0,
            again: 0,
        })
    }
}
