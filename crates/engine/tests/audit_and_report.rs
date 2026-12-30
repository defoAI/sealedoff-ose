// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests the Audit log, the report on Engine & keys, and what happens to records that can't be
//! read.
//!
//! Every line of the Audit log is sealed onto the line before it, and a sealed record, the head,
//! holds the last seal and the count. So a line that was changed, removed or added shows. The tests
//! change the files as somebody else could, or stop between two writes as a power cut would.
//!
//! Where it fits:
//! - The code is in `src/audit.rs`, `src/report.rs`, `src/sealed.rs` and `src/load.rs`.

mod common;

use common::*;
use sealedoff_engine::audit::{LogState, Seal};
use sealedoff_engine::crossings::Paste;
use sealedoff_engine::devkeys::DevKeyStore;
use sealedoff_engine::kinds::Kind;
use sealedoff_engine::*;
use sealedoff_hypervisor::KeyStore;
use sealedoff_policy::{Endpoint, Kind as Crossing};
use std::path::Path;

/// The type of plain text on the clipboard.
const TEXT: &str = "text/plain;charset=utf-8";

/// Pastes from `from` into `to`, and says yes if that is asked.
fn paste(m: &mut SpaceManager, from: &Endpoint, to: &Endpoint) {
    m.clipboard_offer(from.clone(), vec![TEXT.into()]);
    if let Paste::Ask { seq, .. } = m.paste(to).unwrap() {
        m.paste_answer(seq, to, true).unwrap();
    }
}

fn space(id: &str) -> Endpoint {
    Endpoint::Space(id.into())
}

fn raw_lines(dir: &Path) -> Vec<String> {
    text_of(dir, "activity.jsonl")
        .lines()
        .map(String::from)
        .collect()
}

fn write_lines(dir: &Path, l: &[String]) {
    std::fs::write(dir.join("activity.jsonl"), l.join("\n") + "\n").unwrap();
}

#[test]
fn every_line_is_sealed_onto_the_one_before() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    m.create(Kind::Personal, None).unwrap();
    m.create(Kind::Money, None).unwrap();
    for _ in 0..3 {
        paste(&mut m, &space("work"), &space("personal"));
    }
    paste(&mut m, &space("money"), &space("work"));
    let log = m.audit();
    assert_eq!(log.check.state, LogState::Sealed, "{:?}", log.check);
    assert_eq!((log.check.total, log.check.sealed), (4, 4));
    assert!(log.entries.iter().all(|e| e.seal == Seal::Sealed));
    assert_eq!(log.entries[3].kind, "crossing");
    assert_eq!(log.keep_days, 30);
    // After a restart it still holds, because the head is a sealed record.
    drop(m);
    let m = manager(dir.path());
    assert_eq!(m.audit().check.state, LogState::Sealed);
}

/// Changes the log's file in each of these ways, and puts it back after each.
#[test]
fn a_line_changed_removed_added_or_cut_off_shows() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    m.create(Kind::Personal, None).unwrap();
    for _ in 0..4 {
        paste(&mut m, &space("work"), &space("personal"));
    }
    let good = raw_lines(dir.path());
    assert_eq!(good.len(), 4);

    // Change a line: the second one now says that the paste was refused.
    let mut l = good.clone();
    l[1] = l[1].replace("feed.paste.askedAllowed", "feed.paste.askedRefused");
    write_lines(dir.path(), &l);
    let a = m.audit();
    assert_eq!(a.check.state, LogState::Broken);
    assert_eq!(a.check.sealed, 1);
    assert_eq!(a.check.broken, 3, "the changed line and every one after");
    assert!(a.check.broken_at.is_some());

    // Remove a line from the middle.
    let mut l = good.clone();
    l.remove(2);
    write_lines(dir.path(), &l);
    assert_eq!(m.audit().check.state, LogState::Broken);

    // Add a line that somebody wrote, without a seal or with a made-up one.
    let mut l = good.clone();
    l.push(r#"{"at":1,"key":"feed.paste.allowed","from":"Mac","to":"Mac"}"#.into());
    write_lines(dir.path(), &l);
    assert_eq!(m.audit().check.state, LogState::Broken);

    // Cut off the end. Every line that is left holds, but the head counts more.
    write_lines(dir.path(), &good[..3]);
    let a = m.audit();
    assert_eq!(a.check.state, LogState::Broken);
    assert!(a.check.missing_end && a.check.broken == 0);

    // Put back as it was, the log is whole again.
    write_lines(dir.path(), &good);
    assert_eq!(m.audit().check.state, LogState::Sealed);
}

