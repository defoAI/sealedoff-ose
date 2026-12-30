// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests the way of a copy from a Space to the Mac's clipboard, and off it again (PO-10).
//!
//! The engine only decides; the tests play the window host. They pass in the time, report what the
//! user does, and write to a clipboard that is only a number.
//!
//! Where it fits:
//! - The code is in `src/to_mac.rs`; the real window host is `crates/desktop-macos/src/to_mac.rs`.

mod common;

use common::*;
use sealedoff_engine::crossings::{Held, Paste, Text};
use sealedoff_engine::kinds::Kind;
use sealedoff_engine::to_mac::{ends_in_a_break, shown_whole, times, Now, Offer, Went};
use sealedoff_engine::*;
use sealedoff_policy::{Endpoint, Kind as Crossing, Level, Verdict};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SECOND: Duration = Duration::from_secs(1);

/// Returns the end of a crossing that is Space `id`.
fn sp(id: &str) -> Endpoint {
    Endpoint::Space(id.into())
}
/// Returns the text of a copy that arrived.
fn held(s: &str) -> Held {
    Held::Text(Arc::new(s.as_bytes().to_vec().into()))
}
/// Returns a text as a string.
fn string(t: &Text) -> String {
    String::from_utf8(t.to_vec()).unwrap()
}
/// Copies `text` in Space `id`, as if its text had arrived already, and returns the copy's number.
fn copy(m: &mut SpaceManager, id: &str, text: &str) -> u64 {
    copy_as(m, id, held(text), &["text/plain"])
}
/// Copies in Space `id` with these types, and `text` as what became of the copy's text.
fn copy_as(m: &mut SpaceManager, id: &str, text: Held, types: &[&str]) -> u64 {
    m.clipboard_offer(sp(id), types.iter().map(|s| s.to_string()).collect());
    if let Some(t) = m.clipboard_take() {
        m.clipboard_hold(t.seq, text);
    }
    m.clipboard_latest().unwrap().seq
}
/// Returns the copy that is offered to the Mac at `now`, if any.
fn offer(m: &SpaceManager, now: Instant) -> Option<Offer> {
    match m.mac_now(now) {
        Now::Offer(o) => Some(o),
        _ => None,
    }
}
/// Returns the keys of the lines in the feed.
fn keys(m: &SpaceManager) -> Vec<String> {
    m.activity(0).into_iter().map(|e| e.key).collect()
}
/// Opens an engine with the Space Work at this level.
fn work(dir: &std::path::Path, level: Level) -> SpaceManager {
    let mut m = manager(dir);
    m.create(Kind::Work, None).unwrap();
    m.set_level("work", level).unwrap();
    m
}

/// Follows one copy the whole way: the dot, the line, the panel, the yes, the Mac's clipboard, and
/// off it again.
#[test]
fn a_copy_is_offered_shown_given_and_taken_off_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = work(dir.path(), Level::AskFirst);
    let seq = copy(&mut m, "work", "GB00 TEST");
    let now = Instant::now();
    assert!(offer(&m, now).is_some(), "the dot");
    assert!(matches!(m.went_to_mac(now, false), Went::Line { from } if from == sp("work")));
    assert!(m.mac_line_stays(now + 7 * SECOND));
    assert!(m.mac_count().is_none(), "nothing went anywhere yet");
    // The user opens the panel, reads the text and says yes.
    m.mac_opened();
    let o = offer(&m, now).unwrap();
    assert_eq!(string(&o.text.unwrap()), "GB00 TEST");
    assert!(!o.secret && !o.for_good);
    assert_eq!(string(&m.mac_yes(seq, now).unwrap()), "GB00 TEST");
    // The host has written it. It stays for a minute.
    m.mac_given(seq, 41, true, now).unwrap();
    assert_eq!(m.mac_count(), Some(41));
    assert!(matches!(m.mac_now(now + 18 * SECOND), Now::OnMac { left, .. } if left == 42 * SECOND));
    assert_eq!(m.mac_due(now + 59 * SECOND), None);
    assert_eq!(m.mac_due(now + times::ON_MAC), Some(41));
    assert_eq!(m.mac_due(now + times::ON_MAC), None, "once");
    assert!(matches!(m.mac_now(now + times::ON_MAC), Now::Nothing));
    assert_eq!(keys(&m), ["feed.paste.macAsked"]);
    assert!(m.always_rules().is_empty(), "Ask me: the next one asks");
    // The text itself is in no file.
    for f in ["activity.jsonl", "spaces.json"] {
        let s = text_of(dir.path(), f);
        assert!(!s.contains("GB00"), "{f}");
    }
}

