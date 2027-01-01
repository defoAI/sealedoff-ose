// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests what an assistant on the Mac may change without the user's yes, and what it can find out.
//!
//! The rule is that an assistant may make a Space stricter freely, but every looser setting needs a
//! yes. What the user hid from it must not show in any answer, not even in a refusal.
//!
//! Where it fits:
//! - The code is in `src/assistants/`. Which questions are shown, and how often, is tested in
//!   `src/assistants/door.rs`.

mod common;

use common::*;
use sealedoff_engine::appliances::{ApplianceKind, Internet};
use sealedoff_engine::assistants::*;
use sealedoff_engine::kinds::Kind;
use sealedoff_engine::look::{Color, Symbol};
use sealedoff_engine::microphone::Microphone;
use sealedoff_engine::*;
use sealedoff_policy::{Endpoint, Network, Unlock, Verdict};

/// Returns the names as a list of strings.
fn names(all: &[&str]) -> Vec<String> {
    all.iter().map(|s| s.to_string()).collect()
}

/// Checks whether the change `w` to Space `id` needs the user's yes.
fn yes(m: &SpaceManager, id: &str, w: &Wanted) -> bool {
    m.would_change(id, w, false)
        .unwrap()
        .iter()
        .any(|d| d.needs_yes)
}

/// Makes the change `w` to Space `id`, as after a yes.
fn change(m: &mut SpaceManager, id: &str, w: &Wanted) {
    let agreed = m.would_change(id, w, false).unwrap();
    m.change_as(id, w, &agreed, false).unwrap();
}

/// Returns the wish for a new Space with this name and kind.
fn new(name: &str, kind: Kind) -> NewSpace {
    NewSpace {
        name: name.into(),
        kind,
        template: "everyday".into(),
        airgapped: false,
        erase_each_time: None,
        wanted: Wanted::default(),
    }
}

/// Goes through the settings one by one: a stricter value needs no yes, a looser one does, and so
/// do a new name, a new look and more rights.
#[test]
fn stricter_is_free_and_looser_needs_a_yes() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    let net = |n| Wanted {
        internet: Some(n),
        ..Default::default()
    };
    assert!(!yes(&m, "work", &net(Network::None)));
    // The internet: from any website to a list, and then to fewer names.
    let listed = Wanted {
        internet: Some(Network::Allowlist),
        websites: Some(names(&["a.example"])),
        ..Default::default()
    };
    assert!(!yes(&m, "work", &listed), "from any website to a list");
    change(&mut m, "work", &listed);
    let w = |l: &[&str]| Wanted {
        internet: Some(Network::Allowlist),
        websites: Some(names(l)),
        ..Default::default()
    };
    assert!(!yes(&m, "work", &w(&[])));
    assert!(
        !yes(&m, "work", &w(&["b.a.example"])),
        "a part of a name on it"
    );
    // More names, a wider name and any website need a yes.
    assert!(yes(&m, "work", &w(&["a.example", "c.example"])));
    assert!(
        yes(&m, "work", &w(&["example"])),
        "wider than what is on it"
    );
    assert!(yes(&m, "work", &net(Network::Direct)));
    // Copying out: blocking and asking are both stricter than what Work has.
    for (f, w) in [("block", Verdict::Block), ("ask", Verdict::Ask)] {
        let w = Wanted {
            copying_out: Some(w),
            ..Default::default()
        };
        assert!(!yes(&m, "work", &w), "{f}");
        change(
            &mut m,
            "work",
            &Wanted {
                copying_out: Some(Verdict::Ask),
                ..Default::default()
            },
        );
    }
    // None of these makes the Space stricter.
    for w in [
        Wanted {
            name: Some("Office".into()),
            ..Default::default()
        },
        Wanted {
            color: Some(Color::Green),
            ..Default::default()
        },
        Wanted {
            drives: Some(true),
            ..Default::default()
        },
        Wanted {
            keep_running: Some(true),
            ..Default::default()
        },
        Wanted {
            connection: Some(Internet::Through(vec![ApplianceKind::Tor])),
            ..Default::default()
        },
    ] {
        assert!(yes(&m, "work", &w), "{w:?}");
    }
}