/// If SealedOff stops between a line and the head that counts it, nobody tampered with the log, and
/// it goes on. This is allowed for one line only, which must have the engine's seal for that place.
#[test]
fn a_line_whose_head_was_never_written_is_taken_and_nothing_else_is() {
    let dir = tempfile::tempdir().unwrap();
    let at = |name: &str| dir.path().join(name);
    let head = || ["audit.json", "state.root"].map(|f| (f, std::fs::read(at(f)).unwrap()));
    let put = |kept: &[(&str, Vec<u8>)]| {
        for (f, b) in kept {
            std::fs::write(at(f), b).unwrap();
        }
    };
    let saved = |m: &SpaceManager| m.note_audit_saved().unwrap();
    let m = manager(dir.path());
    saved(&m);
    saved(&m);
    let two = head();
    saved(&m);
    let three = raw_lines(dir.path());
    saved(&m);
    let four = raw_lines(dir.path());
    drop(m);

    // Two lines that the head does not count can't come from the engine, which never leaves more
    // than one.
    put(&two);
    let m = manager(dir.path());
    let check = m.audit().check;
    assert_eq!((check.state, check.missing_end), (LogState::Broken, true));
    drop(m);

    // One more line, but changed or not made by the engine.
    for bad in [
        three[2].replace("feed.audit.saved", "feed.audit.keep.7"),
        r#"{"at":1,"key":"feed.paste.allowed","from":"Mac","to":"Mac"}"#.into(),
        four[3].clone(),
    ] {
        let mut l = three.clone();
        l[2] = bad;
        write_lines(dir.path(), &l);
        put(&two);
        let m = manager(dir.path());
        assert_eq!(m.audit().check.state, LogState::Broken, "{}", l[2]);
        saved(&m);
        assert_eq!(
            m.audit().check.state,
            LogState::Broken,
            "still, after a write"
        );
    }

    // The one line that the engine sealed is accepted, and the next write counts it.
    write_lines(dir.path(), &three);
    put(&two);
    let m = manager(dir.path());
    let check = m.audit().check;
    assert_eq!(
        (check.state, check.sealed),
        (LogState::Sealed, 3),
        "{check:?}"
    );
    saved(&m);
    drop(m);
    let m = manager(dir.path());
    let check = m.audit().check;
    assert_eq!(
        (check.state, check.sealed),
        (LogState::Sealed, 4),
        "{check:?}"
    );
    // Once it is counted, it is missed like any other line.
    write_lines(dir.path(), &three);
    assert!(m.audit().check.missing_end);
}

/// The known limit L-01: somebody who puts back older copies of all three files removes the newest
/// lines, and the log still reads as whole, because nothing outside the disk says there was more.
#[test]
fn three_files_from_before_take_back_the_newest_lines_unseen() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    m.create(Kind::Personal, None).unwrap();
    paste(&mut m, &space("work"), &space("personal"));
    let files = ["state.root", "audit.json", "activity.jsonl"];
    let copy = files.map(|f| std::fs::read(dir.path().join(f)).unwrap());
    let before = m.audit().check.sealed;
    paste(&mut m, &space("personal"), &space("work"));
    assert!(m.audit().check.sealed > before);
    drop(m);
    for (f, bytes) in files.iter().zip(&copy) {
        std::fs::write(dir.path().join(f), bytes).unwrap();
    }
    let mut m = manager(dir.path());
    let check = m.audit().check;
    assert_eq!((check.state, check.sealed), (LogState::Sealed, before));
    assert!(
        m.take_distrusted().is_empty(),
        "and no other record shows it"
    );
}

