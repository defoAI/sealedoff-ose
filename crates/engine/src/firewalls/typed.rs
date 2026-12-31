// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Reads what a person typed or pasted as a place or a port, and says what is wrong with it.
//!
//! People paste whole web addresses, and mistype. What can be understood is brought into the one
//! form that a rule has; everything else is refused with the reason, and never kept as a rule that
//! would match nothing, or more than it seems to.
//!
//! Where it fits:
//! - The screens, both command lines and an assistant's changes all come through here.
//! - The forms themselves are in `crates/firewall/src/place.rs`.

use sealedoff_firewall::{Place, Ports};
use std::net::{Ipv4Addr, Ipv6Addr};

/// Why a firewall, a rule or what was typed for one is refused. [`Wrong::key`] names it for the
/// words of the screen.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Wrong {
    #[error("type a website or an address first")]
    Nothing,
    #[error("{0:?} is not a website's name or an address")]
    Place(String),
    #[error("{0:?} is not a range: write it like 203.0.113.0/24, with a number from 0 to 32")]
    Range(String),
    #[error("a Space has no IPv6, so there is nothing to allow or block")]
    Ipv6,
    #[error("one website or address at a time")]
    Several,
    #[error("anybody can have a name under {0:?}: write the whole name, like example.com")]
    Ending(String),
    #[error("{0:?} is not a port: write a number from 1 to 65535, several with commas, or a span like 8000-8100")]
    Ports(String),
    #[error("the address has a port too: write it in one place")]
    TwoPorts,
    #[error("a website is allowed or blocked on every port: for port {0} alone, add a rule")]
    PortHere(u16),
    #[error("that would allow everything: choose \"allow\" as the starting point for that")]
    AllowsAll,
    #[error("a firewall needs a name of at most 40 characters")]
    Name,
    #[error("another firewall is called {0:?}")]
    NameTaken(String),
    #[error("a note is one line of at most 80 characters")]
    Note,
    #[error("a firewall has at most 200 rules")]
    TooManyRules,
    #[error("a firewall has at most 200 websites that it allows, and 200 that it blocks")]
    TooManySites,
    #[error("the firewalls of {0} have too many rules together")]
    TooLong(String),
    #[error("a Space goes through at most 8 firewalls")]
    TooManyInPath,
    #[error("there are at most 64 firewalls")]
    TooManyFirewalls,
    #[error("two rules have the id {0}")]
    SameId(u32),
    #[error("there is no rule {0}")]
    NoRule(u32),
    #[error("there is no firewall {0:?}")]
    NoFirewall(String),
    #[error("the firewall was changed meanwhile: look at it again")]
    Changed,
    #[error("a Space uses it")]
    InUse,
}

impl Wrong {
    /// Returns the name of the reason in the table of words, and what fills its place.
    pub fn key(&self) -> (&'static str, String) {
        let none = String::new;
        match self {
            Wrong::Nothing => ("nothing", none()),
            Wrong::Place(t) => ("place", t.clone()),
            Wrong::Range(t) => ("range", t.clone()),
            Wrong::Ipv6 => ("ipv6", none()),
            Wrong::Several => ("several", none()),
            Wrong::Ending(t) => ("ending", t.clone()),
            Wrong::Ports(t) => ("ports", t.clone()),
            Wrong::TwoPorts => ("twoPorts", none()),
            Wrong::PortHere(p) => ("portHere", p.to_string()),
            Wrong::AllowsAll => ("allowsAll", none()),
            Wrong::Name => ("name", none()),
            Wrong::NameTaken(t) => ("nameTaken", t.clone()),
            Wrong::Note => ("note", none()),
            Wrong::TooManyRules
            | Wrong::TooManySites
            | Wrong::TooLong(_)
            | Wrong::TooManyInPath
            | Wrong::TooManyFirewalls => ("tooMany", none()),
            Wrong::SameId(_)
            | Wrong::NoRule(_)
            | Wrong::NoFirewall(_)
            | Wrong::Changed
            | Wrong::InUse => ("changed", none()),
        }
    }
}

/// Returns the start of a text that was typed, short enough to be shown.
fn shown(t: &str) -> String {
    t.chars().filter(|c| !c.is_control()).take(60).collect()
}