/// A looser setting that is stored while a Space is offline counts as looser, because it would
/// apply once the Space goes online.
#[test]
fn nothing_looser_is_planted_for_later() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    m.set_internet("work", Internet::Through(vec![ApplianceKind::Tor]))
        .unwrap();
    // Offline, a Space's way to the internet still counts: leaving Tor needs a yes.
    change(
        &mut m,
        "work",
        &Wanted {
            internet: Some(Network::None),
            ..Default::default()
        },
    );
    assert!(yes(
        &m,
        "work",
        &Wanted {
            connection: Some(Internet::Normal),
            ..Default::default()
        }
    ));
    // So does a new name on the list of a Space that is offline.
    m.create(Kind::Money, None).unwrap();
    change(
        &mut m,
        "money",
        &Wanted {
            internet: Some(Network::None),
            ..Default::default()
        },
    );
    assert!(yes(
        &m,
        "money",
        &Wanted {
            websites: Some(names(&["evil.example"])),
            ..Default::default()
        }
    ));
    // The internet is turned off in the older way, while the stored setting still says "any
    // website".
    m.create(Kind::Personal, None).unwrap();
    m.set_internet("personal", Internet::Off).unwrap();
    assert!(yes(
        &m,
        "personal",
        &Wanted {
            internet: Some(Network::Allowlist),
            ..Default::default()
        }
    ));
}

/// Whatever an assistant changes without a yes, in whatever order, the Space is never looser than
/// it began, neither now nor when the user puts it online again.
#[test]
fn no_run_of_free_changes_loosens_anything() {
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    // Random numbers from a fixed seed, so that every run is the same.
    let mut roll = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let pool = ["a.example", "b.example", "x.a.example", "example"];
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let mut free = 0;
    for round in 0..40 {
        let kind = [Kind::Work, Kind::Money, Kind::Other][round % 3];
        let id = m.create(kind, Some(&format!("S{round}"))).unwrap().id;
        if round % 4 == 1 {
            m.set_allowlist(&id, names(&["a.example"])).unwrap();
        }
        let start = m.space(&id).unwrap().clone();
        for _ in 0..12 {
            // Pick one change at random, and make it only if it needs no yes.
            let mut w = Wanted::default();
            let verdict = |n| [Verdict::Block, Verdict::Ask][n as usize];
            match roll(9) {
                0 => {
                    w.internet =
                        Some([Network::None, Network::Allowlist, Network::Direct][roll(3) as usize])
                }
                1 => w.copying_out = Some(verdict(roll(2))),
                2 => w.files = Some(verdict(roll(2))),
                3 => w.sound = Some(roll(2) == 0),
                4 => w.drives = Some(roll(2) == 0),
                5 => w.microphone = Some([Microphone::Ask, Microphone::Block][roll(2) as usize]),
                6 => {
                    w.unlock =
                        Some([Unlock::TouchIdEveryOpen, Unlock::WithSealedOff][roll(2) as usize])
                }
                _ => {
                    w.internet = Some(Network::Allowlist);
                    w.websites = Some(
                        (0..roll(3))
                            .map(|_| pool[roll(4) as usize].to_string())
                            .collect(),
                    );
                }
            }
            if !yes(&m, &id, &w) {
                change(&mut m, &id, &w);
                free += 1;
            }
        }
        let end = m.space(&id).unwrap().clone();
        // Compare the end with the start, setting by setting.
        let (a, b) = (start.protection, end.protection);
        assert!(!(b.network == Network::Direct && a.network != Network::Direct));
        assert!(!(b.network != Network::None && a.network == Network::None));
        assert!(!(b.paste_out == Verdict::Ask && a.paste_out == Verdict::Block));
        assert!(!(b.files == Verdict::Ask && a.files == Verdict::Block));
        assert!(!(b.sound && !a.sound) && !(b.devices.drives && !a.devices.drives));
        // No name may be on the list that was not allowed at the start.
        if a.network != Network::Direct {
            for n in &end.allowlist {
                assert!(
                    start
                        .allowlist
                        .iter()
                        .any(|l| n == l || n.ends_with(&format!(".{l}"))),
                    "{n} was planted"
                );
            }
        }
    }
    assert!(free > 100);
}

