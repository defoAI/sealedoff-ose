// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! What the engine and a Space's network process say to each other.
//!
//! Both sides check what they read. The engine expects anything from the process, because somebody
//! may have taken it over.
//!
//! How it works:
//! - An [`Ask`] and its answer are one datagram each: a kind, a number that joins the two, and the
//!   rest.
//! - An [`Order`] and a [`Report`] are JSON on a stream, with their length before them.
//!
//! Where it fits: `keeper.rs`, `apart.rs` and `serve.rs` use it. `fuzz/fuzz_targets/net_asks.rs`
//! gives it rubbish.

use sealedoff_firewall::Rules;
use sealedoff_netbroker::{clean_host_name, FlowView};
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4};

/// The longest datagram on *asks*: a host name has 253 characters at most.
pub const MAX_ASK: usize = 512;
/// The most addresses in one answer.
pub const MAX_ADDRESSES: usize = 32;
/// The longest order. Two full lists for a Space and one for all are under 1 MB.
pub const MAX_ORDER: usize = 4 << 20;
/// The longest report. The list of connections is limited by the broker.
pub const MAX_REPORT: usize = 512 << 10;

/// What the process asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    /// The addresses of a name.
    Name(String),
    /// A connection.
    Connect(SocketAddrV4),
    /// A connection to what serves Git to this Space.
    Git,
}

impl Ask {
    /// Returns the datagram for this ask with the number `id`.
    pub fn bytes(&self, id: u32) -> Vec<u8> {
        let (kind, rest) = match self {
            Ask::Name(n) => (1, n.as_bytes().to_vec()),
            Ask::Connect(to) => {
                let mut b = to.ip().octets().to_vec();
                b.extend(to.port().to_be_bytes());
                (2, b)
            }
            Ask::Git => (3, Vec::new()),
        };
        let mut out = vec![kind];
        out.extend(id.to_be_bytes());
        out.extend(rest);
        out
    }

    /// Reads a datagram: its number, and what it asks for if that can be understood.
    pub fn read(b: &[u8]) -> Option<(u32, Option<Ask>)> {
        let (head, rest) = b.split_at_checked(5)?;
        let id = u32::from_be_bytes(head[1..].try_into().ok()?);
        let ask = match (head[0], rest) {
            (1, name) => std::str::from_utf8(name)
                .ok()
                .and_then(clean_host_name)
                .map(Ask::Name),
            (2, [a, b, c, d, p, q]) => Some(Ask::Connect(SocketAddrV4::new(
                Ipv4Addr::new(*a, *b, *c, *d),
                u16::from_be_bytes([*p, *q]),
            ))),
            (3, []) => Some(Ask::Git),
            _ => None,
        };
        Some((id, ask))
    }
}

/// Returns the datagram that answers the ask `id` with these addresses. For a connection there are
/// none, and the descriptor goes with it.
pub fn answer(id: u32, addresses: &[Ipv4Addr]) -> Vec<u8> {
    let mut out = id.to_be_bytes().to_vec();
    for ip in addresses.iter().take(MAX_ADDRESSES) {
        out.extend(ip.octets());
    }
    out
}

/// Reads an answer.
pub fn read_answer(b: &[u8]) -> Option<(u32, Vec<Ipv4Addr>)> {
    let (id, rest) = b.split_at_checked(4)?;
    let ips = rest
        .chunks_exact(4)
        .map(|c| Ipv4Addr::new(c[0], c[1], c[2], c[3]))
        .collect();
    Some((u32::from_be_bytes(id.try_into().ok()?), ips))
}

/// What the engine tells the process. A part that is missing stays as it was.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Order {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules: Option<Rules>,
    /// The connections to reset, by the numbers of the report.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub close: Vec<u64>,
    /// Whether the Space's connections to Git go anywhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<bool>,
}

/// What the process reports, for the screen only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub up: u64,
    pub down: u64,
    pub open: u64,
    pub refused: u64,
    pub opened: u64,
    pub names: u64,
    pub recent: Vec<String>,
    pub flows: Vec<Shown>,
}

/// One connection in a [`Report`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Shown {
    pub id: u64,
    pub name: Option<String>,
    pub to: SocketAddrV4,
    pub up: u64,
    pub down: u64,
    pub opened: u64,
    pub connecting: bool,
    pub closed: bool,
}

impl From<&FlowView> for Shown {
    fn from(f: &FlowView) -> Self {
        Shown {
            id: f.id,
            name: f.name.clone(),
            to: f.dst,
            up: f.up,
            down: f.down,
            opened: f.opened,
            connecting: f.connecting,
            closed: f.closed,
        }
    }
}

/// Writes one order or report.
pub fn write_line(to: &mut impl Write, what: &impl Serialize) -> io::Result<()> {
    let body = serde_json::to_vec(what)?;
    let n = u32::try_from(body.len()).map_err(io::Error::other)?;
    let mut all = n.to_be_bytes().to_vec();
    all.extend(body);
    to.write_all(&all)
}

/// Reads one order or report of at most `most` bytes. `None` if what came is not one; what follows
/// it can still be read.
pub fn read_line<T: for<'a> Deserialize<'a>>(
    from: &mut impl Read,
    most: usize,
) -> io::Result<Option<T>> {
    let mut n = [0; 4];
    from.read_exact(&mut n)?;
    let n = u32::from_be_bytes(n) as usize;
    if n > most {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut body = vec![0; n];
    from.read_exact(&mut body)?;
    Ok(serde_json::from_slice(&body).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ask_and_its_answer_come_through_and_rubbish_is_none() {
        let to = SocketAddrV4::new(Ipv4Addr::new(203, 0, 113, 7), 443);
        for ask in [Ask::Name("example.org".into()), Ask::Connect(to), Ask::Git] {
            assert_eq!(Ask::read(&ask.bytes(77)), Some((77, Some(ask))));
        }
        assert_eq!(Ask::read(&[1, 0, 0, 0]), None, "too short for a number");
        for bad in [
            &[9, 0, 0, 0, 1][..],
            &[2, 0, 0, 0, 1, 5],
            b"\x01\0\0\0\x01a b",
        ] {
            assert_eq!(Ask::read(bad), Some((1, None)), "{bad:?}");
        }
        let many = vec![Ipv4Addr::LOCALHOST; 99];
        let (id, ips) = read_answer(&answer(5, &many)).unwrap();
        assert_eq!((id, ips.len()), (5, MAX_ADDRESSES));
    }

    #[test]
    fn a_line_that_is_too_long_ends_the_talk_and_a_wrong_one_does_not() {
        let mut b = Vec::new();
        write_line(&mut b, &"no order").unwrap();
        write_line(&mut b, &Order::default()).unwrap();
        let mut from = &b[..];
        assert_eq!(read_line::<Order>(&mut from, 100).unwrap(), None);
        assert_eq!(
            read_line::<Order>(&mut from, 100).unwrap(),
            Some(Order::default())
        );
        assert!(read_line::<Order>(&mut &[0xff; 8][..], 100).is_err());
    }
}
