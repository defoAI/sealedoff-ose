// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Reads what Tor answers on its control port: which circuits it has built, through which relays,
//! and which circuit carries each connection.
//!
//! The answers are shown to the user when they look at where a Space's connections go. This file
//! only parses text, so it is tested on any computer. What it returns is for display, and the Mac
//! checks it again (`Circuit::ok`).
//!
//! How it works:
//! - [`values`] splits the reply to `GETINFO` into its values, and [`circuits`], [`relay_ip`] and
//!   [`country`] read one value each.
//! - [`next_line`] and [`stream_event`] read the events Tor sends by itself, and [`Streams`] keeps
//!   what they say about the open connections.
//!
//! Where it fits:
//! - `appliance.rs` talks to the control port and uses all of this.

use sealedoff_protocol::{MAX_CIRCUITS, MAX_RELAYS};
use std::collections::HashMap;
use std::io::{BufRead, Read};
use std::net::{Ipv4Addr, SocketAddrV4};

/// The longest line that is accepted, in bytes. An event is short, so a longer line is not one of
/// Tor's.
const MAX_LINE: u64 = 4096;

/// Reads the next event line into `line`.
///
/// Fails when the connection has ended, and for a line longer than [`MAX_LINE`].
pub fn next_line(from: &mut impl BufRead, line: &mut String) -> Result<(), String> {
    line.clear();
    let n = from
        .take(MAX_LINE)
        .read_line(line)
        .map_err(|e| e.to_string())?;
    match line.ends_with('\n') {
        true => Ok(()),
        false if n as u64 == MAX_LINE => Err("a line too long to be Tor's".into()),
        false => Err("closed".into()),
    }
}

/// Returns the values of `keys` from the reply to `GETINFO` commands, in the same order.
///
/// A value comes on one line (`250-key=value`) or as a data block (`250+key=` … `.`). Fails when a
/// line reports an error (`5xx`), or a key has no value.
pub fn values(reply: &str, keys: &[&str]) -> Result<Vec<String>, String> {
    let mut out: Vec<Option<String>> = vec![None; keys.len()];
    let mut lines = reply.lines().map(|l| l.trim_end_matches('\r'));
    while let Some(line) = lines.next() {
        // A status line `5xx` reports an error. The lines of a data block are read further down, so
        // they are never taken for one.
        let b = line.as_bytes();
        if b.len() >= 4
            && b[0] == b'5'
            && b[1..3].iter().all(u8::is_ascii_digit)
            && b" -+".contains(&b[3])
        {
            return Err(line.chars().take(200).collect());
        }
        for (i, k) in keys.iter().enumerate() {
            if let Some(v) = line.strip_prefix(&format!("250-{k}=")) {
                out[i] = Some(v.to_string());
            } else if let Some(first) = line.strip_prefix(&format!("250+{k}=")) {
                let mut block = String::from(first);
                for l in lines.by_ref() {
                    if l == "." {
                        break;
                    }
                    if !block.is_empty() {
                        block.push('\n');
                    }
                    // A data line that begins with '.' has a second one in front of it, which is
                    // dropped.
                    block.push_str(
                        l.strip_prefix('.')
                            .filter(|_| l.starts_with(".."))
                            .unwrap_or(l),
                    );
                }
                out[i] = Some(block);
            }
        }
    }
    out.into_iter()
        .map(|v| v.ok_or_else(|| "Tor did not answer".to_string()))
        .collect()
}

/// A circuit that Tor has built: its id and its relays, the entry first, each as (fingerprint,
/// nickname).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Built {
    pub id: u32,
    pub path: Vec<(String, String)>,
}

