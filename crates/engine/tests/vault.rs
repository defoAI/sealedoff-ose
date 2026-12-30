// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests the Vault, and airgapped Spaces in general.
//!
//! An airgapped Space has no network device and never gets one. The Vault is the one that the first
//! run makes, for passwords.
//!
//! Where it fits:
//! - The code is in `src/create.rs` and `src/record.rs`; how its copies reach the Mac is tested in
//!   `to_mac.rs`.

mod common;

use common::*;
use sealedoff_engine::kinds::Kind;
use sealedoff_engine::look::{Color, Symbol};
use sealedoff_engine::*;
use sealedoff_hypervisor::fake::FakeHypervisor;
use sealedoff_policy::Level;

#[test]
fn the_first_run_makes_an_airgapped_vault_once() {
    // A new state folder gets the Vault once and never again.
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let v = m.first_run().unwrap().expect("a Vault");
    assert_eq!(
        (
            v.name.as_str(),
            v.kind,
            v.level().unwrap(),
            v.color,
            v.symbol
        ),
        (
            "Vault",
            Kind::Vault,
            Level::NoInternet,
            Color::Green,
            Some(Symbol::Key)
        )
    );
    assert_eq!(v.template.as_deref(), Some("passwords"));
    assert!(v.airgapped());
    assert_eq!(v.settings(), sealedoff_policy::Settings::airgapped());
    assert!(m.first_run().unwrap().is_none(), "once");
    m.delete(&v.id).unwrap();
    drop(m);
    let mut m = manager(dir.path());
    assert!(
        m.first_run().unwrap().is_none(),
        "a deleted Vault stays deleted"
    );
    assert_eq!(m.spaces().count(), 0);
    // A folder that already had Spaces never gets one.
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    assert!(m.first_run().unwrap().is_none());
    assert_eq!(m.spaces().count(), 1);
}

/// Tries every way in which an airgapped Space could come online, and checks that its VM has no
/// network device.
#[test]
fn an_airgapped_space_never_gets_a_network() {
    use sealedoff_engine::appliances::{ApplianceKind, Internet, NetState};
    let dir = tempfile::tempdir().unwrap();
    let hv = FakeHypervisor::default();
    let specs = hv.specs.clone();
    let mut m = manager_on(dir.path(), hv);
    // The Vault's internet and level can't be changed.
    let v = m.first_run().unwrap().unwrap();
    for i in [
        Internet::Normal,
        Internet::Off,
        Internet::Through(vec![ApplianceKind::Tor]),
    ] {
        assert!(
            matches!(m.set_internet(&v.id, i), Err(EngineError::Airgapped(_))),
            "refused"
        );
    }
    assert!(matches!(
        m.set_level(&v.id, Level::AskFirst),
        Err(EngineError::Airgapped(_))
    ));
    assert!(m.space(&v.id).unwrap().airgapped(), "unchanged");
    // No Space can become airgapped later either.
    m.create(Kind::Work, None).unwrap();
    assert!(matches!(
        m.set_internet("work", Internet::Airgapped),
        Err(EngineError::AirgappedAtCreation)
    ));
    // A Space of any kind can be made airgapped, and one of the kind Vault need not be.
    let k = m
        .create_space(SpaceChoices {
            name: Some("Keys"),
            template: "empty",
            airgapped: true,
            ..SpaceChoices::of(Kind::Other)
        })
        .unwrap();
    assert!(k.airgapped() && k.level().unwrap() == Level::NoInternet);
    let o = m
        .create_space(SpaceChoices {
            name: Some("Notes"),
            template: "passwords",
            airgapped: false,
            ..SpaceChoices::of(Kind::Vault)
        })
        .unwrap();
    assert_eq!(o.internet, Internet::Normal, "airgapped only when asked");
    // The user can choose a level for a new Space, but an airgapped one is at No internet anyway.
    let chosen = m
        .create_space(SpaceChoices {
            name: Some("Desk"),
            template: "empty",
            start: Some(Level::LockedDown.settings()),
            ..SpaceChoices::of(Kind::Work)
        })
        .unwrap();
    assert_eq!(
        chosen.level().unwrap(),
        Level::LockedDown,
        "the level chosen, not Work's own"
    );
    let sealed = m
        .create_space(SpaceChoices {
            name: Some("Papers"),
            template: "empty",
            airgapped: true,
            start: Some(Level::Everyday.settings()),
            ..SpaceChoices::of(Kind::Other)
        })
        .unwrap();
    assert!(sealed.airgapped() && sealed.level().unwrap() == Level::NoInternet);
    // Started, it has no network device, no connections and nothing to record.
    m.start(&v.id).unwrap();
    let spec = specs.lock().unwrap().last().cloned().unwrap();
    assert_eq!(spec.space, v.id);
    assert!(
        !spec
            .devices
            .iter()
            .any(|d| matches!(d, sealedoff_hypervisor::Device::BrokerNet)),
        "no network device: {:?}",
        spec.devices
    );
    assert_eq!(m.network_status(&v.id).state, NetState::Airgapped);
    let net = m.connections(&v.id).unwrap();
    assert!(net.none && net.connections.is_empty());
    assert!(m.start_record(&v.id, &dir.path().join("x.pcap")).is_err());
    m.lock(&v.id).unwrap();
}

/// Passwords are copied out of the Vault all the time, so a paste of one asks nothing. Text and
/// files that go in ask, and so do files that come out.
#[test]
fn a_copy_out_of_the_vault_pastes_without_a_question_and_what_comes_in_asks() {
    use sealedoff_engine::crossings::Paste;
    use sealedoff_policy::Endpoint;
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let v = m.first_run().unwrap().unwrap();
    m.create(Kind::Personal, None).unwrap();
    let (vault, personal) = (
        Endpoint::Space(v.id.clone()),
        Endpoint::Space("personal".into()),
    );
    let text = vec!["text/plain;charset=utf-8".to_string()];
    m.clipboard_offer(vault.clone(), text.clone());
    assert!(matches!(m.paste(&personal).unwrap(), Paste::Deliver { .. }));
    m.clipboard_offer(personal.clone(), text.clone());
    assert!(matches!(m.paste(&vault).unwrap(), Paste::Ask { .. }));
    m.clipboard_offer(Endpoint::Mac, text);
    assert!(matches!(m.paste(&vault).unwrap(), Paste::Ask { .. }));
    let files_in = m.file_crossing(&Endpoint::Mac, &vault).verdict;
    let files_out = m.file_crossing(&vault, &Endpoint::Mac).verdict;
    assert_eq!(
        (files_in, files_out),
        (
            sealedoff_policy::Verdict::Ask,
            sealedoff_policy::Verdict::Ask
        )
    );
}
