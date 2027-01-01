// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests throwaways and the other Spaces that forget.
//!
//! A Space that forgets has a new home under a new key at every start. A throwaway also leaves no
//! record anywhere, and is as strict as the Space it was opened for.
//!
//! Where it fits:
//! - The code is in `src/throwaways.rs`, whose own tests go through every mix of settings.

mod common;

use common::*;
use sealedoff_engine::kinds::Kind;
use sealedoff_engine::*;
use sealedoff_hypervisor::VmState;
use sealedoff_policy::Level;

/// Follows Incognito through a start, a lock, a resume and its end.
#[test]
fn a_forgetting_space_never_writes_its_home_key_and_loses_its_home_when_it_stops() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let id = m.create(Kind::Incognito, None).unwrap().id;
    let keys = dir.path().join("keys");
    let top = dir.path().join("volumes").join(format!("{id}.top"));
    let before = std::fs::read(keys.join(format!("{id}.wrapped"))).unwrap();
    // Started, it has a new home, and the stored key has not changed.
    m.start(&id).unwrap();
    assert!(top.exists(), "its home exists while it runs");
    let home = testkit::content(&top);
    assert_eq!(
        std::fs::read(keys.join(format!("{id}.wrapped"))).unwrap(),
        before,
        "the new home's key is never written: the stored one is only the Touch ID gate"
    );
    // Locked, it is paused and keeps its home.
    m.lock(&id).unwrap();
    assert_eq!(m.state(&id), VmState::Paused, "a lock pauses it");
    assert!(top.exists(), "paused, not forgotten");
    m.start(&id).unwrap();
    assert_eq!(m.state(&id), VmState::Running, "unlocking resumes it");
    // Ended, its files are gone and the app is told once.
    m.forget(&id, throwaways::Ended::Closed).unwrap();
    assert_eq!(m.state(&id), VmState::Stopped);
    assert!(!top.exists(), "its home is gone when it stops");
    assert!(!dir
        .path()
        .join("volumes")
        .join(format!("{id}.root"))
        .exists());
    let ended = m.take_ended();
    assert_eq!(
        (ended.len(), ended[0].how, ended[0].throwaway),
        (1, throwaways::Ended::Closed, false)
    );
    assert!(m.take_ended().is_empty(), "each end is reported once");
    m.start(&id).unwrap();
    assert_ne!(
        testkit::content(&top),
        home,
        "the next start is a new, empty home under a new key"
    );
    assert!(m.space(&id).is_some(), "the Space itself stays");
}

#[test]
fn a_throwaway_is_numbered_starts_like_incognito_and_is_gone_without_a_trace() {
    // A throwaway has no stored key, is never saved, and its files are gone when it ends.
    use sealedoff_policy::Endpoint;
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    let incognito = m.create(Kind::Incognito, None).unwrap();
    m.set_level("incognito", Level::AskFirst).unwrap();
    // They are numbered from one, and take Incognito's level, template and apps as they are now.
    let one = m.new_throwaway().unwrap();
    let two = m.new_throwaway().unwrap();
    assert_eq!(
        (one.name.as_str(), two.name.as_str()),
        ("Throwaway 1", "Throwaway 2")
    );
    assert!(one.throwaway && one.disposable && m.is_throwaway(&one.id));
    assert_eq!(
        (one.level().unwrap(), one.template.clone(), one.apps.clone()),
        (
            Level::AskFirst,
            incognito.template.clone(),
            incognito.apps.clone()
        ),
        "it starts like Incognito as Incognito is now"
    );
    m.start(&one.id).unwrap();
    m.start(&two.id).unwrap();
    // Running, they are in no record and have no stored key.
    let state = text_of(dir.path(), "spaces.json");
    assert!(
        !state.contains("throwaway_") && !state.contains("Throwaway "),
        "never written to spaces.json"
    );
    assert!(
        !dir.path()
            .join("keys")
            .join(format!("{}.wrapped", one.id))
            .exists(),
        "no stored key, so no Touch ID"
    );
    // A crossing out of it is decided but leaves no line, and can't be always allowed.
    m.clipboard_offer(
        Endpoint::Space(one.id.clone()),
        vec!["text/plain;charset=utf-8".into()],
    );
    m.paste(&Endpoint::Space("work".into())).unwrap();
    assert!(m.activity(0).is_empty(), "no feed line about a throwaway");
    assert!(m
        .always_allow(
            sealedoff_policy::Kind::Paste,
            Endpoint::Space(one.id.clone()),
            Endpoint::Space("work".into()),
        )
        .is_err());
    // Locking pauses it, and closing its last window ends it.
    m.lock_all().unwrap();
    assert_eq!(m.state(&one.id), VmState::Paused);
    m.start(&one.id).unwrap();
    m.forget(&one.id, throwaways::Ended::AppQuit).unwrap();
    assert!(m.space(&one.id).is_none(), "gone from the list");
    assert_eq!(
        m.new_throwaway().unwrap().name,
        "Throwaway 1",
        "its number is free again"
    );
    m.delete("throwaway_1").unwrap();
    m.forget(&two.id, throwaways::Ended::Forgotten).unwrap();
    // Nothing in the state folder names it.
    for e in walk(dir.path()) {
        let name = e.to_string_lossy().into_owned();
        assert!(!name.contains("throwaway"), "left behind: {name}");
        if let Ok(text) = std::fs::read(&e) {
            assert!(
                !String::from_utf8_lossy(&text).contains("throwaway_")
                    && !String::from_utf8_lossy(&text).contains("Throwaway "),
                "{name} names a throwaway"
            );
        }
    }
}

