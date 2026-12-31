// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Answers or refuses the guest's DNS questions.
//!
//! A name that is not allowed, and a name whose addresses are all on the local network, get the
//! same answer as one that does not exist. So a Space can't explore the local network through the
//! Mac's resolver.
//!
//! Where it fits:
//! - Called by `mod.rs` in every turn of the broker. The messages are read and written by
//!   `../dns/mod.rs`.
//! - It fills the maps by which `mod.rs` decides what a connection may reach.

use super::{Broker, SLOW_LOOKUP};
use crate::addresses::local_name;
use crate::counters::whose;
use crate::*;
use smoltcp::socket::udp;
use std::sync::atomic::Ordering;

impl Broker {
    /// Takes every question that has arrived, and answers or refuses each. It waits while a name is
    /// looked up.
    pub(super) fn answer_dns(&mut self) {
        let mut buf = [0u8; 1500];
        while let Ok((n, meta)) = self
            .sockets
            .get_mut::<udp::Socket>(self.dns)
            .recv_slice(&mut buf)
        {
            // A lookup can take seconds, and a change of policy asked for meanwhile has to wait for
            // it. The questions queued behind that lookup are dropped and not answered under the
            // old policy; the guest asks again.
            if self.asked.load(Ordering::SeqCst) > 0 || self.switch.asked() {
                continue;
            }
            let Some(q) = dns::parse(&buf[..n]) else {
                continue;
            };
            let reply = if !self.name_allowed(&q.name)
                || local_name(&q.name)
                || dns::is_address(&q.name)
                || on_list(&self.blocked, &q.name)
            {
                self.counters.refused(&q.name);
                dns::respond(&q, &[], false)
            } else if q.qtype == 1 {
                let asked = std::time::Instant::now();
                let mut ips = self.resolver.resolve_a(&q.name);
                let found = ips.len();
                sealedoff_devlog::took("net", &whose(), asked, SLOW_LOOKUP, || {
                    format!("a name looked up, {found} addresses")
                });
                // Take the addresses of the local network and of the Mac out of the answer. Made-up
                // addresses stay in, and so do the fake ones of a proxy app, which are noted first.
                let near = self.near;
                for ip in ips
                    .iter()
                    .filter(|ip| is_benchmark_range(**ip) && !near(**ip))
                {
                    self.proxy_answers.answered(*ip);
                }
                let proxy = &self.proxy_answers;
                ips.retain(|ip| {
                    proxy.get(ip).is_some()
                        || self.resolver.is_virtual(*ip)
                        || self.pass_made_up && names::VirtualNames::in_range(*ip)
                        || (!is_forbidden(*ip) && !near(*ip))
                });
                // Every address was local: count the name as refused, for the app to show.
                if found > 0 && ips.is_empty() {
                    self.counters.refused(&q.name);
                }
                // Remember which names the addresses were given for.
                if matches!(self.policy, Policy::Allowlist(_)) {
                    for ip in &ips {
                        let names = self.allowed_ips.answered(*ip);
                        // The address is allowed either way; only the first few names for it are
                        // kept.
                        if names.len() < MAX_NAMES_PER_ADDRESS {
                            names.insert(q.name.clone());
                        }
                    }
                }
                if let Some(name) = clean_host_name(&q.name) {
                    // Flows that are open already keep the name they have.
                    for ip in &ips {
                        *self.names_of.answered(*ip) = name.clone();
                    }
                    // The last name asked for is always kept, so that a name that was just looked
                    // up is the one its connection is judged by.
                    for ip in &ips {
                        let names = self.judged_by.answered(*ip);
                        names.retain(|n| *n != name);
                        if names.len() >= MAX_NAMES_PER_ADDRESS {
                            names.remove(0);
                        }
                        names.push(name.clone());
                    }
                }
                self.counters.names.fetch_add(1, Ordering::Relaxed);
                // A name whose addresses were all removed gets NXDOMAIN, as every refused name
                // does. The answer has no SOA record, so resolvers don't remember it.
                dns::respond(&q, &ips, !ips.is_empty())
            } else {
                dns::respond(&q, &[], true) // Only IPv4 is supported, so there is no AAAA answer.
            };
            let _ = self
                .sockets
                .get_mut::<udp::Socket>(self.dns)
                .send_slice(&reply, meta.endpoint);
        }
    }
}
