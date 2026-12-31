// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Says where a rule applies: to which names or addresses, and to which ports.
//!
//! Both have one written form, in records, in messages to an appliance and in a file that a person
//! keeps. Reading it is strict: whatever is not that form is refused, so a rule can never mean
//! something else than it says. An address is kept as a number, so there is only one way to write
//! each.
//!
//! Where it fits:
//! - `judge.rs` compares a connection with both.
//! - What a person types or pastes is first brought into this form by
//!   `crates/engine/src/firewalls/typed.rs`, which also explains what is wrong with it.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::net::Ipv4Addr;
use std::str::FromStr;

/// Where a rule applies.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Place {
    /// Everywhere. Written `any`.
    Any,
    /// A name and every name under it. Written `example.org`.
    Name(String),
    /// Only the names under this one. Written `*.example.org`.
    Below(String),
    /// The addresses that begin with the same `bits` bits. Written `203.0.113.0/24`, or without the
    /// length for a single address. Never with 0 bits, which is [`Place::Any`].
    Net { first: Ipv4Addr, bits: u8 },
}

/// A text is not a [`Place`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadPlace;

/// A text is not [`Ports`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadPorts;

impl fmt::Display for BadPlace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not a name, an address or a range")
    }
}

impl fmt::Display for BadPorts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("not a port from 1 to 65535, a list or a span of them")
    }
}

/// Returns the bits that all addresses of a range of `bits` have in common, as a mask.
fn mask(bits: u8) -> u32 {
    match bits {
        0 => 0,
        n => u32::MAX << (32 - u32::from(n.min(32))),
    }
}

/// Returns whether `n` is a host name in lower case that cannot be taken for an address: its last
/// part is not a number.
fn host_name(n: &str) -> bool {
    let label = |l: &str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && l.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    // Other programs also read a last part such as 0x7f as a number.
    let last_is_number = |n: &str| {
        let l = n.rsplit('.').next().unwrap_or_default();
        l.bytes().all(|b| b.is_ascii_digit()) || l.starts_with("0x")
    };
    !n.is_empty() && n.len() <= 253 && n.split('.').all(label) && !last_is_number(n)
}

/// Returns whether `name` is under `top`.
fn under(top: &str, name: &str) -> bool {
    name.strip_suffix(top)
        .is_some_and(|rest| rest.ends_with('.') && rest.len() > 1)
}

impl Place {
    /// Returns the range that `ip` with a length of `bits` is in. A range of 0 bits is everywhere.
    pub fn net(ip: Ipv4Addr, bits: u8) -> Place {
        match bits {
            0 => Place::Any,
            _ => Place::Net {
                first: Ipv4Addr::from(u32::from(ip) & mask(bits)),
                bits: bits.min(32),
            },
        }
    }

    /// Returns whether the place holds the name `name`, which is in lower case.
    pub fn has_name(&self, name: &str) -> bool {
        match self {
            Place::Any => true,
            Place::Name(n) => n == name || under(n, name),
            Place::Below(n) => under(n, name),
            Place::Net { .. } => false,
        }
    }

    /// Returns whether the place holds the address `ip`.
    pub fn has_address(&self, ip: Ipv4Addr) -> bool {
        match self {
            Place::Any => true,
            Place::Name(_) | Place::Below(_) => false,
            Place::Net { first, bits } => u32::from(ip) & mask(*bits) == u32::from(*first),
        }
    }

    /// Returns whether everything in `other` is in this place too.
    pub fn covers(&self, other: &Place) -> bool {
        match (self, other) {
            (Place::Any, _) => true,
            (Place::Name(_), Place::Name(n) | Place::Below(n)) => self.has_name(n),
            (Place::Below(a), Place::Below(b)) => a == b || under(a, b),
            (Place::Below(a), Place::Name(b)) => under(a, b),
            (Place::Net { bits, .. }, Place::Net { first, bits: b }) => {
                bits <= b && self.has_address(*first)
            }
            _ => false,
        }
    }