#[test]
fn no_throwaway_starts_without_the_memory_for_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.set_free_memory(|| Some(512 << 20));
    assert!(matches!(
        m.new_throwaway(),
        Err(EngineError::NoMemory { free_mb: 512, .. })
    ));
    assert_eq!(m.spaces().count(), 0);
    m.set_free_memory(|| Some(64 << 30));
    m.new_throwaway().unwrap();
}

#[test]
fn what_a_crash_left_behind_is_swept_at_start() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut m = manager(dir.path());
        m.create(Kind::Incognito, None).unwrap();
        m.create(Kind::Work, None).unwrap();
        m.start("incognito").unwrap();
        let t = m.new_throwaway().unwrap();
        m.start(&t.id).unwrap();
        std::fs::create_dir_all(dir.path().join("logs")).unwrap();
        std::fs::write(dir.path().join("logs/throwaway_1.console.log"), "boot").unwrap();
        // The engine ends here without stopping anything, as in a crash.
        std::mem::forget(m);
    }
    let vol = dir.path().join("volumes");
    assert!(vol.join("incognito.top").exists() && vol.join("throwaway_1.top").exists());
    // The next start deletes what belonged to Spaces that forget, and nothing else.
    let m = manager(dir.path());
    assert!(
        !vol.join("incognito.top").exists(),
        "a forgetting home is swept"
    );
    assert!(!vol.join("throwaway_1.top").exists() && !vol.join("throwaway_1.root").exists());
    assert!(vol.join("work.top").exists(), "a kept home stays");
    assert!(m.space("throwaway_1").is_none());
    assert!(
        !dir.path().join("logs/throwaway_1.console.log").exists(),
        "its console log too"
    );
}

/// Turns forgetting on and off for an ordinary Space, both while it runs and while it is stopped.
#[test]
fn forget_when_closed_is_a_switch_on_any_space() {
    use sealedoff_engine::snapshots::Reason;
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Personal, None).unwrap();
    m.start("personal").unwrap();
    m.lock("personal").unwrap();
    assert_eq!(m.snapshots("personal").len(), 1);
    // Turned on: its snapshots are deleted now, and its files when it stops.
    assert!(m.set_forgets("personal", true).unwrap().disposable);
    assert!(m.snapshots("personal").is_empty());
    m.start("personal").unwrap();
    m.forget("personal", throwaways::Ended::Closed).unwrap();
    assert!(!dir.path().join("volumes/personal.top").exists());
    // Turned off while it runs: the home it has now is kept from here on.
    m.start("personal").unwrap();
    assert!(!m.set_forgets("personal", false).unwrap().disposable);
    m.lock("personal").unwrap();
    assert_eq!(
        m.state("personal"),
        VmState::Stopped,
        "an ordinary lock again"
    );
    let home = testkit::content(&dir.path().join("volumes/personal.top"));
    let mut m = manager(dir.path());
    m.start("personal").unwrap();
    m.lock("personal").unwrap();
    assert_eq!(
        testkit::content(&dir.path().join("volumes/personal.top")),
        home,
        "it opens with the stored key and keeps its home"
    );
    m.take_snapshot("personal", Reason::Manual).unwrap();
    // Turned off while it is stopped: it gets an empty home under a new stored key.
    m.set_forgets("personal", true).unwrap();
    m.set_forgets("personal", false).unwrap();
    m.start("personal").unwrap();
    // That links open in a throwaway is kept with the Space.
    m.set_links_to_throwaway("personal", true).unwrap();
    assert!(
        manager(dir.path())
            .space("personal")
            .unwrap()
            .links_to_throwaway
    );
    let t = m.new_throwaway().unwrap();
    assert!(matches!(
        m.set_forgets(&t.id, false),
        Err(EngineError::Throwaway(_))
    ));
}

#[test]
fn a_throwaway_gets_incognito_s_way_out_and_needs_memory_for_its_appliances() {
    use sealedoff_engine::appliances::{ApplianceKind, Internet, APPLIANCE_MEMORY_MB};
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Incognito, None).unwrap();
    let tor = Internet::Through(vec![ApplianceKind::Tor]);
    m.set_internet("incognito", tor.clone()).unwrap();
    let t = m.new_throwaway().unwrap();
    assert_eq!(t.internet, tor);
    // What *Automatic* gives Incognito on this computer.
    const INCOGNITO_MB: u64 = 2048;
    assert_eq!(m.size_of("incognito").unwrap().1, INCOGNITO_MB);
    let need = INCOGNITO_MB + 2 * APPLIANCE_MEMORY_MB;
    // With a little less memory than a Space, its firewall and its Tor gateway need, the throwaway is refused,
    // and the error says how much is needed.
    m.set_free_memory(|| Some((INCOGNITO_MB + 2 * APPLIANCE_MEMORY_MB - 1) << 20));
    match m.new_throwaway() {
        Err(EngineError::NoMemory { need_mb, .. }) => assert_eq!(need_mb, need),
        other => panic!("{other:?}"),
    }
}