#[test]
fn the_line_comes_once_a_copy_only_soon_and_stops_when_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = work(dir.path(), Level::AskFirst);
    let line = |w: Went| matches!(w, Went::Line { .. });
    copy(&mut m, "work", "one");
    let now = Instant::now();
    assert!(!line(m.went_to_mac(now, true)), "details hidden");
    assert!(!line(m.went_to_mac(now + 61 * SECOND, false)), "too late");
    assert!(offer(&m, now + 61 * SECOND).is_some(), "the dot stays");
    assert!(line(m.went_to_mac(now, false)));
    assert!(!line(m.went_to_mac(now, false)), "once a copy");
    // Going back to a Space does not count as ignoring the line.
    m.mac_line_gone();
    // Three lines in a row are ignored, so the fourth copy brings none.
    for i in 0..3 {
        copy(&mut m, "work", "again");
        let now = Instant::now();
        assert!(line(m.went_to_mac(now, false)), "{i}");
        assert!(!m.mac_line_stays(now + times::LINE));
    }
    copy(&mut m, "work", "fourth");
    assert!(
        !line(m.went_to_mac(Instant::now(), false)),
        "ignored thrice"
    );
    // Opening the panel brings the lines back.
    m.mac_opened();
    copy(&mut m, "work", "fifth");
    assert!(line(m.went_to_mac(Instant::now(), false)), "wanted again");
    // After a lock, a copy that was made before it brings no line.
    copy(&mut m, "work", "sixth");
    m.mac_locked();
    assert!(!line(m.went_to_mac(Instant::now(), false)));
    assert!(offer(&m, Instant::now()).is_some());
}

#[test]
fn a_yes_counts_only_for_the_copy_that_was_shown() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = work(dir.path(), Level::AskFirst);
    m.create(Kind::Personal, None).unwrap();
    let old = copy(&mut m, "work", "shown");
    let new = copy(&mut m, "work", "slipped in");
    let now = Instant::now();
    assert!(m.mac_yes(old, now).is_none(), "a newer copy");
    assert!(m.mac_yes(new, now).is_some());
    assert!(m.mac_yes(new, now + times::OFFER).is_none(), "too late");
    m.set_level("work", Level::LockedDown).unwrap();
    assert!(m.mac_yes(new, now).is_none(), "set to Block meanwhile");
    m.set_level("work", Level::AskFirst).unwrap();
    m.clipboard_offer(Endpoint::Mac, vec!["text/plain".into()]);
    assert!(m.mac_yes(new, now).is_none(), "something copied on the Mac");
    let seq = copy(&mut m, "work", "x");
    m.lock("work").unwrap();
    assert!(m.mac_yes(seq, now).is_none(), "its Space stopped");
    // The copy was withdrawn between the yes and the write, so what was written has to be cleared
    // at once.
    let seq = copy(&mut m, "work", "y");
    m.mac_keep(seq).unwrap();
    m.mac_given(seq, 7, true, now).unwrap();
    assert_eq!(m.mac_due(now), Some(7));
    assert_eq!(
        keys(&m)
            .iter()
            .filter(|k| *k == "feed.paste.macAsked")
            .count(),
        0
    );
}

#[test]
fn keeping_it_forgets_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = work(dir.path(), Level::AskFirst);
    let seq = copy(&mut m, "work", "x");
    m.mac_keep(seq).unwrap();
    assert!(matches!(m.mac_now(Instant::now()), Now::Nothing));
    assert!(matches!(m.clipboard_held(seq), Held::Nothing));
    m.mac_keep(seq).unwrap();
    assert_eq!(keys(&m), ["feed.paste.macKept"], "said once");
}

