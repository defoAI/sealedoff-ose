// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Names, addresses and other small packets: DNS questions and answers, DHCP, ARP, frames in a stream, and a line of a
//! firewall.
//!
//! Where it fits: run by scripts/fuzz.sh.

#![no_main]
use libfuzzer_sys::fuzz_target;
use sealedoff_firewall::{Place, Ports};
use sealedoff_netbroker::{dhcp_answer, dns, filter, frames, seen};

fuzz_target!(|data: &[u8]| {
    if let Some(q) = dns::parse(data) {
        let _ = dns::respond(&q, &[std::net::Ipv4Addr::LOCALHOST], true);
    }
    let _ = dns::answers_a(data, 0x1234);
    let _ = dhcp_answer(data);
    let _ = filter::classify(data);
    let _ = filter::arp_answer(data);
    let _ = seen(data);
    // What is read as a place or as ports is written as something that means the same.
    if let Ok(text) = std::str::from_utf8(data) {
        if let Ok(p) = text.parse::<Place>() {
            assert_eq!(p.to_string().parse(), Ok(p));
        }
        if let Ok(p) = text.parse::<Ports>() {
            assert_eq!(p.to_string().parse(), Ok(p));
        }
    }
    let mut f = frames::FrameReader::new();
    f.push(data);
    while let Ok(Some(_)) = f.next_frame() {}
});