/// Old lines are dropped by putting a new log in the place of the old one. A stop at any moment of
/// that is not taken for tampering, but the old log put back afterwards is.
#[test]
fn a_stop_while_old_lines_are_dropped_does_not_break_the_log() {
    let dir = tempfile::tempdir().unwrap();
    let write_head = |head: &serde_json::Value| {
        let key = DevKeyStore::open(dir.path()).unwrap().integrity_key();
        let root = sealed::StateRoot::open(dir.path(), key.ok().map(|k| *k));
        root.write("audit.json", &serde_json::to_vec(head).unwrap())
            .unwrap();
    };
    let m = manager(dir.path());
    for _ in 0..3 {
        m.note_audit_saved().unwrap();
    }
    drop(m);
    let old = raw_lines(dir.path());
    let whole: serde_json::Value =
        serde_json::from_str(&text_of(dir.path(), "audit.json")).unwrap();
    assert_eq!(whole["count"], 3);
    assert!(
        whole.get("pruned").is_none(),
        "as an older version wrote it"
    );
    let mut both = whole.clone();
    both["pruned"] = serde_json::json!({ "count": 0, "last": "" });

    // Stopped before the new log was in place, and after; each time the log is read and then
    // written to.
    for (log, sealed) in [(&old[..], 3), (&[][..], 0)] {
        std::fs::write(dir.path().join("activity.jsonl"), log.join("\n") + "\n").unwrap();
        write_head(&both);
        let m = manager(dir.path());
        let check = m.audit().check;
        assert_eq!((check.state, check.sealed), (LogState::Sealed, sealed));
        m.note_audit_saved().unwrap();
        let check = m.audit().check;
        assert_eq!((check.state, check.sealed), (LogState::Sealed, sealed + 1));
    }

    // When it is finished, only the new log counts.
    write_lines(dir.path(), &old);
    let m = manager(dir.path());
    assert_eq!(m.audit().check.state, LogState::Broken);
}

/// Half a line that a power cut left at the end is dropped. If the line was counted, somebody
/// shortened it: it is missed, and the file stays as it was found.
#[test]
fn half_a_line_at_the_end_is_taken_away_unless_it_was_counted() {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("activity.jsonl");
    let m = manager(dir.path());
    m.note_audit_saved().unwrap();
    m.note_audit_saved().unwrap();
    let whole = std::fs::read(&log).unwrap();
    for half in [&b"{\"at\":17"[..], &[0, 0, 0, 0xff]] {
        std::fs::write(&log, [&whole[..], half].concat()).unwrap();
        let check = m.audit().check;
        assert_eq!((check.state, check.total), (LogState::Sealed, 2));
    }
    m.note_audit_saved().unwrap();
    let check = m.audit().check;
    assert_eq!((check.state, check.sealed), (LogState::Sealed, 3));
    let grown = std::fs::read(&log).unwrap();
    assert!(grown.starts_with(&whole) && raw_lines(dir.path()).len() == 3);

    // A line that lacks only its line break is a line like any other.
    std::fs::write(&log, &grown[..grown.len() - 1]).unwrap();
    m.note_audit_saved().unwrap();
    let check = m.audit().check;
    assert_eq!((check.state, check.sealed), (LogState::Sealed, 4));

    // The last line, which is counted, is cut in half.
    let all = std::fs::read(&log).unwrap();
    let cut = &all[..all.len() - 40];
    std::fs::write(&log, cut).unwrap();
    let check = m.audit().check;
    assert_eq!((check.state, check.missing_end), (LogState::Broken, true));
    m.note_audit_saved().unwrap();
    assert_eq!(m.audit().check.state, LogState::Broken, "after a write too");
    assert!(std::fs::read(&log).unwrap().starts_with(cut));
}

