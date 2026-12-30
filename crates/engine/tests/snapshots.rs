// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests snapshots: when they are taken, and that restoring one loses nothing.
//!
//! Where it fits:
//! - The code is in `src/snapshots.rs`, which has its own tests of which snapshots are kept.

mod common;

use common::*;
use sealedoff_engine::kinds::Kind;
use sealedoff_engine::testkit::{change_disk, content};
use sealedoff_engine::*;

#[test]
fn a_space_is_snapshotted_when_it_locks_and_restores_without_losing_the_present() {
    use sealedoff_engine::snapshots::{Kept, Reason, Retention};
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    let top = dir.path().join("volumes/work.top");
    assert!(m.snapshots("work").is_empty(), "nothing before it ever ran");
    m.lock("work").unwrap();
    assert!(
        m.snapshots("work").is_empty(),
        "locking a Space that is not running takes none"
    );
    m.start("work").unwrap();
    m.lock("work").unwrap();
    let s = m.snapshots("work");
    assert_eq!(s.len(), 1);
    assert_eq!(
        (s[0].snapshot.reason, s[0].kept),
        (Reason::Lock, Kept::Hours)
    );
    // What the home holds now, to recognise it later.
    let then = content(&top);
    // The home changes, as a running Space would change it, and then a snapshot is asked for.
    change_disk(&top);
    let changed = content(&top);
    assert_ne!(changed, then);
    let manual = m.take_snapshot("work", Reason::Manual).unwrap();
    assert_eq!(m.snapshots("work").len(), 2);
    assert!(matches!(
        m.take_snapshot("nope", Reason::Manual),
        Err(EngineError::NoSuchSpace(_))
    ));
    // Restore the first snapshot: the present home becomes a snapshot first, and the old bytes are
    // back.
    let first = s[0].snapshot.name.clone();
    let before = m.restore_snapshot("work", &first).unwrap();
    assert_eq!(before.reason, Reason::BeforeRestore);
    assert_eq!(before.restored_to, Some(s[0].snapshot.at));
    assert_eq!(content(&top), then, "the home is as it was");
    assert_eq!(m.snapshots("work").len(), 3, "nothing was lost");
    // This can be undone, because the snapshot from before holds the changed home.
    m.restore_snapshot("work", &before.name).unwrap();
    assert_eq!(content(&top), changed);
    // Pinned snapshots stay, whatever the retention says, and a running Space can't be restored.
    m.pin_snapshot("work", &manual.name, true).unwrap();
    m.set_retention(
        "work",
        Retention {
            hours: 1,
            days: 0,
            weeks: 0,
        },
    )
    .unwrap();
    assert!(m
        .snapshots("work")
        .iter()
        .any(|x| x.snapshot.name == manual.name && x.kept == Kept::Pinned));
    m.start("work").unwrap();
    assert!(matches!(
        m.restore_snapshot("work", &manual.name),
        Err(EngineError::Running(_))
    ));
    m.lock("work").unwrap();
    // Deleting the Space deletes its snapshots.
    m.delete("work").unwrap();
    assert!(!dir.path().join("snapshots/work").exists());
}

#[test]
fn a_throwaway_space_keeps_no_snapshots() {
    use sealedoff_engine::snapshots::Reason;
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Incognito, None).unwrap();
    m.start("incognito").unwrap();
    m.lock("incognito").unwrap();
    assert!(m.snapshots("incognito").is_empty());
    assert!(matches!(
        m.take_snapshot("incognito", Reason::Manual),
        Err(EngineError::Throwaway(_))
    ));
}