/// Reads the value of `circuit-status`. Returns the circuits that can carry connections, newest
/// last and at most [`MAX_CIRCUITS`].
///
/// Those are the built ones with the purpose GENERAL or CONFLUX_LINKED, or with none given.
pub fn circuits(status: &str) -> Vec<Built> {
    let mut out = Vec::new();
    for line in status.lines() {
        let mut f = line.split_whitespace();
        let (Some(id), Some("BUILT"), Some(path)) = (f.next(), f.next(), f.next()) else {
            continue;
        };
        let Ok(id) = id.parse::<u32>() else { continue };
        let general = f
            .find_map(|x| x.strip_prefix("PURPOSE="))
            // Tor 0.4.8 and later carries streams on linked (conflux) circuits too.
            .is_none_or(|p| p == "GENERAL" || p == "CONFLUX_LINKED");
        if !general || id == 0 {
            continue;
        }
        // Each relay is `$fingerprint~nickname`, with `=` or no nickname in some versions.
        let path: Vec<(String, String)> = path
            .split(',')
            .filter_map(|hop| {
                let hop = hop.strip_prefix('$')?;
                let (fp, nick) = match hop.find(['~', '=']) {
                    Some(i) => (&hop[..i], &hop[i + 1..]),
                    None => (hop, ""),
                };
                let fp_ok = fp.len() == 40 && fp.chars().all(|c| c.is_ascii_hexdigit());
                let nick_ok = nick.len() <= 19 && nick.chars().all(|c| c.is_ascii_alphanumeric());
                (fp_ok && nick_ok).then(|| (fp.to_ascii_uppercase(), nick.to_string()))
            })
            .collect();
        if !path.is_empty() && path.len() <= MAX_RELAYS {
            out.push(Built { id, path });
        }
    }
    let skip = out.len().saturating_sub(MAX_CIRCUITS);
    out.drain(..skip);
    out
}

/// One `650 STREAM` event, which tells of a change to one of Tor's streams.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamEvent {
    pub id: u64,
    pub status: String,
    /// The circuit that carries it, 0 while there is none.
    pub circuit: u32,
    /// The address the stream goes to. `None` while Tor knows only a name, which is not kept.
    pub target: Option<SocketAddrV4>,
    /// The local port of the SOCKS connection that asked for the stream.
    pub source_port: Option<u16>,
}

/// Reads one event line. Returns `None` when it is not about a stream.
pub fn stream_event(line: &str) -> Option<StreamEvent> {
    let mut f = line.trim_end_matches('\r').split_whitespace();
    if (f.next()?, f.next()?) != ("650", "STREAM") {
        return None;
    }
    let id = f.next()?.parse().ok()?;
    let status = f.next()?.to_string();
    let circuit = f.next()?.parse().ok()?;
    let target = f.next()?.parse::<SocketAddrV4>().ok();
    let source_port = f
        .find_map(|x| x.strip_prefix("SOURCE_ADDR="))
        .and_then(|a| a.parse::<SocketAddrV4>().ok())
        .filter(|a| a.ip().is_loopback())
        .map(|a| a.port());
    Some(StreamEvent {
        id,
        status,
        circuit,
        target,
        source_port,
    })
}

/// Tor's open streams, which are found by the local port of their SOCKS connection.
#[derive(Debug, Default)]
pub struct Streams {
    /// For each stream's id: the local port, the circuit (0 for none), and the address it reached.
    by_id: HashMap<u64, (u16, u32, Option<SocketAddrV4>)>,
}

/// The most streams that are kept. A client has a few dozen at most.
const MAX_STREAMS: usize = 4096;

impl Streams {
    /// Updates the streams with one event.
    pub fn apply(&mut self, e: &StreamEvent) {
        if matches!(e.status.as_str(), "CLOSED" | "FAILED" | "DETACHED") {
            self.by_id.remove(&e.id);
            return;
        }
        if !self.by_id.contains_key(&e.id) {
            let Some(port) = e.source_port else { return };
            if self.by_id.len() >= MAX_STREAMS {
                self.by_id.clear();
            }
            self.by_id.insert(e.id, (port, 0, None));
        }
        if let Some(x) = self.by_id.get_mut(&e.id) {
            if e.circuit > 0 {
                x.1 = e.circuit;
            }
            if e.target.is_some() {
                x.2 = e.target;
            }
        }
    }

