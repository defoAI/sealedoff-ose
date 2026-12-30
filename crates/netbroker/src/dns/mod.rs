// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The broker's DNS messages: reads the guest's questions and writes the answers.
//!
//! An answer has addresses or says that there is no such name. The broker decides first whether a
//! name may be asked at all; only then does a [`Resolver`] find the addresses.
//!
//! The files beside this one:
//! - `resolve.rs`: the Mac's own resolver, and asking DNS servers directly.
//! - `filter.rs`: a filtering DNS server (Pi-hole) that stops names.
//!
//! Where it fits:
//! - `../broker/lookups.rs` reads and answers questions with it.
//! - The agent also uses [`query_a`] and [`answers_a`] for its network probes
//!   (`crates/guest-agent/src/probe.rs`).

mod filter;
mod resolve;

pub use filter::{Filter, FilterResolver, RECENT_STOPPED};
pub use resolve::{answers_a, ask_a, query_a, ResolvConfResolver, Resolver, SystemResolver};

use std::net::Ipv4Addr;

/// How long an answer may be kept, in seconds. [`crate::names`] relies on this: a made-up address
/// keeps meaning the same name for longer than this.
pub(crate) const TTL: u32 = 60;

/// One question from a guest.
pub struct Query {
    /// The question's number, which the answer repeats.
    pub id: u16,
    pub name: String,
    /// The type of record asked for; 1 is A, an IPv4 address.
    pub qtype: u16,
    /// The question section as it was received, which the answer repeats.
    question: Vec<u8>,
}

/// Returns whether `b` may be in a label of a host name (`_` is used in service names).
pub(crate) fn name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

/// Returns whether the resolver would read `name` as an address and not look it up.
///
/// As in a URL, that is so when the last label is a number: decimal, octal or `0x…`. No top-level
/// domain is one.
pub(crate) fn is_address(name: &str) -> bool {
    let last = name.rsplit('.').next().unwrap_or("");
    match last.strip_prefix("0x").or(last.strip_prefix("0X")) {
        Some(hex) => hex.bytes().all(|b| b.is_ascii_hexdigit()),
        None => !last.is_empty() && last.bytes().all(|b| b.is_ascii_digit()),
    }
}

/// Reads a query with a single question. Returns `None` for anything else, which is then ignored.
pub fn parse(msg: &[u8]) -> Option<Query> {
    if msg.len() < 12 || msg[2] & 0x80 != 0 || u16::from_be_bytes([msg[4], msg[5]]) != 1 {
        return None;
    }
    let mut i = 12;
    let mut labels = Vec::new();
    loop {
        let len = *msg.get(i)? as usize;
        if len == 0 {
            i += 1;
            break;
        }
        if len > 63 {
            return None; // A question has no compressed names.
        }
        // Only the characters of host names are accepted. With any other byte, a name could mean
        // one thing here and another further on (a NUL ends a name for Tor), and so get past the
        // list of allowed websites.
        let label = msg.get(i + 1..i + 1 + len)?;
        if !label.iter().all(|b| name_byte(*b)) {
            return None;
        }
        labels.push(std::str::from_utf8(label).ok()?.to_ascii_lowercase());
        i += 1 + len;
        if i > 255 + 12 {
            return None;
        }
    }
    let qtype = u16::from_be_bytes([*msg.get(i)?, *msg.get(i + 1)?]);
    let _class = msg.get(i + 2..i + 4)?;
    Some(Query {
        id: u16::from_be_bytes([msg[0], msg[1]]),
        name: labels.join("."),
        qtype,
        question: msg[12..i + 4].to_vec(),
    })
}

/// Makes an answer with `ips` as A records, or NXDOMAIN when `exists` is false.
pub fn respond(q: &Query, ips: &[Ipv4Addr], exists: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(64 + ips.len() * 16);
    out.extend_from_slice(&q.id.to_be_bytes());
    let rcode = if exists { 0 } else { 3 };
    out.extend_from_slice(&(0x8180u16 | rcode).to_be_bytes()); // The flags: response, recursion desired and available.
    out.extend_from_slice(&1u16.to_be_bytes());
    out.extend_from_slice(&(ips.len() as u16).to_be_bytes());
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(&q.question);
    for ip in ips {
        out.extend_from_slice(&[0xc0, 0x0c]); // A pointer to the name in the question.
        out.extend_from_slice(&[0, 1, 0, 1]); // Type A, class IN.
        out.extend_from_slice(&TTL.to_be_bytes());
        out.extend_from_slice(&4u16.to_be_bytes());
        out.extend_from_slice(&ip.octets());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_holds_only_a_host_name_s_bytes() {
        let ask = |label: &[u8]| {
            let mut q = vec![0, 1, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0, label.len() as u8];
            q.extend_from_slice(label);
            q.extend_from_slice(b"\x07allowed\x03com\0\0\x01\0\x01");
            parse(&q).map(|q| q.name)
        };
        assert_eq!(ask(b"Www-1").as_deref(), Some("www-1.allowed.com"));
        assert_eq!(ask(b"_srv").as_deref(), Some("_srv.allowed.com"));
        for bad in [
            &b"evil.com\0"[..],
            b"evil.com",
            b"a b",
            b"a/b",
            "\u{e9}".as_bytes(),
            b"\xff",
        ] {
            assert_eq!(ask(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn an_address_in_any_form_is_not_a_name() {
        for a in [
            "198.18.0.1",
            "198.18.1",
            "0xc6120001",
            "3323068417",
            "0306.022.0.1",
            "0xc6.0x12.0.0x1",
            "a.1",
            "1.0x",
        ] {
            assert!(is_address(a), "{a}");
        }
        for n in [
            "example.com",
            "1.example.com",
            "0x1.dev",
            "4.3.2.1.in-addr.arpa",
        ] {
            assert!(!is_address(n), "{n}");
        }
    }
}