    /// Returns whether the two have anything in common. A name and a range of addresses count as
    /// apart, because only a lookup could tell.
    pub fn meets(&self, other: &Place) -> bool {
        // Names and ranges are nested or apart, so one covers the other if they meet; `*.a` and
        // `a` are the only pair of names in which neither side has to.
        let below = |a: &Place, b: &Place| match (a, b) {
            (Place::Name(n), Place::Below(b)) => under(n, b) || n == b || under(b, n),
            _ => false,
        };
        self.covers(other) || other.covers(self) || below(self, other) || below(other, self)
    }
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Place::Any => f.write_str("any"),
            Place::Name(n) => f.write_str(n),
            Place::Below(n) => write!(f, "*.{n}"),
            Place::Net { first, bits: 32 } => write!(f, "{first}"),
            Place::Net { first, bits } => write!(f, "{first}/{bits}"),
        }
    }
}

impl FromStr for Place {
    type Err = BadPlace;

    fn from_str(s: &str) -> Result<Self, BadPlace> {
        if s == "any" {
            return Ok(Place::Any);
        }
        if let Some(n) = s.strip_prefix("*.") {
            return match host_name(n) {
                true => Ok(Place::Below(n.into())),
                false => Err(BadPlace),
            };
        }
        if host_name(s) {
            return Ok(Place::Name(s.into()));
        }
        let (ip, bits) = s.split_once('/').unwrap_or((s, "32"));
        // The standard library reads an address in one form only, without leading zeros.
        let ip: Ipv4Addr = ip.parse().map_err(|_| BadPlace)?;
        let plain = !bits.is_empty() && bits.bytes().all(|b| b.is_ascii_digit());
        match bits.parse::<u8>() {
            Ok(n) if plain && n <= 32 => Ok(Place::net(ip, n)),
            _ => Err(BadPlace),
        }
    }
}

impl TryFrom<String> for Place {
    type Error = BadPlace;

    fn try_from(s: String) -> Result<Self, BadPlace> {
        s.parse()
    }
}

impl From<Place> for String {
    fn from(p: Place) -> String {
        p.to_string()
    }
}

/// The most single ports and spans in one rule.
pub const MAX_SPANS: usize = 16;

/// The ports a rule is for: spans from one port to another, in order and apart. None means every
/// port. Written `any`, `443`, `80, 443` or `8000-8100`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Ports(Vec<(u16, u16)>);

impl Ports {
    /// Every port.
    pub const ANY: Ports = Ports(Vec::new());

    /// Returns the ports of these spans. Spans that touch become one, and all ports become
    /// [`Ports::ANY`].
    fn of(mut spans: Vec<(u16, u16)>) -> Ports {
        spans.sort_unstable();
        let mut out: Vec<(u16, u16)> = Vec::new();
        for (a, b) in spans {
            match out.last_mut() {
                Some(last) if u32::from(a) <= u32::from(last.1) + 1 => last.1 = last.1.max(b),
                _ => out.push((a, b)),
            }
        }
        match out.as_slice() {
            [(1, u16::MAX)] => Ports::ANY,
            _ => Ports(out),
        }
    }

    /// Returns only `port`.
    pub fn one(port: u16) -> Ports {
        Ports(vec![(port, port)])
    }