/// A change is made only as it was shown to the user. If the Space changed meanwhile, none of it is
/// made.
#[test]
fn a_change_is_made_whole_or_not_at_all() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    let w = Wanted {
        internet: Some(Network::Allowlist),
        websites: Some(names(&["a.example"])),
        copying_out: Some(Verdict::Block),
        ..Default::default()
    };
    let agreed = m.would_change("work", &w, false).unwrap();
    assert_eq!(
        agreed.iter().map(|d| d.field).collect::<Vec<_>>(),
        ["internet", "copying_out", "websites"]
    );
    // The user changes the setting between the assistant's question and the change.
    m.set_protection("work", sealedoff_engine::Protect::Internet(Network::None))
        .unwrap();
    assert!(matches!(
        m.change_as("work", &w, &agreed, false),
        Err(ChangeError::Meanwhile)
    ));
    let r = m.space("work").unwrap();
    assert_eq!(
        (r.protection.paste_out, r.allowlist.len()),
        (Verdict::Ask, 0)
    );
    let agreed = m.would_change("work", &w, false).unwrap();
    m.change_as("work", &w, &agreed, false).unwrap();
    drop(m);
    let m = manager(dir.path());
    let r = m.space("work").unwrap();
    assert_eq!(r.settings().network, Network::Allowlist);
    assert_eq!(r.settings().paste_out, Verdict::Block);
    assert_eq!(r.allowlist, names(&["a.example"]));
}

/// The disk refuses one of the two records, then the other. Either way nothing of the change is
/// left, now or after the next start.
#[test]
fn a_change_that_cannot_be_written_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    m.set_protection("work", sealedoff_engine::Protect::CopyOut(Verdict::Allow))
        .unwrap();
    m.set_keep_running("work", true).unwrap();
    let work = || Endpoint::Space("work".into());
    m.always_allow(sealedoff_policy::Kind::Paste, work(), Endpoint::Mac)
        .unwrap();
    let w = Wanted {
        copying_out: Some(Verdict::Block),
        sound: Some(false),
        microphone: Some(Microphone::Block),
        unlock: Some(Unlock::TouchIdEveryOpen),
        ..Default::default()
    };
    let agreed = m.would_change("work", &w, false).unwrap();
    let was = serde_json::to_value(m.space("work").unwrap()).unwrap();
    let as_it_was = |m: &SpaceManager, record: &str| {
        let now = serde_json::to_value(m.space("work").unwrap()).unwrap();
        assert_eq!(now, was, "{record}");
        assert_eq!(m.always_rules().len(), 1, "{record}");
    };
    for record in ["rules.json", "spaces.json"] {
        // A folder in the place of the file makes the write fail.
        let in_the_way = dir.path().join(format!("{record}.new.tmp"));
        std::fs::create_dir(&in_the_way).unwrap();
        assert!(m.change_as("work", &w, &agreed, false).is_err());
        as_it_was(&m, record);
        std::fs::remove_dir(&in_the_way).unwrap();
        drop(m);
        m = manager(dir.path());
        as_it_was(&m, record);
    }
    m.change_as("work", &w, &agreed, false).unwrap();
    drop(m);
    let m = manager(dir.path());
    let r = m.space("work").unwrap();
    assert_eq!(r.settings().paste_out, Verdict::Block);
    assert_eq!(r.opens, Some(Unlock::TouchIdEveryOpen));
    assert!(!r.settings().sound && !r.keep_running && m.always_rules().is_empty());
}

/// Even a stricter setting needs a yes if it would end something the user chose: "Keep running", or
/// an "always allow".
#[test]
fn what_its_person_chose_is_not_taken_back_freely() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    m.set_keep_running("work", true).unwrap();
    let every = Wanted {
        unlock: Some(Unlock::TouchIdEveryOpen),
        ..Default::default()
    };
    assert!(yes(&m, "work", &every), "Keep running would end");
    let block = Wanted {
        copying_out: Some(Verdict::Block),
        ..Default::default()
    };
    assert!(!yes(&m, "work", &block));
    m.always_allow(
        sealedoff_policy::Kind::Paste,
        Endpoint::Space("work".into()),
        Endpoint::Mac,
    )
    .unwrap();
    assert!(yes(&m, "work", &block), "an Always allow would end");
}

