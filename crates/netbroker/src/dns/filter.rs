// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Looks names up through a filtering DNS server (Pi-hole), which stops the names on its lists.
//!
//! The user can let single names through, or pause the filter for a while. If the filter does not
//! answer, no name gets an address: a filter that has failed must never mean unfiltered.
//!
//! Where it fits:
//! - The agent uses it in a Pi-hole appliance (`crates/guest-agent/src/pihole.rs`), as the broker's
//!   [`Resolver`].

use super::{ask_a, Resolver};
use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How many stopped names a filter remembers. They are kept in memory only.
pub const RECENT_STOPPED: usize = 32;

/// The settings of a [`FilterResolver`] and what it has stopped, shared with the code that shows
/// them.
#[derive(Default)]
pub struct Filter {
    /// Names the user let through, with their subdomains.
    allowed: Mutex<Vec<String>>,
    /// When the pause ends, if there is one.
    paused_until: Mutex<Option<Instant>>,
    /// How many lookups were stopped.
    stopped: AtomicU64,
    /// The different names stopped last, newest at the end.
    recent: Mutex<VecDeque<String>>,
}

impl Filter {
    /// Sets the names that are let through, with their subdomains, although one of the server's
    /// lists has them.
    pub fn allow(&self, names: Vec<String>) {
        let mut recent = self.recent.lock().unwrap();
        recent.retain(|n| !crate::on_list(&names, n));
        *self.allowed.lock().unwrap() = names;
    }

    /// Lets every name through for `time`; zero ends the pause.
    pub fn pause(&self, time: Duration) {
        *self.paused_until.lock().unwrap() = (!time.is_zero()).then(|| Instant::now() + time);
    }

    /// Returns how much longer every name is let through; zero when there is no pause.
    pub fn paused(&self) -> Duration {
        self.paused_until
            .lock()
            .unwrap()
            .map(|t| t.saturating_duration_since(Instant::now()))
            .unwrap_or_default()
    }

    /// Returns how many lookups were stopped so far, and the last different names, newest at the
    /// end.
    pub fn stopped(&self) -> (u64, Vec<String>) {
        (
            self.stopped.load(Ordering::Relaxed),
            self.recent.lock().unwrap().iter().cloned().collect(),
        )
    }

    /// Counts a stopped lookup, and puts its name at the end of the list.
    fn note(&self, name: &str) {
        self.stopped.fetch_add(1, Ordering::Relaxed);
        let mut r = self.recent.lock().unwrap();
        r.retain(|n| n != name);
        if r.len() >= RECENT_STOPPED {
            r.pop_front();
        }
        r.push_back(name.to_string());
    }
}

/// Sends every name to the filtering server, which answers 0.0.0.0 for a name on its lists; the
/// guest is then told that the name does not exist.
pub struct FilterResolver {
    /// The address of the filtering server.
    pub server: SocketAddrV4,
    /// Asked instead for a name the user let through, and for every name during a pause.
    pub direct: Box<dyn Resolver>,
    /// What the user has set, and what was stopped.
    pub filter: Arc<Filter>,
}

impl Resolver for FilterResolver {
    fn resolve_a(&self, name: &str) -> Vec<Ipv4Addr> {
        if !self.filter.paused().is_zero()
            || crate::on_list(&self.filter.allowed.lock().unwrap(), name)
        {
            return self.direct.resolve_a(name);
        }
        let ips = ask_a(&[self.server], name).unwrap_or_default();
        if ips.iter().any(|ip| ip.is_unspecified()) {
            self.filter.note(name);
            return Vec::new();
        }
        ips
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dns::{parse, respond};

    /// A name that the filter stops gets no address and is remembered. An allowed name, and any
    /// name during a pause, goes around the filter. A filter that does not answer lets nothing
    /// through.
    #[test]
    fn a_filter_stops_names_and_fails_closed() {
        struct Direct;
        impl Resolver for Direct {
            fn resolve_a(&self, _: &str) -> Vec<Ipv4Addr> {
                vec![Ipv4Addr::new(198, 51, 100, 9)]
            }
        }
        let srv = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let std::net::SocketAddr::V4(server) = srv.local_addr().unwrap() else {
            unreachable!()
        };
        std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            while let Ok((n, from)) = srv.recv_from(&mut buf) {
                let q = parse(&buf[..n]).unwrap();
                if q.name == "silent.example" {
                    continue;
                }
                let ip = if q.name.ends_with("ads.example") {
                    Ipv4Addr::UNSPECIFIED
                } else {
                    Ipv4Addr::new(198, 51, 100, 1)
                };
                let _ = srv.send_to(&respond(&q, &[ip], true), from);
            }
        });
        let filter = Arc::new(Filter::default());
        let r = FilterResolver {
            server,
            direct: Box::new(Direct),
            filter: filter.clone(),
        };
        let filtered = vec![Ipv4Addr::new(198, 51, 100, 1)];
        let direct = vec![Ipv4Addr::new(198, 51, 100, 9)];
        assert_eq!(r.resolve_a("news.example"), filtered);
        assert!(r.resolve_a("ads.example").is_empty());
        assert!(r.resolve_a("x.ads.example").is_empty());
        assert!(r.resolve_a("ads.example").is_empty());
        let names = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            filter.stopped(),
            (3, names(&["x.ads.example", "ads.example"]))
        );
        assert!(r.resolve_a("silent.example").is_empty(), "fails closed");

        filter.allow(names(&["x.ads.example"]));
        assert_eq!(r.resolve_a("x.ads.example"), direct);
        assert!(
            r.resolve_a("ads.example").is_empty(),
            "only what was let through"
        );
        assert_eq!(filter.stopped().1, names(&["ads.example"]));

        filter.pause(Duration::from_secs(60));
        assert_eq!(r.resolve_a("ads.example"), direct);
        filter.pause(Duration::ZERO);
        assert!(r.resolve_a("ads.example").is_empty());
    }
}