/// From the day a line is too old it is no longer shown, and the next write drops it.
#[test]
fn a_line_past_its_days_is_not_shown_and_goes_with_the_next_write() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.note_audit_saved().unwrap();
    m.skew_audit_clock(31 * 86_400);
    assert!(m.audit().entries.is_empty());
    assert_eq!(raw_lines(dir.path()).len(), 1, "looking writes nothing");
    m.note_audit_saved().unwrap();
    assert_eq!(raw_lines(dir.path()).len(), 1, "the new one alone");
    assert_eq!(m.audit().check.state, LogState::Sealed);
}

/// The disk is full between the line and the head, while the app goes on running.
#[test]
fn a_head_that_could_not_be_written_does_not_break_the_log() {
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path());
    m.note_audit_saved().unwrap();
    // A folder in the place of the file makes the write fail.
    let in_the_way = dir.path().join("audit.json.new.tmp");
    std::fs::create_dir(&in_the_way).unwrap();
    assert!(m.note_audit_saved().is_err());
    std::fs::remove_dir(&in_the_way).unwrap();
    m.note_audit_saved().unwrap();
    let check = m.audit().check;
    assert_eq!(
        (check.state, check.sealed),
        (LogState::Sealed, 3),
        "{check:?}"
    );
}

/// A record that nobody changed but this version can't read is kept aside and the feed says so, and
/// no Space is locked out by it.
#[test]
fn a_record_this_version_cannot_read_is_kept_and_said_and_locks_nobody_out() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let ours = m.duplicate("empty", "Ours").unwrap();
    let theirs = m.duplicate("empty", "Theirs").unwrap();
    m.create(Kind::Work, None).unwrap();
    m.create(Kind::Personal, None).unwrap();
    m.set_space_template("work", &ours).unwrap();
    m.set_space_template("personal", &theirs).unwrap();
    m.always_allow(Crossing::Paste, space("work"), Endpoint::Mac)
        .unwrap();
    drop(m);
    // Writes a record with a valid seal, as another version of SealedOff would.
    let write = |rel: &str, bytes: &[u8]| {
        let key = DevKeyStore::open(dir.path()).unwrap().integrity_key();
        let root = sealed::StateRoot::open(dir.path(), key.ok().map(|k| *k));
        root.write(rel, bytes).unwrap();
    };
    let templates = "templates/templates.json";
    let kept =
        |rel: &str, n: u8| text_of(dir.path(), &format!("{rel}.unreadable-{n}")).into_bytes();

    // As if a later version had written them: the build of one template and the rules have another
    // form.
    let mut newer: serde_json::Value =
        serde_json::from_str(&text_of(dir.path(), templates)).unwrap();
    newer["templates"][&ours]["current"] = serde_json::json!({ "images": [] });
    newer["templates"][&ours]["recipe"] = serde_json::json!(["gimp"]);
    let newer = serde_json::to_vec(&newer).unwrap();
    write(templates, &newer);
    write("rules.json", b"[\"later\"]");
    let mut m = manager(dir.path());
    assert!(m.take_distrusted().is_empty(), "nobody changed them");
    assert_eq!(
        m.take_unreadable(),
        [
            "feed.safety.unreadable.rules",
            "feed.safety.unreadable.templates"
        ]
    );
    let said: Vec<_> = m.audit().entries.into_iter().map(|e| e.entry.key).collect();
    for what in ["rules", "templates"] {
        assert!(said.contains(&format!("feed.safety.unreadable.{what}")));
    }
    // Both files are kept, what could be read of the template is used, and both Spaces still start.
    assert_eq!(kept(templates, 1), newer);
    assert_eq!(kept("rules.json", 1), b"[\"later\"]");
    assert!(m.always_rules().is_empty(), "asked again");
    let t = m.template(&ours).unwrap();
    assert_eq!(
        (t.name.as_deref(), &t.recipe[..]),
        (Some("Ours"), &["gimp".to_string()][..])
    );
    assert_eq!(m.template(&theirs).unwrap().name.as_deref(), Some("Theirs"));
    for id in ["work", "personal"] {
        m.start(id).unwrap();
        m.lock(id).unwrap();
    }
    drop(m);

    // The feed says so only once. Now a record in which nothing can be read at all.
    let mut m = manager(dir.path());
    assert!(m.take_unreadable().is_empty());
    drop(m);
    write(templates, b"7");
    let mut m = manager(dir.path());
    assert_eq!(m.take_unreadable(), ["feed.safety.unreadable.templates"]);
    assert_eq!(kept(templates, 1), newer, "the first is still there");
    assert_eq!(kept(templates, 2), b"7");
    for id in ["work", "personal"] {
        m.start(id).unwrap();
    }
}