/// Reads a website, an address or a range, and the port if one came with it. An empty text is
/// refused; `any` is everywhere.
pub fn place(typed: &str) -> Result<(Place, Option<u16>), Wrong> {
    let t = typed.trim().to_ascii_lowercase();
    if t.is_empty() {
        return Err(Wrong::Nothing);
    }
    if t.contains(|c: char| c.is_whitespace() || c == ',' || c == ';') {
        return Err(Wrong::Several);
    }
    if t == "any" || t == "*" {
        return Ok((Place::Any, None));
    }
    // A range is the one thing in which a stroke is not the start of a path.
    if let Some((ip, bits)) = t.split_once('/') {
        if ip.parse::<Ipv4Addr>().is_ok() {
            let range = t.parse::<Place>().map_err(|_| Wrong::Range(shown(&t)))?;
            debug_assert!(!bits.is_empty());
            return Ok((range, None));
        }
    }
    if t.trim_matches(['[', ']']).parse::<Ipv6Addr>().is_ok() || t.contains('[') {
        return Err(Wrong::Ipv6);
    }
    // Take a web address apart: what it begins with, who signs in, the host, its port, the rest.
    let (scheme, rest) = match t.split_once("://") {
        Some((s, r)) => (Some(s), r),
        None => (None, t.as_str()),
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, after) = rest.split_at(end);
    let (user, host) = host.rsplit_once('@').unwrap_or(("", host));
    let (host, port) = match host.split_once(':') {
        None => (host, None),
        // `git@host:folder/project` has a path after the colon, not a port.
        Some((h, p)) if !user.is_empty() && scheme.is_none() && !is_number(p) => (h, None),
        Some((h, p)) => (h, Some(one_port(p)?)),
    };
    let port = port.or(match scheme {
        Some("https" | "wss") => Some(443),
        Some("http" | "ws") => Some(80),
        Some("ssh") => Some(22),
        Some("ftp") => Some(21),
        Some("git") => Some(9418),
        None if user == "git" => Some(22),
        _ => None,
    });
    let host = host.strip_suffix('.').unwrap_or(host);
    // Without a scheme, a path after an address is a mistyped range.
    let is_range = scheme.is_none() && host.parse::<Ipv4Addr>().is_ok() && !after.is_empty();
    if is_range {
        return Err(Wrong::Range(shown(&t)));
    }
    let place: Place = host.parse().map_err(|_| Wrong::Place(shown(host)))?;
    match ending(&place) {
        Some(n) => Err(Wrong::Ending(n)),
        None => Ok((place, port)),
    }
}

/// Returns the name of a place under which anybody can have a name, such as `com` or `co.uk`. A
/// rule for it would be about everybody's websites.
pub(super) fn ending(place: &Place) -> Option<String> {
    match place {
        Place::Name(n) | Place::Below(n) => {
            (!n.contains('.') || sealedoff_spacefile::words::is_ending(n)).then(|| n.clone())
        }
        _ => None,
    }
}

/// Returns whether the text is digits only.
fn is_number(t: &str) -> bool {
    !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit())
}

/// Reads one port.
pub fn one_port(typed: &str) -> Result<u16, Wrong> {
    let t = typed.trim();
    match t.parse::<u16>() {
        Ok(n) if n > 0 && is_number(t) => Ok(n),
        _ => Err(Wrong::Ports(shown(t))),
    }
}

/// Reads the ports of a rule. An empty text is every port. The commas of other scripts are commas
/// too.
pub fn ports(typed: &str) -> Result<Ports, Wrong> {
    let plain = typed.replace(['，', '、', '،'], ",");
    match plain.trim() {
        "" => Ok(Ports::ANY),
        t => t.parse().map_err(|_| Wrong::Ports(shown(t))),
    }
}

/// Reads where a rule applies: a place, which may be empty for everywhere, and its ports. A port
/// that came with the place counts if no ports were given.
pub fn rule(to: &str, on: &str) -> Result<(Place, Ports), Wrong> {
    let (place, port) = match to.trim() {
        "" => (Place::Any, None),
        t => place(t)?,
    };
    let given = ports(on)?;
    // A web address says its port without anybody meaning it, so ports that were given count.
    let written = to.rsplit(':').next().is_some_and(is_number_with_path);
    match port {
        Some(p) if given.is_any() => Ok((place, Ports::one(p))),
        Some(p) if written && given != Ports::one(p) => Err(Wrong::TwoPorts),
        _ => Ok((place, given)),
    }
}

/// Returns whether a text begins with digits that end it or are followed by a path.
fn is_number_with_path(t: &str) -> bool {
    is_number(t.split(['/', '?', '#']).next().unwrap_or_default())
}