    /// Returns whether these are all ports.
    pub fn is_any(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns the first and last port of each span.
    pub(crate) fn spans(&self) -> &[(u16, u16)] {
        match self.is_any() {
            true => &[(0, u16::MAX)],
            false => &self.0,
        }
    }

    /// Returns whether `port` is one of them.
    pub fn has(&self, port: u16) -> bool {
        self.spans().iter().any(|(a, b)| (*a..=*b).contains(&port))
    }

    /// Returns whether every port of `other` is here too.
    pub fn covers(&self, other: &Ports) -> bool {
        let in_one = |(a, b): &(u16, u16)| self.spans().iter().any(|(c, d)| c <= a && b <= d);
        other.spans().iter().all(in_one)
    }

    /// Returns whether the two have a port in common.
    pub fn meets(&self, other: &Ports) -> bool {
        let apart = |(a, b): &(u16, u16), (c, d): &(u16, u16)| b < c || d < a;
        self.spans()
            .iter()
            .any(|x| other.spans().iter().any(|y| !apart(x, y)))
    }
}

impl fmt::Display for Ports {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_any() {
            return f.write_str("any");
        }
        for (i, (a, b)) in self.0.iter().enumerate() {
            let comma = if i > 0 { ", " } else { "" };
            match a == b {
                true => write!(f, "{comma}{a}")?,
                false => write!(f, "{comma}{a}-{b}")?,
            }
        }
        Ok(())
    }
}

impl FromStr for Ports {
    type Err = BadPorts;

    fn from_str(s: &str) -> Result<Self, BadPorts> {
        if s.trim() == "any" {
            return Ok(Ports::ANY);
        }
        // Digits only: the standard library would also read "+80".
        let port = |p: &str| match p.trim() {
            p if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) => {
                p.parse::<u16>().ok().filter(|n| *n > 0)
            }
            _ => None,
        };
        let mut spans = Vec::new();
        for part in s.split(',') {
            let (a, b) = part.split_once('-').unwrap_or((part, part));
            match (port(a), port(b)) {
                (Some(a), Some(b)) if a <= b && spans.len() < MAX_SPANS => spans.push((a, b)),
                _ => return Err(BadPorts),
            }
        }
        Ok(Ports::of(spans))
    }
}

impl TryFrom<String> for Ports {
    type Error = BadPorts;

    fn try_from(s: String) -> Result<Self, BadPorts> {
        s.parse()
    }
}

