// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests the Spaces that are set to keep running: which may be, and when they are started again.
//!
//! Where it fits:
//! - The code is in `src/keeprunning.rs`. The app looks after these Spaces from time to time, which
//!   the tests do themselves.

mod common;

use common::*;
use sealedoff_engine::keeprunning::{NotAllowed, RESTARTS, WINDOW};
use sealedoff_engine::kinds::Kind;
use sealedoff_engine::*;
use sealedoff_hypervisor::fake::FakeHypervisor;
use sealedoff_policy::{Level, Unlock};
use std::time::{Duration, Instant};

#[test]
fn only_a_space_that_opens_with_sealedoff_and_keeps_its_files_keeps_running() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager_on(dir.path(), FakeHypervisor::default());
    m.create(Kind::Work, None).unwrap();
    m.create(Kind::Money, None).unwrap();
    m.create(Kind::Incognito, None).unwrap();

    // Work may; Money asks before it opens and Incognito forgets, so they may not, and the refusal
    // says why.
    assert_eq!(m.may_keep_running("work").unwrap(), None);
    assert_eq!(
        m.may_keep_running("money").unwrap(),
        Some(NotAllowed::Asks),
        "Locked down asks"
    );
    assert_eq!(
        m.may_keep_running("incognito").unwrap(),
        Some(NotAllowed::Forgets)
    );
    assert!(matches!(
        m.set_keep_running("money", true),
        Err(EngineError::CannotKeepRunning(_, NotAllowed::Asks))
    ));
    assert!(matches!(
        m.set_keep_running("incognito", true),
        Err(EngineError::CannotKeepRunning(_, NotAllowed::Forgets))
    ));

    // Turned on for Work, it is on the list and noted in the log.
    m.set_keep_running("work", true).unwrap();
    assert!(m.keeps_running("work"));
    assert_eq!(m.kept_ids(), vec!["work".to_string()]);
    assert_eq!(
        m.kept_waiting(),
        vec!["work".to_string()],
        "not started yet"
    );
    assert_eq!(lines(&m, "feed.keep.on"), 1);
    // Choosing it a second time changes nothing and writes no line.
    m.set_keep_running("work", true).unwrap();
    assert_eq!(lines(&m, "feed.keep.on"), 1);
}

/// Settings that make a Space ask or forget also turn off "Keep running", for good.
#[test]
fn a_space_that_starts_to_ask_or_to_forget_stops_keeping_running() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager_on(dir.path(), FakeHypervisor::default());
    m.create(Kind::Work, None).unwrap();

    m.set_keep_running("work", true).unwrap();
    m.set_opens("work", Unlock::TouchIdEveryOpen).unwrap();
    assert!(
        !m.space("work").unwrap().keep_running,
        "the switch goes off"
    );
    // Set back to opening with SealedOff, the Space does not keep running again by itself.
    m.set_opens("work", Unlock::WithSealedOff).unwrap();
    assert!(!m.keeps_running("work"));

    m.set_keep_running("work", true).unwrap();
    m.set_forgets("work", true).unwrap();
    assert!(!m.space("work").unwrap().keep_running);
    m.set_forgets("work", false).unwrap();

    // A level whose Spaces ask before they open, while the user made no choice by hand.
    let dir2 = tempfile::tempdir().unwrap();
    let mut m2 = manager_on(dir2.path(), FakeHypervisor::default());
    m2.create(Kind::Personal, None).unwrap();
    m2.set_keep_running("personal", true).unwrap();
    m2.set_level("personal", Level::LockedDown).unwrap();
    assert!(!m2.space("personal").unwrap().keep_running);
    assert_eq!(lines(&m2, "feed.keep.off"), 1);
}

/// A crashed Space is started again, but not without end.
#[test]
fn a_space_that_keeps_running_is_started_again_when_it_ends_then_left_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let hv = FakeHypervisor::default();
    let ended = hv.ended.clone();
    let mut m = manager_on(dir.path(), hv);
    m.create(Kind::Work, None).unwrap();
    m.create(Kind::Personal, None).unwrap();
    m.set_keep_running("work", true).unwrap();
    m.start("work").unwrap();
    m.start("personal").unwrap();
    assert!(m.any_kept_running());
    let t0 = Instant::now();
    assert!(m.tend_kept(t0).is_empty(), "nothing ended");

    // Both Spaces crash, and only the one that is set to keep running is started again.
    ended
        .lock()
        .unwrap()
        .extend(["work".to_string(), "personal".to_string()]);
    let done = m.tend_kept(t0);
    assert_eq!(done.restarted, vec!["work".to_string()]);
    assert!(m.is_running("work"));
    assert!(
        m.is_running("personal"),
        "a Space that doesn't keep running is left as it is"
    );
    assert_eq!(lines(&m, "feed.open.endedByItself"), 1);
    assert_eq!(lines(&m, "feed.open.restartedByItself"), 1);

    // The Space keeps ending. It is started again `RESTARTS` times within the window, and then left
    // stopped.
    for i in 1..RESTARTS {
        assert_eq!(
            m.tend_kept(t0 + Duration::from_secs(i as u64))
                .restarted
                .len(),
            1
        );
    }
    let done = m.tend_kept(t0 + Duration::from_secs(60));
    assert_eq!(done.left_stopped, vec!["work".to_string()]);
    assert!(!m.is_running("work"));
    assert!(m.left_stopped("work"));
    assert!(
        m.kept_waiting().is_empty(),
        "left stopped is not waiting to start"
    );
    assert_eq!(lines(&m, "feed.open.leftStopped"), 1);
    assert!(m.tend_kept(t0 + Duration::from_secs(61)).is_empty());

    // Once the user starts it, it is looked after again, and its restarts are counted anew.
    ended.lock().unwrap().clear();
    m.start("work").unwrap();
    assert!(!m.left_stopped("work"));
    ended.lock().unwrap().push("work".into());
    let soon_after = t0 + Duration::from_secs(62);
    assert!(soon_after < t0 + WINDOW);
    for _ in 0..RESTARTS {
        assert_eq!(m.tend_kept(soon_after).restarted, vec!["work".to_string()]);
    }
    assert_eq!(
        m.tend_kept(soon_after).left_stopped,
        vec!["work".to_string()]
    );
}

#[test]
fn keep_running_is_kept_by_the_engine_and_off_among_the_safest_settings() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut m = manager_on(dir.path(), FakeHypervisor::default());
        m.create(Kind::Work, None).unwrap();
        m.set_keep_running("work", true).unwrap();
    }
    let m = manager_on(dir.path(), FakeHypervisor::default());
    assert!(m.keeps_running("work"));
    assert_eq!(m.kept_waiting(), vec!["work".to_string()]);

    let mut r = m.space("work").unwrap().clone();
    r.make_safest();
    assert!(
        !r.keep_running,
        "safest settings never keep a Space running"
    );
}