    /// Returns the circuit, if Tor has chosen one, and the address reached, for the SOCKS
    /// connection from the local `port`.
    pub fn of_port(&self, port: u16) -> Option<(Option<u32>, Option<SocketAddrV4>)> {
        self.by_id
            .values()
            .find(|x| x.0 == port)
            .map(|x| ((x.1 > 0).then_some(x.1), x.2))
    }

    /// Forgets every stream.
    pub fn clear(&mut self) {
        self.by_id.clear();
    }
}

/// Returns a relay's address from the value of `ns/id/<fingerprint>`, where it is on the `r` line.
pub fn relay_ip(ns: &str) -> Option<Ipv4Addr> {
    ns.lines()
        .find(|l| l.starts_with("r "))
        .and_then(|l| l.split_whitespace().nth(6))
        .and_then(|ip| ip.parse().ok())
}

/// Returns the two letters of a country from the value of `ip-to-country/<ip>`. Empty when Tor does
/// not know it, which it writes as `??`.
pub fn country(v: &str) -> String {
    let v = v.trim();
    if v.len() == 2 && v.chars().all(|c| c.is_ascii_alphabetic()) && v != "??" {
        v.to_ascii_lowercase()
    } else {
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FP1: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    const FP2: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const FP3: &str = "0123456789ABCDEF0123456789ABCDEF01234567";

    #[test]
    fn one_line_answers_and_data_blocks_are_both_read() {
        let reply = format!(
            "250-AUTHENTICATE ok\r\n250+circuit-status=\r\n5 BUILT ${FP1}~guard,${FP2}~middle,${FP3}~exit PURPOSE=GENERAL\r\n..dotted\r\n.\r\n250-ip-to-country/192.0.2.1=de\r\n250 OK\r\n250 closing connection\r\n"
        );
        let v = values(&reply, &["circuit-status", "ip-to-country/192.0.2.1"]).unwrap();
        assert!(v[0].starts_with("5 BUILT"));
        assert!(
            v[0].ends_with("\n.dotted"),
            "an escaped dot loses one: {:?}",
            v[0]
        );
        assert_eq!(v[1], "de");
        assert!(values("515 Authentication failed\r\n", &["x"]).is_err());
        assert!(values("552 Unrecognized key\r\n", &["x"]).is_err());
        // A circuit whose id begins with 5 is data, not an error.
        let reply = format!(
            "250+circuit-status=\r\n5 BUILT ${FP1}~g\r\n512 BUILT ${FP2}~m\r\n.\r\n250 OK\r\n"
        );
        assert_eq!(
            values(&reply, &["circuit-status"]).unwrap()[0]
                .lines()
                .count(),
            2
        );
        assert!(values("250 OK\r\n", &["missing"]).is_err());
    }

    #[test]
    fn only_built_circuits_for_connections_are_kept_entry_first() {
        let status = format!(
            "5 BUILT ${FP1}~guard,${FP2}~middle,${FP3}~exit BUILD_FLAGS=NEED_CAPACITY PURPOSE=GENERAL TIME_CREATED=2026-11-08T14:00:00\n\
             6 EXTENDED ${FP1}~guard PURPOSE=GENERAL\n\
             7 BUILT ${FP1}~guard,${FP2}~middle PURPOSE=HS_CLIENT_INTRO\n\
             8 BUILT ${FP1}=guard,${FP2},${FP3}~exit\n\
             9 BUILT $nothex~x,${FP2}~bad-nick\n\
             11 BUILT ${FP3}~g2,${FP2}~m2,${FP1}~e2 BUILD_FLAGS=NEED_CAPACITY PURPOSE=CONFLUX_LINKED\n\
             junk\n"
        );
        let c = circuits(&status);
        assert_eq!(c.len(), 3, "{c:?}");
        assert_eq!(
            c[2].id, 11,
            "a linked (conflux) circuit carries streams too"
        );
        assert_eq!(c[0].id, 5);
        assert_eq!(
            c[0].path,
            vec![
                (FP1.to_string(), "guard".to_string()),
                (FP2.to_ascii_uppercase(), "middle".to_string()),
                (FP3.to_string(), "exit".to_string()),
            ]
        );
        assert_eq!(
            c[1].path[1],
            (FP2.to_ascii_uppercase(), String::new()),
            "no nickname given"
        );
        let many: String = (1..=40)
            .map(|i| format!("{i} BUILT ${FP1}~g,${FP2}~m,${FP3}~e\n"))
            .collect();
        let c = circuits(&many);
        assert_eq!(c.len(), MAX_CIRCUITS);
        assert_eq!(c.last().unwrap().id, 40, "the newest are kept");
    }

    #[test]
    fn stream_events_pair_a_socks_connection_with_its_circuit_by_address_only() {
        let mut st = Streams::default();
        let ev = |l: &str| stream_event(l).unwrap();
        // A new stream asks for a name. The stream is kept by its port, and the name is not kept.
        st.apply(&ev(
            "650 STREAM 21 NEW 0 example.com:80 SOURCE_ADDR=127.0.0.1:53422 PURPOSE=USER",
        ));
        assert_eq!(st.of_port(53422), Some((None, None)));
        st.apply(&ev("650 STREAM 21 SENTCONNECT 5 example.com:80"));
        assert_eq!(st.of_port(53422), Some((Some(5), None)));
        // The exit has resolved the name, and Tor now gives the address it reached.
        st.apply(&ev("650 STREAM 21 REMAP 5 203.0.113.14:80 SOURCE=EXIT"));
        st.apply(&ev("650 STREAM 21 SUCCEEDED 5 203.0.113.14:80"));
        assert_eq!(
            st.of_port(53422),
            Some((Some(5), Some("203.0.113.14:80".parse().unwrap())))
        );
        assert_eq!(st.of_port(1), None);
        st.apply(&ev("650 STREAM 21 CLOSED 5 203.0.113.14:80 REASON=DONE"));
        assert_eq!(st.of_port(53422), None, "gone when closed");
        // Tor's own streams, which have no SOCKS client, and everything else are ignored.
        st.apply(&ev("650 STREAM 30 NEW 0 192.0.2.4:443 PURPOSE=DIR_FETCH"));
        assert_eq!(st.by_id.len(), 0);
        assert!(stream_event("650 CIRC 5 BUILT").is_none());
        assert!(stream_event("650 STREAM x NEW 0 a:1").is_none());
        assert_eq!(
            stream_event("650 STREAM 9 NEW 0 a:1 SOURCE_ADDR=10.0.0.1:5")
                .unwrap()
                .source_port,
            None,
            "only this VM's own SOCKS clients"
        );
    }

    #[test]
    fn a_relays_address_and_country_come_from_tor_s_own_answers() {
        let ns = "r larchwood AAAA BBBB 2026-11-08 12:00:00 198.51.100.201 9001 0\ns Fast Guard Running Stable Valid\n";
        assert_eq!(relay_ip(ns), Some(Ipv4Addr::new(198, 51, 100, 201)));
        assert_eq!(relay_ip("s Fast"), None);
        assert_eq!(country("DE"), "de");
        assert_eq!(country("??"), "");
        assert_eq!(country(""), "");
        assert_eq!(country("deu"), "");
    }

    #[test]
    fn a_line_too_long_ends_the_connection() {
        let long = "x".repeat(MAX_LINE as usize - 1);
        let mut from = std::io::Cursor::new(format!("one\n{long}\n{long}x\nlast\n"));
        let mut line = String::new();
        for want in ["one\n".to_string(), format!("{long}\n")] {
            next_line(&mut from, &mut line).unwrap();
            assert_eq!(line, want);
        }
        assert!(next_line(&mut from, &mut line)
            .unwrap_err()
            .contains("too long"));
        assert_eq!(
            next_line(&mut &b"half"[..], &mut line).unwrap_err(),
            "closed"
        );
    }
}