#[test]
fn allow_asks_the_first_time_then_goes_when_its_owner_goes_to_the_mac() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = work(dir.path(), Level::Everyday);
    let seq = copy(&mut m, "work", "one");
    let now = Instant::now();
    assert!(offer(&m, now).unwrap().for_good);
    assert!(matches!(m.went_to_mac(now, false), Went::Line { .. }));
    m.mac_given(seq, 1, true, now).unwrap();
    assert_eq!(
        m.always_rules(),
        [(Crossing::Paste, sp("work"), Endpoint::Mac)],
        "listed in Rules"
    );
    let seq = copy(&mut m, "work", "two");
    let now = Instant::now();
    assert_eq!(m.mac_count(), Some(1), "not at the copy");
    // This is later than a line would come, and details are hidden, but there is no question left
    // to ask.
    let Went::Put { seq: s, text } = m.went_to_mac(now + 90 * SECOND, true) else {
        panic!("goes now")
    };
    assert_eq!((s, string(&text)), (seq, "two".into()));
    m.mac_given(seq, 2, false, now).unwrap();
    assert!(matches!(m.went_to_mac(now, false), Went::Nothing), "once");
    assert_eq!(keys(&m), ["feed.paste.macAsked", "feed.paste.mac"]);
    // Taken back in Rules, it asks again.
    m.remove_always_allow(Crossing::Paste, sp("work"), Endpoint::Mac)
        .unwrap();
    copy(&mut m, "work", "three");
    assert!(matches!(
        m.went_to_mac(Instant::now(), false),
        Went::Line { .. }
    ));
}

#[test]
fn block_takes_nothing_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = work(dir.path(), Level::LockedDown);
    m.clipboard_offer(sp("work"), vec!["text/plain".into()]);
    assert!(m.clipboard_take().is_none());
    let now = Instant::now();
    assert!(matches!(m.mac_now(now), Now::Blocked { from } if from == sp("work")));
    assert!(matches!(m.went_to_mac(now, false), Went::Nothing));
}

#[test]
fn a_vault_copy_is_hidden_short_and_always_asks() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let vault = m.first_run().unwrap().unwrap().id;
    let seq = copy(&mut m, &vault, "Tarn-Oval");
    let now = Instant::now();
    let o = offer(&m, now).unwrap();
    assert!(o.secret && !o.for_good && o.stays == 30 * SECOND);
    assert!(matches!(m.went_to_mac(now, false), Went::Line { .. }));
    assert!(offer(&m, now + 31 * SECOND).is_none(), "the offer too");
    m.mac_given(seq, 3, true, now).unwrap();
    assert_eq!(m.mac_due(now + 30 * SECOND), Some(3));
    assert!(matches!(
        m.always_allow(Crossing::Paste, sp(&vault), Endpoint::Mac),
        Err(EngineError::AsksEveryTime)
    ));
}

/// An "always allow" from before does not count while an assistant works without asking, because
/// the assistant could copy anything.
#[test]
fn an_assistant_working_without_asking_always_asks_though_it_was_allowed_before() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = work(dir.path(), Level::Everyday);
    m.always_allow(Crossing::Paste, sp("work"), Endpoint::Mac)
        .unwrap();
    let to_mac = |m: &SpaceManager| {
        let grid = m.crossing_grid(Crossing::Paste, &[sp("work"), Endpoint::Mac]);
        let found = grid
            .iter()
            .find(|(from, to, _)| (from, to) == (&sp("work"), &Endpoint::Mac));
        found.unwrap().2
    };
    assert_eq!(to_mac(&m), Verdict::Allow);
    drop(m);
    // Turn the switch on in the record.
    rewrite(dir.path(), "spaces.json", |v| {
        v["work"]["kits"] = vec!["claude"].into();
        v["work"]["without_asking"] = true.into();
    });
    let mut m = manager(dir.path());
    assert!(m.always_allowed(Crossing::Paste, &sp("work"), &Endpoint::Mac));
    assert_eq!(to_mac(&m), Verdict::Ask);
    copy(&mut m, "work", "x");
    let went = m.went_to_mac(Instant::now(), false);
    assert!(matches!(went, Went::Line { .. }), "said, and not put there");
}

