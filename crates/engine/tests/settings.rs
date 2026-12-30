// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests a Space's own settings, and how a change reaches a Space that runs.
//!
//! Where it fits:
//! - The code is in `src/protection.rs` and `src/record.rs`. What happens when a setting can't be
//!   saved is tested in `src/protection.rs`.

mod common;

use common::*;
use sealedoff_engine::devkeys::DevKeyStore;
use sealedoff_engine::kinds::Kind;
use sealedoff_engine::*;
use sealedoff_hypervisor::KeyStore;
use sealedoff_policy::Level;

#[test]
fn a_protection_level_changes_while_the_space_runs() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let id = m.create(Kind::Work, None).unwrap().id;
    // The Space is not running, so this is just the level it will start with.
    assert_eq!(m.set_level(&id, Level::LockedDown).unwrap(), Applied::Now);
    m.start(&id).unwrap();
    assert_eq!(m.set_level(&id, Level::Everyday).unwrap(), Applied::Now);
    // Going to No internet cuts the network now, and the device is gone at the next start.
    assert_eq!(
        m.set_level(&id, Level::NoInternet).unwrap(),
        Applied::NetworkDeviceOnNextStart
    );
    m.set_allowlist(&id, vec!["example.org".into()]).unwrap();
    m.lock(&id).unwrap();
    // Kept across an engine restart.
    let m = manager(dir.path());
    let r = m.space(&id).unwrap();
    assert_eq!(
        (r.level().unwrap(), r.allowlist.clone()),
        (Level::NoInternet, vec!["example.org".to_string()])
    );
    assert!(matches!(
        manager(dir.path()).set_level("nope", Level::LockedDown),
        Err(EngineError::NoSuchSpace(_))
    ));
}

#[test]
fn a_space_has_settings_of_its_own_and_one_change_moves_nothing_else() {
    // What a Space reaches, what may leave it and its sound are the Space's own settings; a level
    // only says what they start as.
    use sealedoff_policy::{Network, Unlock, Verdict};
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let id = m.create(Kind::Work, None).unwrap().id;
    let start = m.space(&id).unwrap().settings();
    assert_eq!(start, Level::AskFirst.settings());
    assert_eq!(
        m.set_protection(&id, Protect::Internet(Network::Allowlist))
            .unwrap(),
        Applied::Now
    );
    let s = m.space(&id).unwrap().settings();
    assert_eq!(s.network, Network::Allowlist);
    assert_eq!(
        (s.paste_out, s.files, s.sound, s.unlock),
        (start.paste_out, start.files, start.sound, start.unlock),
        "only its internet access changed"
    );
    assert_eq!(m.opens(&id).unwrap(), Unlock::WithSealedOff);
    assert_eq!(m.space(&id).unwrap().level(), None, "no level's preset");
    m.set_protection(&id, Protect::CopyOut(Verdict::Block))
        .unwrap();
    m.set_protection(&id, Protect::Files(Verdict::Allow))
        .unwrap();
    m.set_protection(&id, Protect::Sound(false)).unwrap();
    // The Space's sound follows at once.
    m.start(&id).unwrap();
    assert_eq!(
        m.set_protection(&id, Protect::Sound(true)).unwrap(),
        Applied::Now
    );
    // Going offline takes effect at once, and the Space's status and frame show it.
    assert_eq!(
        m.set_protection(&id, Protect::Internet(Network::None))
            .unwrap(),
        Applied::Now
    );
    assert_eq!(m.network_status(&id).state, appliances::NetState::Off);
    m.lock(&id).unwrap();
    // A Space that started offline has no network device, so coming online waits for its next
    // start.
    m.start(&id).unwrap();
    assert_eq!(
        m.set_protection(&id, Protect::Internet(Network::Direct))
            .unwrap(),
        Applied::NetworkDeviceOnNextStart
    );
    m.set_protection(&id, Protect::Internet(Network::None))
        .unwrap();
    m.lock(&id).unwrap();
    // Kept across an engine restart.
    let mut m = manager(dir.path());
    let s = m.space(&id).unwrap().settings();
    assert_eq!(
        (s.network, s.paste_out, s.files, s.sound),
        (Network::None, Verdict::Block, Verdict::Allow, true)
    );
    // "No internet" has one answer: an internet that was turned off in the older way reads as none,
    // and choosing an answer makes it the normal internet with that answer.
    m.set_protection(&id, Protect::Internet(Network::Direct))
        .unwrap();
    m.set_internet(&id, appliances::Internet::Off).unwrap();
    assert_eq!(m.space(&id).unwrap().settings().network, Network::None);
    m.set_protection(&id, Protect::Internet(Network::Allowlist))
        .unwrap();
    let r = m.space(&id).unwrap();
    assert_eq!(
        (r.settings().network, r.internet.clone()),
        (Network::Allowlist, appliances::Internet::Normal)
    );
    // A level that is applied by hand sets the whole preset again.
    m.set_level(&id, Level::Everyday).unwrap();
    assert_eq!(m.space(&id).unwrap().level(), Some(Level::Everyday));
    // An airgapped Space's settings never change.
    let vault = m
        .create_space(SpaceChoices {
            name: Some("Papers"),
            template: "passwords",
            airgapped: true,
            ..SpaceChoices::of(Kind::Other)
        })
        .unwrap()
        .id;
    assert!(matches!(
        m.set_protection(&vault, Protect::Sound(true)),
        Err(EngineError::Airgapped(_))
    ));
}