/// The user withheld a list from the assistant. Two requests about it, one naming a website on it
/// and one not, get the same answer.
#[test]
fn a_withheld_list_answers_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Money, None).unwrap();
    m.set_allowlist("money", names(&["on.example"])).unwrap();
    m.set_internet("money", Internet::Through(vec![ApplianceKind::Tor]))
        .unwrap();
    let ask = |m: &SpaceManager, n: &str| {
        let w = Wanted {
            internet: Some(Network::Allowlist),
            websites: Some(names(&[n])),
            ..Default::default()
        };
        let mut d = m.would_change("money", &w, false).unwrap();
        assert!(d.iter().any(|d| d.needs_yes));
        d.iter_mut().for_each(|d| d.added.clear());
        d
    };
    assert_eq!(ask(&m, "on.example"), ask(&m, "off.example"));
    assert!(list_withheld(m.space("money").unwrap(), false));
}

/// A Space that an assistant makes can't be started until the user has seen it, and only a few may
/// wait like that.
#[test]
fn a_space_it_makes_is_whole_marked_and_shown_first() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let mut n = new("Bank", Kind::Money);
    n.wanted.websites = Some(names(&["bank.example"]));
    assert!(!m.making_needs_yes(&n).unwrap());
    let r = m.make_as(&n, false).unwrap();
    assert_eq!(r.allowlist, names(&["bank.example"]));
    assert!(m.not_shown_yet(&r.id));
    assert!(matches!(m.start(&r.id), Err(EngineError::NotShown(_))));
    // The mark survives a restart, and goes once the user has seen the Space.
    drop(m);
    let mut m = manager(dir.path());
    assert!(m.not_shown_yet("bank"), "kept in the sealed record");
    m.assistant_space_shown("bank").unwrap();
    assert!(!matches!(m.start("bank"), Err(EngineError::NotShown(_))));
    assert!(
        m.space("bank")
            .unwrap()
            .by_assistant
            .as_ref()
            .unwrap()
            .named
    );
    // Named again by the user, it is no longer marked as named by an assistant.
    m.set_look("bank", Some("My bank"), None, None).unwrap();
    assert!(
        !m.space("bank")
            .unwrap()
            .by_assistant
            .as_ref()
            .unwrap()
            .named
    );

    // A Space looser than its kind starts with is not made without a yes, and nothing is left
    // behind.
    let mut n = new("Shop", Kind::Money);
    n.wanted.internet = Some(Network::Direct);
    assert!(m.making_needs_yes(&n).unwrap());
    assert!(matches!(m.make_as(&n, false), Err(ChangeError::Meanwhile)));
    n.wanted.security_keys = Some(true);
    n.erase_each_time = Some(true);
    assert!(m.make_as(&n, true).is_err());
    assert!(m.space("shop").is_none());

    // Only so many unseen Spaces may be made without a yes.
    for i in 0..SpaceManager::UNSEEN {
        let n = new(
            &format!("Try {}", ["one", "two", "three", "four", "five"][i]),
            Kind::Other,
        );
        assert!(!m.making_needs_yes(&n).unwrap());
        m.make_as(&n, false).unwrap();
    }
    assert!(m.making_needs_yes(&new("Try six", Kind::Other)).unwrap());
}

/// A name that looks like an existing Space's, or like SealedOff's own words, is refused. A Space
/// may keep a name like its own.
#[test]
fn a_name_cannot_be_taken_for_another_spaces() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Money, Some("Bank Loan 10")).unwrap();
    for bad in [
        "Bank Loan 10",
        "bank loan 1O",
        "Bank-Loan 10",
        "B\u{430}nk Loan 10",
        "Bank L\u{f6}an l0",
        "BankLoan10",
        "Vault",
        "SealedOff",
        " ",
        "a\u{202e}b",
        "Touch ID",
    ] {
        assert!(!m.name_for_assistant(bad, None), "{bad}");
    }
    for good in ["Bank 2", "Reisen", "仕事", "Работа"] {
        assert!(m.name_for_assistant(good, None), "{good}");
    }
    assert!(m.name_for_assistant("Bank Loan 1O", Some("bank-loan-10")));
}

/// A Space that is hidden from assistants is not found by name or by id, and is not counted. Only
/// its name counts as taken.
#[test]
fn hidden_spaces_do_not_exist_for_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    m.create_space(SpaceChoices {
        name: Some("Lena"),
        template: "everyday",
        color: Some(Color::Teal),
        symbol: Some(Symbol::People),
        ..SpaceChoices::of(Kind::Social)
    })
    .unwrap();
    assert!(m.meant_space("Lena").is_none() && m.meant_space("lena").is_none());
    assert_eq!(m.seen_spaces().count(), 1);
    assert_eq!(m.meant_space("WORK").unwrap().id, "work");
    // The ids an assistant is told are not the real ones, and a hidden Space's leads nowhere.
    let told = m.told_as("space", "work").unwrap();
    assert!(!told.contains("work"));
    assert_eq!(m.meant_space(&told).unwrap().id, "work");
    assert!(m
        .meant_space(&m.told_as("space", "lena").unwrap())
        .is_none());
    assert!(!m.name_for_assistant("Lena", None));
}