impl From<Ports> for String {
    fn from(p: Ports) -> String {
        p.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Place {
        s.parse().unwrap_or_else(|_| panic!("{s:?}"))
    }

    fn ports(s: &str) -> Ports {
        s.parse().unwrap_or_else(|_| panic!("{s:?}"))
    }

    #[test]
    fn a_place_has_one_written_form() {
        for (typed, kept) in [
            ("any", "any"),
            ("example.org", "example.org"),
            ("*.example.org", "*.example.org"),
            ("203.0.113.40", "203.0.113.40"),
            ("203.0.113.40/32", "203.0.113.40"),
            ("203.0.113.77/24", "203.0.113.0/24"),
            ("0.0.0.0/0", "any"),
            ("10.0.0.0/0", "any"),
        ] {
            assert_eq!(p(typed).to_string(), kept);
            assert_eq!(p(kept), p(typed));
        }
    }

    /// What is not that form is refused, so that nothing is kept that would never fit or would fit
    /// more than it says.
    #[test]
    fn anything_else_is_not_a_place() {
        for bad in [
            "",
            " ",
            "*",
            "*.",
            "Example.org",
            "example.org.",
            ".example.org",
            "a..b",
            "-a.example",
            "exa mple.org",
            "a.example,b.example",
            "https://example.org",
            "example.org/x",
            "example.org:443",
            "192.0.2.0/",
            "192.0.2.0/33",
            "192.0.2.0/+8",
            "192.0.2.0/a",
            "203.0.113.040",
            "203.0.113",
            "3232235796",
            "0xc0a80114",
            "999.1.1.1",
            "fe80::1",
            "*.203.0.113.40",
            "x.203.0.113.40",
        ] {
            assert_eq!(bad.parse::<Place>(), Err(BadPlace), "{bad:?}");
        }
    }

    #[test]
    fn a_name_covers_what_is_under_it_and_nothing_that_looks_like_it() {
        let n = p("github.com");
        assert!(n.has_name("github.com") && n.has_name("api.github.com"));
        assert!(!n.has_name("notgithub.com") && !n.has_name("github.com.evil.example"));
        let b = p("*.i.example");
        assert!(b.has_name("a.i.example") && b.has_name("a.b.i.example"));
        assert!(!b.has_name("i.example") && !b.has_name(".i.example"));
        assert!(!n.has_address(Ipv4Addr::LOCALHOST));
    }

    #[test]
    fn a_range_holds_its_addresses() {
        let r = p("203.0.113.0/24");
        assert!(r.has_address("203.0.113.0".parse().unwrap()));
        assert!(r.has_address("203.0.113.255".parse().unwrap()));
        assert!(!r.has_address("203.0.114.0".parse().unwrap()));
        assert!(!r.has_name("203.0.113.0"));
        assert!(p("198.51.100.4/31").has_address("198.51.100.5".parse().unwrap()));
        assert!(!p("198.51.100.4/31").has_address("198.51.100.6".parse().unwrap()));
    }

    #[test]
    fn places_cover_and_meet() {
        let cover = [
            ("any", "example.org"),
            ("any", "203.0.113.1"),
            ("example.org", "www.example.org"),
            ("example.org", "*.example.org"),
            ("*.example.org", "www.example.org"),
            ("*.example.org", "*.www.example.org"),
            ("192.0.0.0/8", "192.168.0.0/16"),
        ];
        for (a, b) in cover {
            assert!(p(a).covers(&p(b)), "{a} covers {b}");
            assert!(p(a).meets(&p(b)) && p(b).meets(&p(a)), "{a} meets {b}");
        }
        let not = [
            ("*.example.org", "example.org"),
            ("example.org", "any"),
            ("203.0.113.0/25", "203.0.113.0/24"),
        ];
        for (a, b) in not {
            assert!(!p(a).covers(&p(b)), "{a} does not cover {b}");
            assert!(p(a).meets(&p(b)), "{a} meets {b}");
        }
        for (a, b) in [
            ("example.org", "example.com"),
            ("203.0.113.0/25", "203.0.113.128/25"),
            ("example.org", "203.0.113.1"),
        ] {
            assert!(!p(a).meets(&p(b)) && !p(b).meets(&p(a)), "{a} and {b}");
        }
    }

    #[test]
    fn ports_have_one_written_form() {
        for (typed, kept) in [
            ("any", "any"),
            ("443", "443"),
            ("443,80", "80, 443"),
            ("80, 443", "80, 443"),
            ("8000-8100", "8000-8100"),
            ("80-90, 85-100", "80-100"),
            ("80, 81", "80-81"),
            ("1-65535", "any"),
            ("1-100,101-65535", "any"),
        ] {
            assert_eq!(ports(typed).to_string(), kept, "{typed}");
        }
        for bad in [
            "",
            "443,",
            ",443",
            "0",
            "70000",
            "9000-8000",
            "1-2-3",
            "https",
            "+80",
            "80-",
            "-80",
        ] {
            assert_eq!(bad.parse::<Ports>(), Err(BadPorts), "{bad:?}");
        }
        let many = (1..=20).map(|n| (n * 2).to_string()).collect::<Vec<_>>();
        assert_eq!(many.join(",").parse::<Ports>(), Err(BadPorts));
    }

    #[test]
    fn ports_cover_and_meet() {
        let s = ports("80, 8000-8100");
        assert!(s.has(80) && s.has(8000) && s.has(8100) && !s.has(8101) && !s.has(443));
        assert!(Ports::ANY.has(0) && Ports::ANY.covers(&s) && !s.covers(&Ports::ANY));
        assert!(s.covers(&ports("8050-8060")) && !s.covers(&ports("80, 443")));
        assert!(s.meets(&ports("8100-9000")) && !s.meets(&ports("443")));
        assert!(s.meets(&Ports::ANY) && Ports::ANY.meets(&s));
    }
}