/// The same holds for every other record of the user's choices. Until the user chooses again, the
/// strictest answer counts.
#[test]
fn every_record_of_choices_that_cannot_be_read_is_kept_and_said() {
    use sealedoff_engine::{assistants::Door, updates::Standing};
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    m.start("work").unwrap();
    m.lock("work").unwrap();
    let kept_name = m.snapshots("work")[0].snapshot.name.clone();
    let mut door = Door::default();
    door.on = true;
    m.keep_door(&door).unwrap();
    drop(m);
    // A list of snapshots with one entry of a kind that only a later version knows.
    let index = "snapshots/work/index.json";
    let mut list: serde_json::Value = serde_json::from_str(&text_of(dir.path(), index)).unwrap();
    let mut later = list[0].clone();
    later["name"] = "1-1".into();
    later["reason"] = "a_later_one".into();
    list.as_array_mut().unwrap().push(later);
    let odd = b"{\"written\":\"later\"}".to_vec();
    // The other records, each with contents that this version can't read, and with a valid seal.
    let records = [
        ("devices.json", b"{}".to_vec(), "devices"),
        ("sound.json", b"[1]".to_vec(), "settings"),
        ("microphone.json", b"[1, 2, 3]".to_vec(), "settings"),
        ("assistants.json", b"[1]".to_vec(), "settings"),
        ("app-choices.json", b"[1]".to_vec(), "settings"),
        ("updates.json", odd.clone(), "updates"),
        ("macos.json", odd, "macos"),
        (index, serde_json::to_vec(&list).unwrap(), "snapshots"),
    ];
    let key = DevKeyStore::open(dir.path()).unwrap().integrity_key();
    let root = sealed::StateRoot::open(dir.path(), key.ok().map(|k| *k));
    for (rel, bytes, _) in &records {
        root.write(rel, bytes).unwrap();
    }

    let mut m = manager(dir.path());
    assert!(m.take_distrusted().is_empty(), "nobody changed them");
    // Each has its line in the feed and its copy on the disk.
    let said = m.take_unreadable();
    let log: Vec<_> = m.audit().entries.into_iter().map(|e| e.entry.key).collect();
    for (rel, bytes, what) in &records {
        let line = format!("feed.safety.unreadable.{what}");
        assert_eq!(said.iter().filter(|s| **s == line).count(), 1, "{rel}");
        assert!(log.contains(&line), "{rel}");
        let kept = text_of(dir.path(), &format!("{rel}.unreadable-1"));
        assert_eq!(kept.as_bytes(), &bytes[..], "{rel}");
    }
    // In place of the choices, the strictest hold.
    assert!(!m.door().on, "shut");
    assert_eq!(m.app_choices(), Some(Default::default()), "at their safest");
    assert_eq!(m.updates_standing(), Standing::Untrusted, "nothing fetched");
    let names: Vec<_> = m.snapshots("work").into_iter().collect();
    assert_eq!(names.len(), 1, "the one it could read");
    assert_eq!(names[0].snapshot.name, kept_name);

    // The feed says so only once.
    drop(m);
    assert!(manager(dir.path()).take_unreadable().is_empty());
}