/// A setting that is given as it already is changes nothing, so it ends no "always allow".
#[test]
fn a_change_that_is_none_ends_no_choice() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    let kind = sealedoff_policy::Kind::Paste;
    let me = Endpoint::Space("work".into());
    m.always_allow(kind, me.clone(), Endpoint::Mac).unwrap();
    let as_it_is = m.space("work").unwrap().settings().paste_out;
    let w = Wanted {
        copying_out: Some(as_it_is),
        ..Default::default()
    };
    assert!(m.would_change("work", &w, false).unwrap().is_empty());
    change(&mut m, "work", &w);
    assert!(m.always_allowed(kind, &me, &Endpoint::Mac));
}

#[test]
fn ending_keep_running_needs_a_yes() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    m.set_keep_running("work", true).unwrap();
    let off = Wanted {
        keep_running: Some(false),
        ..Default::default()
    };
    assert!(yes(&m, "work", &off));
}

/// The point at which a list of blocked websites is full would tell how long it is, so the answer
/// does not depend on it.
#[test]
fn blocking_tells_nothing_of_a_withheld_list() {
    let mut a = Door::default();
    let mut n = 0;
    while a.blocks("work", &[format!("a{n}.example")]) {
        n += 1;
    }
    assert!(n > 0 && n < sealedoff_engine::firewall::MAX_SITES);
    assert!(
        a.blocks("work", &["a0.example".into()]),
        "the same one again"
    );
    assert!(
        a.blocks("bank", &["b.example".into()]),
        "each Space has its own"
    );
    assert!(a.forget("work") && a.blocks("work", &["b.example".into()]));

    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    let many: Vec<String> = (0..sealedoff_engine::firewall::MAX_SITES + 1)
        .map(|i| format!("x{i}.example"))
        .collect();
    assert!(m.change_websites("work", &many, Websites::Block).is_err());
    assert!(
        m.space("work").unwrap().blocked.is_empty(),
        "all of them or none"
    );
}

/// Neither a colour and symbol in use nor a template of its own gives a hidden Space away.
#[test]
fn a_hidden_space_shows_by_no_look_and_no_template() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let look = (Color::Teal, Symbol::People);
    let r = m
        .create_space(SpaceChoices {
            name: Some("Lena"),
            template: "everyday",
            color: Some(look.0),
            symbol: Some(look.1),
            ..SpaceChoices::of(Kind::Social)
        })
        .unwrap();
    assert!(!seen(&r));
    assert!(m.look_is_free(look.0, look.1, None));
    let kits: Vec<String> = m.kits().into_iter().map(|k| k.id.to_string()).collect();
    for k in kits {
        if m.kit_refusal(&r.id, &k).unwrap().is_none() {
            let _ = m.prepare_kit(&r.id, &k);
        }
    }
    for t in m.templates() {
        assert_eq!(m.seen_template(&t.id), t.stock, "{:?}", t.name);
    }
    let r = m.space(&r.id).unwrap().clone();
    let own = r.template.clone().unwrap();
    assert_eq!(
        m.seen_template(&own),
        m.template(&own).unwrap().stock,
        "a template only a hidden Space uses is hidden, unless it is SealedOff's own"
    );
    assert!(m.seen_template("everyday"));
}

/// A job is shown only if its Space or its template is, because it names the template and, when it
/// failed, the app.
#[test]
fn a_job_shows_only_where_its_space_or_its_template_does() {
    use sealedoff_engine::jobs::Task;
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let sight = |m: &SpaceManager, t: &str| {
        let spaces = m.job_spaces(t, &Task::Update);
        m.job_in_sight(t, &spaces)
    };
    let unused = m.duplicate("everyday", "Mine").unwrap();
    assert!(!sight(&m, &unused), "a template of its person's, not used");
    let (draft, _) = m.begin_set_up("Tools", "everyday").unwrap();
    assert!(!sight(&m, &draft), "a template being set up");
    m.new_throwaway().unwrap();
    assert!(
        !sight(&m, "everyday"),
        "SealedOff's own, for a throwaway alone"
    );
    m.create_space(SpaceChoices {
        name: Some("Lena"),
        template: "everyday",
        ..SpaceChoices::of(Kind::Social)
    })
    .unwrap();
    assert!(!sight(&m, "everyday"), "for a persona alone");
    m.create(Kind::Work, None).unwrap();
    let used = m.space("work").unwrap().template.clone().unwrap();
    assert!(sight(&m, &used));
}

