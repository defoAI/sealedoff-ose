// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests what happens when text or a file goes from one Space to another.
//!
//! Where it fits:
//! - The code is in `src/crossings.rs`, `src/clipboard.rs` and `src/files.rs`; the decision itself
//!   is the crate `sealedoff_policy`.

mod common;

use common::*;
use sealedoff_engine::kinds::Kind;
use sealedoff_policy::Level;

/// A paste into another Space asks, and what the user answered is in the feed.
#[test]
fn a_paste_across_spaces_is_decided_and_written_to_the_feed() {
    use sealedoff_engine::crossings::Paste;
    use sealedoff_policy::{Endpoint, Kind as Crossing};
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let work = Endpoint::Space(m.create(Kind::Work, None).unwrap().id);
    let personal = Endpoint::Space(m.create(Kind::Personal, None).unwrap().id);
    let money = Endpoint::Space(m.create(Kind::Money, None).unwrap().id);
    let text = || vec!["text/plain;charset=utf-8".to_string()];

    m.clipboard_offer(work.clone(), text());
    let Paste::Ask { seq, .. } = m.paste(&personal).unwrap() else {
        panic!("Work → Personal asks first")
    };
    assert!(m.paste_answer(seq, &personal, true).unwrap());

    m.clipboard_offer(money.clone(), text());
    assert!(matches!(m.paste(&work).unwrap(), Paste::Refused { .. }));

    let feed: Vec<String> = m.activity(0).into_iter().map(|e| e.key).collect();
    assert_eq!(feed, ["feed.paste.askedAllowed", "feed.paste.blocked"]);
    let log = text_of(dir.path(), "activity.jsonl");
    assert!(
        !log.contains("text/plain"),
        "the feed records decisions, never content"
    );

    // An "always allow" is kept across a restart, and turns the question into a yes.
    m.always_allow(Crossing::Paste, work.clone(), personal.clone())
        .unwrap();
    let mut m = manager(dir.path());
    m.clipboard_offer(work, text());
    assert!(matches!(m.paste(&personal).unwrap(), Paste::Deliver { .. }));
}

/// Files between Spaces follow both sides' settings and the rules. The feed says how many there
/// were, never their names.
#[test]
fn a_file_crossing_is_decided_like_a_paste_and_counted_never_named() {
    use sealedoff_engine::files::Sent;
    use sealedoff_policy::{Endpoint, Verdict};
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    m.create(Kind::Personal, None).unwrap();
    let (work, personal) = (
        Endpoint::Space("work".into()),
        Endpoint::Space("personal".into()),
    );
    assert_eq!(m.file_crossing(&work, &personal).verdict, Verdict::Ask);
    assert_eq!(m.file_crossing(&work, &Endpoint::Mac).verdict, Verdict::Ask);
    // Without a question only if both sides allow it, or by an "always allow" in this direction.
    m.set_level("personal", Level::Everyday).unwrap();
    m.set_level("work", Level::Everyday).unwrap();
    assert_eq!(
        m.file_crossing(&work, &personal).verdict,
        Verdict::Allow,
        "both allow: no question"
    );
    m.set_level("work", Level::AskFirst).unwrap();
    m.always_allow_files(work.clone(), personal.clone())
        .unwrap();
    assert_eq!(
        m.file_crossing(&work, &personal).verdict,
        Verdict::Allow,
        "always allow lifts the ask"
    );
    assert_eq!(
        m.file_crossing(&personal, &work).verdict,
        Verdict::Ask,
        "one direction only"
    );
    // The feed has the number and the size.
    m.record_files(Sent::Copied, true, &work, &personal, 3, 4_100_000)
        .unwrap();
    m.record_files(Sent::Moved, false, &work, &Endpoint::Mac, 1, 12)
        .unwrap();
    let feed = m.activity(0);
    assert_eq!(
        feed.iter()
            .map(|e| (e.key.as_str(), e.count, e.bytes))
            .collect::<Vec<_>>(),
        [
            ("feed.files.copiedAsked", Some(3), Some(4_100_000)),
            ("feed.files.moved", Some(1), Some(12)),
        ]
    );
    // With a throwaway on either side, no line is written.
    let t = m.new_throwaway().unwrap();
    m.record_files(
        Sent::Copied,
        true,
        &work,
        &Endpoint::Space(t.id.clone()),
        1,
        1,
    )
    .unwrap();
    assert_eq!(m.activity(0).len(), 2);
}
