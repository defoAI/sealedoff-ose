// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! What a Space's network process asks the engine for, after somebody has taken it over. Whatever it
//! is, it is read as one of three questions or as none, and no address or name comes out that a rule
//! was not asked about.
//!
//! Where it fits: run by scripts/fuzz.sh. `crates/net-keeper/src/keeper_tests.rs` has the attacks that
//! need sockets.

#![no_main]
use libfuzzer_sys::fuzz_target;
use sealedoff_net_keeper::message::{
    answer, read_answer, read_line, Ask, Order, Report, MAX_ADDRESSES, MAX_REPORT,
};
use sealedoff_netbroker::clean_host_name;

fuzz_target!(|data: &[u8]| {
    if let Some((id, Some(ask))) = Ask::read(data) {
        // What was read is what the honest program would have sent for it.
        assert_eq!(Ask::read(&ask.bytes(id)), Some((id, Some(ask.clone()))));
        if let Ask::Name(n) = &ask {
            assert_eq!(clean_host_name(n).as_deref(), Some(n.as_str()));
        }
    }
    if let Some((id, ips)) = read_answer(data) {
        let sent = answer(id, &ips);
        assert!(sent.len() <= 4 + 4 * MAX_ADDRESSES);
    }
    // Lines follow one another until one is too long or cut off.
    let mut from = data;
    while let Ok(r) = read_line::<Report>(&mut from, MAX_REPORT) {
        let _ = r;
    }
    let mut from = data;
    while let Ok(o) = read_line::<Order>(&mut from, 4096) {
        // Rules that can be read can be judged by.
        if let Some(rules) = o.and_then(|o| o.rules) {
            let _ = (rules.may_look_up("a.example"), rules.check());
        }
    }
});