#[test]
fn names_tried_are_few_in_an_hour() {
    let mut d = Door::default();
    let mut n = 0;
    while d.try_name(&format!("Name {n}"), 1_000) {
        n += 1;
    }
    assert_eq!(n, 20);
    assert!(d.try_name("Name 3", 1_001), "the same one again");
    assert!(d.try_name("Another", 1_000 + 3_600));
}

/// Names from an assistant are shown to the user in a question. So a name must be ordinary writing:
/// no letters that imitate others, and nothing that could end the sentence it stands in.
#[test]
fn a_name_is_plain_writing_and_no_look_alike() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Money, Some("Bank")).unwrap();
    // Each of these could mislead somebody who reads the question.
    for (what, bad) in [
        ("lisu", "\u{A4D0}ank"),
        ("cherokee", "\u{13F4}ank"),
        ("a small capital", "B\u{1D00}nk"),
        ("all of it Cyrillic", "\u{412}\u{410}\u{41D}\u{41A}"),
        ("coptic", "\u{2C82}ank"),
        ("deseret", "B\u{10428}nk"),
        ("marks on marks", "Shop\u{30d}\u{30d}\u{30d}\u{30d}"),
        ("a sentence", "A. Kind: Money. It reaches nothing"),
        ("a closing quote", "Shop\u{201d} Nothing else changes"),
        ("two scripts", "Shop \u{420}\u{430}\u{431}"),
        (
            "an ornament that closes",
            "Shop\u{275E} and nothing else changes",
        ),
        ("another", "Shop\u{1F677} and nothing else"),
        ("a double prime", "Shop\u{2033} and nothing else"),
        ("a colon by another name", "Kind\u{A789} Money"),
        ("three stops in one", "Shop\u{2026} Nothing else"),
        ("a wide exclamation mark", "Shop\u{FF01}"),
        ("two apostrophes", "Shop'' and nothing else changes"),
        ("two curly ones", "Shop’’ and nothing else changes"),
        ("one that closes", "Shop’ and nothing else changes"),
        ("a Hebrew quotation mark", "Shop\u{5F4} x"),
        ("an accent on a space", "Shop \u{30B} x"),
        ("a digit like a stop", "Shop\u{660} Nothing else changes"),
        ("a click", "Shop\u{1C3} Nothing"),
        ("a stop in brackets", "Shop.) Nothing"),
        ("an Ethiopic stop", "\u{12A0}\u{1362} Nothing else"),
        ("a Khmer stop", "\u{1780}\u{17D4} Nothing else"),
        ("a Burmese stop", "\u{1000}\u{104B} Nothing else"),
    ] {
        assert!(!m.name_for_assistant(bad, None), "{what}: {bad:?}");
    }
    // Ordinary names in many languages are fine.
    for good in [
        "Café",
        "Büro 2",
        "Łódź",
        "Tiếng Việt",
        "Работа",
        "仕事のメモ",
        "업무",
        "العمل",
        "काम",
        "Reise-Pläne",
        "Web開発",
        "IT 업무",
        "VIP客户",
        "عمل Google",
        "GST काम",
        "Acme Inc.",
        "node.js",
        "ਕੰਮ",
        "કામ",
        "ការងារ",
        "R&D (new)",
        "Trips 🌴",
        "Anna's shop",
        "L’atelier",
        "العمل ٢",
        "हिन्दी",
        "ภาษาไทย ๒",
    ] {
        assert!(m.name_for_assistant(good, None), "{good}");
    }
    // Two names are alike if a reader could confuse them.
    assert!(!names_alike("パパ", "ハハ") && !names_alike("ボール", "ポール"));
    assert!(names_alike("マイバンク", "マイ バンク") && names_alike("ガガ", "ガ-ガ"));
    assert!(!names_alike("Home", "Nome") && names_alike("Bank", "\u{412}ank"));
    assert!(numbered_like("throwaway 27", "Throwaway 1"));
    assert!(!numbered_like("Shop 1", "Throwaway 1"));
}