/// Reads a website or address for the lists that hold on every port. The `www.` of a website is
/// left out, because people mean the website by it.
pub fn site(typed: &str) -> Result<Place, Wrong> {
    let (place, port) = place(typed)?;
    let written = typed
        .trim()
        .rsplit(':')
        .next()
        .is_some_and(is_number_with_path);
    if let (Some(p), true) = (port, written) {
        return Err(Wrong::PortHere(p));
    }
    Ok(match &place {
        Place::Any => return Err(Wrong::AllowsAll),
        Place::Name(n) => match n.strip_prefix("www.") {
            Some(rest) if rest.contains('.') && !sealedoff_spacefile::words::is_ending(rest) => {
                Place::Name(rest.into())
            }
            _ => place,
        },
        _ => place,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(t: &str) -> (String, Option<u16>) {
        let (p, port) = place(t).unwrap_or_else(|e| panic!("{t:?}: {e}"));
        (p.to_string(), port)
    }

    #[test]
    fn a_pasted_address_becomes_the_place_it_names() {
        for (typed, to, port) in [
            ("Example.org", "example.org", None),
            (" example.org. ", "example.org", None),
            (
                "https://www.bank.example/login?x=1#top",
                "www.bank.example",
                Some(443),
            ),
            ("http://example.org:8080/a/b", "example.org", Some(8080)),
            ("https://me:pw@example.org/", "example.org", Some(443)),
            ("git@github.com:foo/bar.git", "github.com", Some(22)),
            ("ssh://git@github.com/foo", "github.com", Some(22)),
            ("example.org/path", "example.org", None),
            ("github.com:22", "github.com", Some(22)),
            ("*.example.org", "*.example.org", None),
            ("203.0.113.40:8443", "203.0.113.40", Some(8443)),
            ("203.0.113.9/24", "203.0.113.0/24", None),
            ("https://203.0.113.9/24", "203.0.113.9", Some(443)),
            ("any", "any", None),
        ] {
            assert_eq!(p(typed), (to.to_string(), port), "{typed}");
        }
    }

    #[test]
    fn what_cannot_be_read_is_refused_with_its_reason() {
        let range = |t: &str| Wrong::Range(t.into());
        for (typed, why) in [
            ("", Wrong::Nothing),
            ("that ad site", Wrong::Several),
            ("a.example, b.example", Wrong::Several),
            ("192.0.2.0/", range("192.0.2.0/")),
            ("192.0.2.0/33", range("192.0.2.0/33")),
            ("192.0.2.0/abc", range("192.0.2.0/abc")),
            ("fe80::1", Wrong::Ipv6),
            ("[::1]:80", Wrong::Ipv6),
            ("com", Wrong::Ending("com".into())),
            ("co.uk", Wrong::Ending("co.uk".into())),
            ("*.co.uk", Wrong::Ending("co.uk".into())),
            ("router", Wrong::Ending("router".into())),
            ("203.0.113.040", Wrong::Place("203.0.113.040".into())),
            ("0xc0a80114", Wrong::Place("0xc0a80114".into())),
            ("999.1.1.1", Wrong::Place("999.1.1.1".into())),
            ("x.203.0.113.40", Wrong::Place("x.203.0.113.40".into())),
            ("bücher.example", Wrong::Place("bücher.example".into())),
            ("example.org:0", Wrong::Ports("0".into())),
            ("example.org:99999", Wrong::Ports("99999".into())),
            ("example.org:abc", Wrong::Ports("abc".into())),
        ] {
            assert_eq!(place(typed), Err(why), "{typed:?}");
        }
    }

    #[test]
    fn a_rule_takes_its_port_from_one_place() {
        let r = |to: &str, on: &str| rule(to, on).map(|(p, o)| (p.to_string(), o.to_string()));
        let ok = |a: &str, b: &str| Ok((a.to_string(), b.to_string()));
        assert_eq!(r("", ""), ok("any", "any"));
        assert_eq!(r("", "80，443、22"), ok("any", "22, 80, 443"));
        assert_eq!(r("example.org:8443", ""), ok("example.org", "8443"));
        assert_eq!(r("example.org:8443", "8443"), ok("example.org", "8443"));
        assert_eq!(r("example.org:8443", "443"), Err(Wrong::TwoPorts));
        assert_eq!(r("https://example.org/x", ""), ok("example.org", "443"));
        assert_eq!(
            r("https://example.org/x", "80, 443"),
            ok("example.org", "80, 443")
        );
        assert_eq!(
            r("example.org", "9000-8000"),
            Err(Wrong::Ports("9000-8000".into()))
        );
    }

    #[test]
    fn a_website_is_meant_without_its_www_and_on_every_port() {
        let s = |t: &str| site(t).map(|p| p.to_string());
        assert_eq!(
            s("https://www.bank.example/login"),
            Ok("bank.example".into())
        );
        assert_eq!(s("www.com"), Ok("www.com".into()), "not all of .com");
        assert_eq!(s("203.0.113.40:8443"), Err(Wrong::PortHere(8443)));
        assert_eq!(s("https://a.example:8443/x"), Err(Wrong::PortHere(8443)));
        assert_eq!(s("*"), Err(Wrong::AllowsAll));
        assert_eq!(s("0.0.0.0/0"), Err(Wrong::AllowsAll));
    }

    /// Whatever is typed, reading it never panics, and what is accepted reads back as itself.
    #[test]
    fn what_is_accepted_is_kept_as_it_is() {
        let parts = [
            "",
            "a",
            ".",
            ":",
            "/",
            "*.",
            "example.org",
            "1",
            "203.0.113.1",
            "@",
            "[",
            "::",
            "https://",
            "é",
            "\0",
            "-",
        ];
        for a in parts {
            for b in parts {
                for c in parts {
                    let t = format!("{a}{b}{c}");
                    if let Ok((p, _)) = place(&t) {
                        assert_eq!(p.to_string().parse(), Ok(p), "{t:?}");
                    }
                    let _ = (site(&t), ports(&t), rule(&t, &t));
                }
            }
        }
    }
}