/// A throwaway opened for a Space keeps that Space's protection. It has no internet if the Space
/// has none or uses a VPN, whose file is the Space's own; it goes through Tor if the Space does;
/// and it has the Space's stricter settings and websites. Only a few may be open for one Space at
/// once.
#[test]
fn a_throwaway_keeps_the_protection_of_the_space_it_was_opened_for() {
    use sealedoff_engine::appliances::{ApplianceKind, Internet};
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Incognito, None).unwrap();
    let work = m.create(Kind::Work, None).unwrap().id;
    let money = m.create(Kind::Money, None).unwrap().id;

    // Opened from the Mac with the button *New throwaway*, it has Incognito's protection.
    let plain = m.new_throwaway().unwrap();
    assert_eq!(plain.internet, Internet::Normal);

    m.set_internet(&work, Internet::Off).unwrap();
    assert_eq!(
        m.new_throwaway_for(Some(&work)).unwrap().internet,
        Internet::Off
    );

    m.set_internet(&work, Internet::Through(vec![ApplianceKind::Tor]))
        .unwrap();
    let t = m.new_throwaway_for(Some(&work)).unwrap();
    assert_eq!(
        t.internet,
        Internet::Through(vec![ApplianceKind::Tor]),
        "Tor stays Tor"
    );

    // Money is Locked down, so a throwaway opened for it is too, and reaches only Money's websites.
    let t = m.new_throwaway_for(Some(&money)).unwrap();
    assert_eq!(
        t.level().unwrap(),
        m.space(&money).unwrap().level().unwrap()
    );
    assert_eq!(t.allowlist, m.space(&money).unwrap().allowlist);

    // A throwaway for the airgapped Vault is airgapped, and one for Work also blocks what Work
    // blocks.
    let vault = m
        .create_space(SpaceChoices {
            name: Some("Vault"),
            template: "passwords",
            airgapped: true,
            ..SpaceChoices::of(Kind::Vault)
        })
        .unwrap()
        .id;
    let t = m.new_throwaway_for(Some(&vault)).unwrap();
    assert_eq!(t.internet, Internet::Airgapped);
    // It is airgapped, and also has what is stricter in Incognito, which lets no text out.
    let s = t.settings();
    assert_eq!(
        s,
        sealedoff_policy::Settings::airgapped().stricter(&plain.settings())
    );
    assert_eq!(s.paste_out, sealedoff_policy::Verdict::Block);
    m.block_site(&work, "ads.example.net").unwrap();
    let t = m.new_throwaway_for(Some(&work)).unwrap();
    assert!(t.blocked.contains(&"ads.example.net".to_string()));
    m.unblock_site(&work, "ads.example.net").unwrap();
    // Four may be open for Work, and three are open already.
    m.new_throwaway_for(Some(&work)).unwrap();
    assert!(matches!(
        m.new_throwaway_for(Some(&work)),
        Err(EngineError::TooManyThrowaways(_, 4))
    ));
}

/// If the user made Incognito looser, that loosens nothing that a throwaway takes over from the
/// Space it was opened for.
#[test]
fn a_throwaway_from_a_space_that_lets_nothing_out_lets_nothing_out() {
    use sealedoff_policy::{Network, Verdict};
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let incognito = m.create(Kind::Incognito, None).unwrap().id;
    let work = m.create(Kind::Work, None).unwrap().id;
    m.set_level(&incognito, Level::AskFirst).unwrap();
    m.set_protection(&incognito, Protect::Files(Verdict::Block))
        .unwrap();
    m.set_level(&work, Level::Everyday).unwrap();
    m.set_protection(&work, Protect::CopyOut(Verdict::Block))
        .unwrap();
    let t = m.new_throwaway_for(Some(&work)).unwrap().settings();
    assert_eq!((t.paste_out, t.files), (Verdict::Block, Verdict::Block));
    // This Incognito is stricter in one setting and looser in another: the list comes from Work,
    // the question from Incognito.
    m.set_level(&work, Level::Everyday).unwrap();
    m.set_protection(&work, Protect::Internet(Network::Allowlist))
        .unwrap();
    m.set_allowlist(&work, vec!["bank.example".into()]).unwrap();
    let t = m.new_throwaway_for(Some(&work)).unwrap();
    assert_eq!(t.settings().paste_out, Verdict::Ask);
    assert_eq!(t.settings().network, Network::Allowlist);
    assert_eq!(t.allowlist, ["bank.example"]);
}