#[test]
fn a_record_from_before_its_own_settings_reads_its_level() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    m.create(Kind::Money, None).unwrap();
    // Records as an earlier version wrote them, with a level under its old or its new name. The
    // file itself is sealed, so the records are read here in the way the engine reads them.
    let v: serde_json::Value = serde_json::from_str(&text_of(dir.path(), "spaces.json")).unwrap();
    for (id, was, level) in [
        ("work", "Standard", Level::AskFirst),
        ("money", "LockedDown", Level::LockedDown),
    ] {
        let mut old = v[id].clone();
        let o = old.as_object_mut().unwrap();
        assert!(o.remove("protection").unwrap().is_object());
        o.insert("level".into(), was.into());
        let r: SpaceRecord = serde_json::from_value(old).unwrap();
        // Such a Space had no sound, and stays silent until its sound is turned on.
        let mut want = level.settings();
        want.sound = level == Level::AskFirst;
        assert_eq!(r.settings(), want, "{id}");
        // It is written back as settings, never as a level.
        let new = serde_json::to_value(&r).unwrap();
        assert!(new.get("level").is_none());
        assert_eq!(new["protection"], serde_json::to_value(want).unwrap());
    }
    assert_eq!(v["money"]["protection"]["paste_out"], "Block");
    assert_eq!(v["work"]["protection"]["sound"], true);
}

/// How a Space opens is written in sealed records under these words. With another word, every
/// existing record would read as changed.
#[test]
fn how_a_space_opens_keeps_its_saved_word() {
    use sealedoff_policy::Unlock;
    let w = serde_json::to_string(&Unlock::WithSealedOff).unwrap();
    assert_eq!(w, "\"withSealedOff\"");
    let r: Unlock = serde_json::from_str(&w).unwrap();
    assert_eq!(r, Unlock::WithSealedOff);
}

/// Only host names stay in a website list, whoever sets it, and also when an older record is read.
#[test]
fn a_website_list_keeps_only_host_names() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    let list = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let of = |m: &SpaceManager| m.spaces().next().unwrap().allowlist.clone();
    m.set_allowlist(
        "work",
        list(&["bank.example", ".example.com", "example.com.", "a..b.com"]),
    )
    .unwrap();
    assert_eq!(of(&m), ["bank.example"]);
    let many = (0..600).map(|i| format!("a{i}.example")).collect();
    assert!(m.set_allowlist("work", many).is_err());
    assert_eq!(of(&m), ["bank.example"]);

    drop(m);
    let key = DevKeyStore::open(dir.path()).unwrap().integrity_key();
    let root = sealed::StateRoot::open(dir.path(), key.ok().map(|k| *k));
    let sealed::Record::Trusted(b) = root.read("spaces.json") else {
        panic!("sealed")
    };
    let old = String::from_utf8(b)
        .unwrap()
        .replace("\"bank.example\"", "\".old.example\", \"bank.example\"");
    root.write("spaces.json", old.as_bytes()).unwrap();
    assert_eq!(of(&manager(dir.path())), ["bank.example"]);
}