/// A log from before there were seals is still shown, marked as not checked.
#[test]
fn lines_from_before_sealing_are_shown_but_never_vouched_for() {
    let dir = tempfile::tempdir().unwrap();
    // A log from an earlier version has plain lines. They are from yesterday, because a fixed date
    // would be older than the 30 days that are kept before the test can choose to keep everything.
    let yesterday = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        - 86_400;
    let old = sealedoff_engine::crossings::FeedEntry {
        at: yesterday,
        key: "feed.paste.allowed".into(),
        from: space("work"),
        to: space("personal"),
        count: None,
        bytes: None,
    };
    std::fs::write(
        dir.path().join("activity.jsonl"),
        serde_json::to_string(&old).unwrap() + "\n",
    )
    .unwrap();
    let mut m = manager(dir.path());
    m.set_audit_keep(0).unwrap();
    m.create(Kind::Work, None).unwrap();
    m.create(Kind::Personal, None).unwrap();
    paste(&mut m, &space("work"), &space("personal"));
    let a = m.audit();
    assert_eq!(a.check.state, LogState::Sealed);
    assert_eq!(a.check.before, 1);
    assert_eq!(a.entries[0].seal, Seal::Before);
    assert!(a.entries[1..].iter().all(|e| e.seal == Seal::Sealed));
}

/// Old lines are dropped after the days the user chose, and what is left still holds together.
#[test]
fn the_log_keeps_its_days_and_stays_sealed() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    m.create(Kind::Personal, None).unwrap();
    paste(&mut m, &space("work"), &space("personal"));
    paste(&mut m, &space("work"), &space("personal"));
    assert!(m.set_audit_keep(12).is_err(), "only the choices offered");
    m.set_audit_keep(7).unwrap();
    assert_eq!(m.audit_keep(), 7);
    let keys: Vec<String> = m
        .audit()
        .entries
        .iter()
        .map(|e| e.entry.key.clone())
        .collect();
    assert_eq!(keys.last().unwrap(), "feed.audit.keep.7");
    // Eight days later, everything written so far is older than the week and is dropped, and what
    // follows holds.
    m.skew_audit_clock(8 * 86_400);
    let a = m.audit();
    assert!(a.entries.is_empty(), "{:?}", a.entries);
    assert_eq!(a.check.state, LogState::Sealed);
    paste(&mut m, &space("work"), &space("personal"));
    m.skew_audit_clock(0);
    let a = m.audit();
    assert_eq!((a.check.state, a.entries.len()), (LogState::Sealed, 1));
    // With "kept forever" nothing is dropped, however old.
    m.set_audit_keep(0).unwrap();
    m.skew_audit_clock(4000 * 86_400);
    assert_eq!(m.audit().entries.len(), 2);
}

#[test]
fn a_broken_log_is_kept_whole_as_evidence() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    m.create(Kind::Personal, None).unwrap();
    paste(&mut m, &space("work"), &space("personal"));
    paste(&mut m, &space("work"), &space("personal"));
    let mut l = raw_lines(dir.path());
    l[0] = l[0].replace("work", "money");
    write_lines(dir.path(), &l);
    m.skew_audit_clock(400 * 86_400);
    assert_eq!(
        m.audit().entries.len(),
        2,
        "nothing dropped from a broken chain"
    );
}