#[test]
fn an_app_s_password_mark_hides_it_and_too_long_is_said() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = work(dir.path(), Level::AskFirst);
    let types = ["text/plain", "x-kde-passwordManagerHint"];
    copy_as(&mut m, "work", held("x"), &types);
    assert!(offer(&m, Instant::now()).unwrap().secret);
    let seq = copy_as(&mut m, "work", Held::TooLong, &["text/plain"]);
    assert!(offer(&m, Instant::now()).unwrap().text.is_none());
    assert!(m.mac_yes(seq, Instant::now()).is_none());
    // An app that never hands over its text brings no dot.
    copy_as(&mut m, "work", Held::Nothing, &["text/plain"]);
    assert!(offer(&m, Instant::now()).is_none());
}

#[test]
fn work_s_text_by_way_of_the_mac_is_still_work_s() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = work(dir.path(), Level::AskFirst);
    m.create(Kind::Personal, None).unwrap();
    let seq = copy(&mut m, "work", "x");
    m.mac_given(seq, 5, true, Instant::now()).unwrap();
    assert!(
        matches!(m.paste(&sp("personal")).unwrap(), Paste::Ask { from, .. } if from == sp("work"))
    );
    m.set_level("work", Level::LockedDown).unwrap();
    assert!(matches!(
        m.paste(&sp("personal")).unwrap(),
        Paste::Refused { .. }
    ));
}

#[test]
fn it_comes_off_the_mac_when_its_space_stops() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = work(dir.path(), Level::AskFirst);
    let seq = copy(&mut m, "work", "x");
    m.mac_given(seq, 9, true, Instant::now()).unwrap();
    m.lock("work").unwrap();
    assert_eq!(m.mac_due(Instant::now()), Some(9));
}

/// A copy in any script arrives byte for byte, and is shown as it is written.
#[test]
fn a_copy_in_any_script_arrives_byte_for_byte() {
    let d = tempfile::tempdir().unwrap();
    let mut m = work(d.path(), Level::AskFirst);
    let start = Instant::now();
    for (n, text) in [
        "日本語のテキスト、カ\u{3099}タカナ",
        "مرحبا بالعالم، می‌خواهم",
        "שלום עולם \u{200F}(abc)",
        "नमस्ते दुनिया, क्‍ष",
        "ภาษาไทยไม่มีช่องว่าง",
        "한국어 \u{1112}\u{1161}\u{11AB}",
        "👨‍👩‍👧‍👦 👩🏽‍🚀 🏳️‍🌈 🇯🇵 ❤️ 1️⃣",
    ]
    .into_iter()
    .enumerate()
    {
        let now = start + Duration::from_secs(60 * (n as u64 + 1));
        let seq = copy(&mut m, "work", text);
        m.went_to_mac(now, false);
        m.mac_opened();
        let o = offer(&m, now).expect("offered");
        assert_eq!(string(&o.text.unwrap()), text);
        assert_eq!(string(&m.mac_yes(seq, now).unwrap()), text);
        // The one mark of direction among them is shown; every other character is left alone.
        assert_eq!(shown_whole(text), text.replace('\u{200F}', "\u{FFFD}"));
    }
}

#[test]
fn the_panel_s_text_is_whole_and_hides_nothing() {
    assert_eq!(shown_whole("GB00 1234"), "GB00 1234");
    assert_eq!(shown_whole("a\r\nb\n"), "a↵\nb↵\n");
    assert_eq!(shown_whole("pay\u{202E}x\u{7}"), "pay\u{FFFD}x\u{FFFD}");
    let long = "9".repeat(5000);
    assert_eq!(shown_whole(&long), long);
    // A character that takes no room is marked, and a line break at the end is noticed.
    assert_eq!(
        shown_whole("a\u{E0041}\u{AD}\u{3164}b"),
        "a\u{FFFD}\u{FFFD}\u{FFFD}b"
    );
    for end in ["\n", "\r\n", "\r", "\u{2028}", "\n\n"] {
        assert!(ends_in_a_break(&format!("rm -r x{end}")), "{end:?}");
    }
    assert!(!ends_in_a_break("a\nb") && !ends_in_a_break(""));
}
