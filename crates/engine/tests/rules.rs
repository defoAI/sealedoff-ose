// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests the "always allow" rules: how they are given, taken back, and ended by a setting or with
//! their Space.
//!
//! Where it fits:
//! - The code is in `src/rules.rs`; the end of rules with a setting is also tested in
//!   `src/protection.rs`.

mod common;

use common::*;
use sealedoff_engine::crossings::Paste;
use sealedoff_engine::kinds::Kind;
use sealedoff_policy::{Endpoint, Kind as Crossing};

const TEXT: &str = "text/plain;charset=utf-8";

fn space(id: &str) -> Endpoint {
    Endpoint::Space(id.into())
}

/// With the rule a paste goes through without a question. Without it, it asks again.
#[test]
fn an_always_allow_can_be_taken_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    m.create(Kind::Personal, None).unwrap();
    let (w, p) = (space("work"), space("personal"));
    m.always_allow(Crossing::Paste, w.clone(), p.clone())
        .unwrap();
    assert_eq!(
        m.always_rules(),
        vec![(Crossing::Paste, w.clone(), p.clone())]
    );
    m.clipboard_offer(w.clone(), vec![TEXT.into()]);
    assert!(matches!(m.paste(&p).unwrap(), Paste::Deliver { .. }));
    m.remove_always_allow(Crossing::Paste, w.clone(), p.clone())
        .unwrap();
    assert!(m.always_rules().is_empty());
    m.clipboard_offer(w.clone(), vec![TEXT.into()]);
    assert!(
        matches!(m.paste(&p).unwrap(), Paste::Ask { .. }),
        "it asks again"
    );
    // It stays taken back after a restart, and the log has a line about it.
    drop(m);
    let m = manager(dir.path());
    assert!(m.always_rules().is_empty());
    assert!(m
        .audit()
        .entries
        .iter()
        .any(|e| e.entry.key == "feed.rules.removed.paste"));
}

/// A rule is deleted with its Space, so a new Space of the same name asks again. A rule that names
/// a Space which does not exist is dropped when the records are read.
#[test]
fn a_deleted_spaces_rules_never_reach_a_new_one_of_its_name() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    m.create(Kind::Personal, None).unwrap();
    let (w, p) = (space("work"), space("personal"));
    m.always_allow(Crossing::Paste, w.clone(), p.clone())
        .unwrap();
    m.always_allow(Crossing::File, w.clone(), Endpoint::Mac)
        .unwrap();
    m.always_allow(Crossing::File, p.clone(), w.clone())
        .unwrap();
    m.always_allow(Crossing::File, p.clone(), Endpoint::Mac)
        .unwrap();
    m.delete("work").unwrap();
    let left = vec![(Crossing::File, p.clone(), Endpoint::Mac)];
    assert_eq!(m.always_rules(), left);
    assert_eq!(m.create(Kind::Work, None).unwrap().id, "work");
    m.clipboard_offer(w.clone(), vec![TEXT.into()]);
    assert!(matches!(m.paste(&p).unwrap(), Paste::Ask { .. }));

    // A rule left behind by a Space that is gone, as in an older record.
    m.always_allow(Crossing::File, space("old"), Endpoint::Mac)
        .unwrap();
    drop(m);
    assert_eq!(manager(dir.path()).always_rules(), left);
}

/// Choosing *Ask me* ends what was always allowed out of the Space, but only for that kind of
/// crossing.
#[test]
fn ask_me_brings_the_question_back() {
    use sealedoff_engine::Protect;
    use sealedoff_policy::Verdict;
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    m.create(Kind::Personal, None).unwrap();
    let (w, p) = (space("work"), space("personal"));
    // Two rules out of Work, and two into it.
    for kind in [Crossing::Paste, Crossing::File] {
        m.always_allow(kind, w.clone(), Endpoint::Mac).unwrap();
        m.always_allow(kind, p.clone(), w.clone()).unwrap();
    }
    m.set_protection("work", Protect::CopyOut(Verdict::Allow))
        .unwrap();
    assert_eq!(m.always_rules().len(), 4, "Allow ends none");
    // Asking about copies ends only the rule for pastes out of Work.
    m.set_protection("work", Protect::CopyOut(Verdict::Ask))
        .unwrap();
    assert!(!m.always_allowed(Crossing::Paste, &w, &Endpoint::Mac));
    assert!(m.always_allowed(Crossing::File, &w, &Endpoint::Mac));
    // Blocking files ends the rule for files out of Work.
    m.set_protection("work", Protect::Files(Verdict::Block))
        .unwrap();
    assert_eq!(
        m.always_rules(),
        vec![
            (Crossing::Paste, p.clone(), w.clone()),
            (Crossing::File, p.clone(), w.clone())
        ],
        "what comes in is the other Space's to say"
    );
    m.set_level("personal", sealedoff_policy::Level::LockedDown)
        .unwrap();
    assert!(
        m.always_rules().is_empty(),
        "a level that asks does the same"
    );
    // They stay ended after a restart, and the log says so.
    drop(m);
    let m = manager(dir.path());
    assert!(m.always_rules().is_empty(), "kept so");
    let seen = m.audit().entries;
    for k in ["feed.rules.ended.paste", "feed.rules.ended.file"] {
        assert!(seen.iter().any(|e| e.entry.key == k), "{k}");
    }
}

/// The grid on Advanced › Rules shows what a paste between any two would get.
#[test]
fn the_grid_follows_the_levels_and_what_is_always_allowed() {
    use sealedoff_policy::Verdict;
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    m.create(Kind::Money, None).unwrap();
    let ends = [space("work"), space("money"), Endpoint::Mac];
    let at = |g: &[(Endpoint, Endpoint, Verdict)], f: &Endpoint, t: &Endpoint| {
        g.iter().find(|(a, b, _)| a == f && b == t).unwrap().2
    };
    let g = m.crossing_grid(Crossing::Paste, &ends);
    assert_eq!(g.len(), 9);
    assert_eq!(at(&g, &space("work"), &space("work")), Verdict::Allow);
    assert_eq!(
        at(&g, &space("work"), &Endpoint::Mac),
        Verdict::Ask,
        "Ask first"
    );
    assert_eq!(
        at(&g, &space("money"), &space("work")),
        Verdict::Block,
        "Locked down"
    );
    // A rule turns a question into a yes, but not a block.
    m.always_allow(Crossing::Paste, space("work"), Endpoint::Mac)
        .unwrap();
    m.always_allow(Crossing::Paste, space("money"), space("work"))
        .unwrap();
    let g = m.crossing_grid(Crossing::Paste, &ends);
    assert_eq!(at(&g, &space("work"), &Endpoint::Mac), Verdict::Allow);
    assert_eq!(
        at(&g, &space("money"), &space("work")),
        Verdict::Block,
        "never lifts a block"
    );
}