/// The lines about a Space that forgets are kept in memory only, and go when it forgets.
#[test]
fn a_space_that_forgets_leaves_nothing_on_disk() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let incognito = m.create(Kind::Incognito, None).unwrap();
    assert!(incognito.disposable);
    m.create(Kind::Work, None).unwrap();
    // Incognito is Locked down, so its text never leaves it. That is noted in memory only.
    m.clipboard_offer(space(&incognito.id), vec![TEXT.into()]);
    assert!(matches!(
        m.paste(&space("work")).unwrap(),
        Paste::Refused { .. }
    ));
    let a = m.audit();
    assert_eq!(a.entries.len(), 1);
    assert_eq!(a.entries[0].seal, Seal::Memory);
    assert_eq!(
        m.activity(0).len(),
        1,
        "today's feed shows it while it runs"
    );
    let raw = text_of(dir.path(), "activity.jsonl");
    assert!(!raw.contains(&incognito.id), "on disk: {raw}");
    // The Space forgets, and its lines go with it.
    m.forget(
        &incognito.id,
        sealedoff_engine::throwaways::Ended::Forgotten,
    )
    .unwrap();
    assert!(m.audit().entries.is_empty());
    assert!(m.activity(0).is_empty());
}

/// Checks the report on a sound state folder, and again after a record was changed.
#[test]
fn the_report_says_what_holds_and_what_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    m.create(Kind::Incognito, None).unwrap();
    let r = m.engine_report();
    let ok = |r: &sealedoff_engine::report::Report, id: &str| {
        r.checks.iter().find(|c| c.id == id).unwrap().ok
    };
    assert_eq!(r.key_store, "development");
    assert!(
        !ok(&r, "keys"),
        "a development key store is not the Secure Enclave"
    );
    assert!(ok(&r, "records") && ok(&r, "sockets") && ok(&r, "processes"));
    // These tests have no signing key, so the boot files can't be checked, and the report says so.
    assert!(!ok(&r, "signed"));
    assert!(r.signing_key.is_none());
    // The Spaces' keys, and the room on the disk.
    let work = r.keys.iter().find(|k| k.id == "work").unwrap();
    assert!(!work.forgets && !work.own);
    assert!(r.keys.iter().find(|k| k.id == "incognito").unwrap().forgets);
    assert_eq!(r.room.len(), 4);
    let on_disk = |f: &str| {
        use std::os::unix::fs::MetadataExt;
        std::fs::metadata(dir.path().join(f)).unwrap().blocks() * 512
    };
    let records = r.room.iter().find(|p| p.part == "records").unwrap().bytes;
    assert!(records >= on_disk("spaces.json") + on_disk("state.root"));
    // A sealed record is changed by somebody other than the engine.
    std::fs::write(dir.path().join("spaces.json"), b"{}").unwrap();
    let r = m.engine_report();
    assert!(!ok(&r, "records"));
    assert_eq!(r.records.failing, vec!["spaces.json".to_string()]);
}

#[test]
fn a_socket_folder_others_can_open_fails_its_check() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let f = dir.path().join("sock");
    std::fs::create_dir(&f).unwrap();
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(sealedoff_engine::report::socket_folder(&f).0);
    std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (ok, line) = sealedoff_engine::report::socket_folder(&f);
    assert!(!ok && line.vars["mode"] == "0755", "{line:?}");
}

#[test]
fn starting_and_stopping_are_in_the_log_not_the_feed() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    m.start("work").unwrap();
    m.lock("work").unwrap();
    let opening = |k: &str| k.starts_with("feed.open.");
    let log = m.audit().entries;
    let there = log.iter().filter(|e| opening(&e.entry.key));
    assert_eq!(there.count(), 2, "started and stopped");
    assert!(m.activity(0).iter().all(|e| !opening(&e.key)));
}

#[test]
fn the_filter_goes_by_what_a_line_is_about_and_else_calls_it_a_change() {
    use sealedoff_engine::audit::kind_of;
    assert_eq!(kind_of("feed.open.started"), "opening");
    assert_eq!(kind_of("feed.files.copied"), "crossing");
    assert_eq!(kind_of("feed.net.blocked"), "internet");
    assert_eq!(kind_of("feed.own.tries.many"), "safety");
    assert_eq!(kind_of("feed.safety.distrusted.rules"), "safety");
    assert_eq!(kind_of("feed.rules.removed.paste"), "change");
    assert_eq!(kind_of("feed.nobody.knows.this"), "change");
}
