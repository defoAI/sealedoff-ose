// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Names, addresses and other small packets: DNS questions and answers, DHCP, ARP, and frames in a stream.
//!
//! Where it fits: run by scripts/fuzz.sh.

#![no_main]
use libfuzzer_sys::fuzz_target;
use sealedoff_netbroker::{dhcp_answer, dns, filter, frames};

fuzz_target!(|data: &[u8]| {
    if let Some(q) = dns::parse(data) {
        let _ = dns::respond(&q, &[std::net::Ipv4Addr::LOCALHOST], true);
    }
    let _ = dns::answers_a(data, 0x1234);
    let _ = dhcp_answer(data);
    let _ = filter::classify(data);
    let _ = filter::arp_answer(data);
    let mut f = frames::FrameReader::new();
    f.push(data);
    while let Ok(Some(_)) = f.next_frame() {}
});
