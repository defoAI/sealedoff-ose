// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests how much memory a running Space gets, and what it is given when it runs short.
//!
//! Where it fits:
//! - The code is in `src/size.rs`, which also has tests of the sizes themselves. The tests report
//!   the memory in place of the Space's agent.

mod common;

use common::*;
use sealedoff_engine::kinds::Kind;
use sealedoff_engine::NextStart;
use std::time::Duration;

/// A little longer than the engine waits after giving more memory before it uses the next report
/// (`SETTLE` in src/size.rs). The tests have to wait for real, because they can't pass a time here.
const SETTLED: Duration = Duration::from_millis(800);

/// A VM is made with room to grow. Its Space gets more by itself when it is short, but never more
/// than was settled before it started.
#[test]
fn a_space_short_of_memory_gets_more_by_itself_and_no_further_than_its_most() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.set_host(mac_of_24());
    m.set_free_memory(|| Some(20 << 30));
    m.create(Kind::Work, None).unwrap();
    m.start("work").unwrap();
    assert_eq!(m.size_of("work").unwrap(), (4, 5 << 10));
    // The agent of an older template reports nothing, so it is told nothing, which it would not
    // understand.
    assert_eq!(m.hold("work"), None);
    m.memory_said("work", 5 << 10, 4 << 10);
    assert_eq!(m.hold("work"), Some(5 << 10));
    std::thread::sleep(SETTLED);
    m.memory_said("work", 5 << 10, 10);
    assert_eq!(m.hold("work"), Some(10 << 10));
    std::thread::sleep(SETTLED);
    m.memory_said("work", 10 << 10, 0);
    assert_eq!(m.hold("work"), Some(10 << 10), "the most is the most");
    assert!(m.size_view("work").unwrap().trouble.is_none(), "handled");
}

/// What *Automatic* learned when the Space ran out is kept, but a Space that forgets teaches it
/// nothing.
#[test]
fn a_space_that_ran_out_starts_with_more_next_time() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.set_host(mac_of_24());
    m.set_free_memory(|| Some(20 << 30));
    m.create(Kind::Work, None).unwrap();
    m.create(Kind::Incognito, None).unwrap();
    for id in ["work", "incognito"] {
        m.start(id).unwrap();
        m.memory_closed(id, "rustc");
        // Running out again and again changes the size only once.
        m.memory_closed(id, "rustc");
    }
    let v = m.size_view("work").unwrap();
    let t = v.trouble.unwrap();
    assert_eq!(
        (t.closed.as_deref(), t.next_mb),
        (Some("rustc"), Some(v.memory_mb))
    );
    assert!(v.waits && v.memory_mb > 5 << 10 && v.memory_mb <= 10 << 10);
    assert!(m.at_next_start("work").1.contains(&NextStart::Size));
    let v = m.size_view("incognito").unwrap();
    assert_eq!((v.memory_mb, v.trouble.unwrap().next_mb), (2 << 10, None));
    let news = m.memory_news(std::time::Instant::now());
    assert_eq!(news, ["incognito", "work"]);
    m.memory_closed("work", "rustc");
    assert!(m.memory_news(std::time::Instant::now()).is_empty());
    let kept = m.size_of("work").unwrap();
    m.lock_all().unwrap();
    drop(m);
    let mut m = manager(dir.path());
    m.set_host(mac_of_24());
    m.set_free_memory(|| Some(20 << 30));
    assert_eq!(m.size_of("work").unwrap(), kept);
    m.start("work").unwrap();
    assert!(m.size_view("work").unwrap().trouble.is_none(), "said once");
}

/// A size that the user chose is kept. It counts at once as far as the VM allows, and the Space
/// gets more only when the user clicks.
#[test]
fn a_chosen_size_is_kept_until_its_owner_gives_more() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.set_host(mac_of_24());
    m.set_free_memory(|| Some(20 << 30));
    m.create(Kind::Work, None).unwrap();
    m.set_memory("work", Some(4 << 10)).unwrap();
    m.set_cpus("work", Some(6)).unwrap();
    m.start("work").unwrap();
    let v = m.size_view("work").unwrap();
    assert_eq!((v.cpus, v.memory_mb, v.waits), (6, 4 << 10, false));
    m.memory_said("work", 4 << 10, 3 << 10);
    std::thread::sleep(SETTLED);
    m.memory_said("work", 4 << 10, 5);
    assert_eq!(m.hold("work"), Some(4 << 10));
    assert_eq!(m.size_view("work").unwrap().trouble.unwrap().closed, None);
    m.give_more_memory("work").unwrap();
    assert_eq!(m.hold("work"), Some(6 << 10), "at once");
    let v = m.size_view("work").unwrap();
    assert!(v.trouble.is_none() && v.memory_chosen && !v.waits);
    // More than the VM was made with: the Space gets as much as is possible now, and the rest when
    // it starts again.
    m.set_memory("work", Some(16 << 10)).unwrap();
    assert_eq!(m.hold("work"), Some(8 << 10));
    assert!(m.size_view("work").unwrap().waits);
    // A smaller size never takes away memory that is in use.
    m.memory_said("work", 8 << 10, 2 << 10);
    m.set_memory("work", Some(2 << 10)).unwrap();
    assert_eq!(m.hold("work"), Some((6 << 10) + (6 << 10) / 4));
    // A size larger than this Mac can give, or none at all, is refused.
    for bad in [20 << 10, 1 << 10, 5000, 0] {
        assert!(m.set_memory("work", Some(bad)).is_err(), "{bad}");
    }
    assert!(m.set_cpus("work", Some(0)).is_err() && m.set_cpus("work", Some(11)).is_err());
    m.set_memory("work", None).unwrap();
    m.set_cpus("work", None).unwrap();
    assert_eq!(m.size_of("work").unwrap(), (4, 5 << 10));
}

/// Returns a Mac with 24 GB of memory.
fn mac_of_24() -> sealedoff_engine::size::Host {
    sealedoff_engine::size::Host {
        memory_mb: 24 << 10,
        cores: 10,
    }
}