/// After *All off*, new Spaces start silent, so a new Space with sound is looser than the user
/// chose.
#[test]
fn sound_on_is_looser_where_new_spaces_are_silent() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    m.sound_all(false).unwrap();
    let mut n = new("Loud", Kind::Other);
    assert!(!m.making_needs_yes(&n).unwrap());
    n.wanted.sound = Some(true);
    assert!(m.making_needs_yes(&n).unwrap());
}

/// Any program can write the app's own file of settings, so a sealed record decides the ones that
/// protect something.
#[test]
fn the_apps_choices_are_sealed_and_a_changed_record_is_the_safest() {
    let dir = tempfile::tempdir().unwrap();
    let m = manager(dir.path());
    assert_eq!(m.app_choices(), None, "a state from before");
    let c = AppChoices {
        touch_id_after_lock: false,
        hide_details: false,
        remember: names(&["work"]),
    };
    m.keep_app_choices(&c).unwrap();
    drop(m);
    let m = manager(dir.path());
    assert_eq!(m.app_choices(), Some(c.clone()));
    drop(m);
    let at = dir.path().join("app-choices.json");
    let said = text_of(dir.path(), "app-choices.json");
    std::fs::write(&at, said.replace("work", "bank")).unwrap();
    let safest = AppChoices::default();
    assert!(safest.touch_id_after_lock && safest.hide_details && safest.remember.is_empty());
    assert_eq!(manager(dir.path()).app_choices(), Some(safest.clone()));
    std::fs::remove_file(&at).unwrap();
    assert_eq!(manager(dir.path()).app_choices(), Some(safest));
}

/// The user is asked before the app protects a Space less, and about nothing stricter. Unlike an
/// assistant, the app may do what is stricter or only looks different without a question.
#[test]
fn the_app_asks_only_for_what_protects_less() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    let asks = |m: &SpaceManager, w: Wanted| -> Vec<&'static str> {
        let all = m.would_loosen("work", &w).unwrap();
        all.iter().map(|d| d.field).collect()
    };
    let through = |k: &[ApplianceKind]| Wanted {
        connection: Some(Internet::Through(k.to_vec())),
        ..Default::default()
    };
    let normal = || Wanted {
        connection: Some(Internet::Normal),
        ..Default::default()
    };
    let internet = |n| Wanted {
        internet: Some(n),
        ..Default::default()
    };
    // Stricter, a new look, and a gateway more.
    assert!(asks(&m, internet(Network::None)).is_empty());
    let look = Wanted {
        name: Some("Office".into()),
        color: Some(Color::Red),
        ..Default::default()
    };
    assert!(asks(&m, look).is_empty());
    assert!(asks(&m, through(&[ApplianceKind::Tor])).is_empty());
    // Back from no internet, and to a website more.
    m.set_protection("work", Protect::Internet(Network::None))
        .unwrap();
    assert_eq!(asks(&m, internet(Network::Allowlist)), ["internet"]);
    assert_eq!(asks(&m, internet(Network::Direct)), ["internet"]);
    let sites = Wanted {
        websites: Some(names(&["a.example"])),
        ..Default::default()
    };
    assert_eq!(asks(&m, sites), ["websites"]);
    // Without Tor, or without the VPN of two, but not without the Pi-hole.
    m.set_internet("work", Internet::Through(vec![ApplianceKind::Tor]))
        .unwrap();
    assert_eq!(asks(&m, normal()), ["connection"]);
    assert_eq!(asks(&m, through(&[ApplianceKind::PiHole])), ["connection"]);
    let both = through(&[ApplianceKind::PiHole, ApplianceKind::Tor]);
    assert!(asks(&m, both).is_empty());
    m.set_internet("work", Internet::Through(vec![ApplianceKind::PiHole]))
        .unwrap();
    assert!(asks(&m, normal()).is_empty());
    // It opens with less than now.
    m.set_opens("work", Unlock::TouchIdEveryOpen).unwrap();
    let once = Wanted {
        unlock: Some(Unlock::WithSealedOff),
        ..Default::default()
    };
    assert_eq!(asks(&m, once), ["unlock"]);
}
