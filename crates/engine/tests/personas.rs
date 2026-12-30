// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests personas: Spaces of the kind Social, each for one side of the user online.
//!
//! A persona has a name to appear under, its websites and its own way to the internet. Two personas
//! must not be linked with each other, so a paste between them always asks.
//!
//! Where it fits:
//! - The code is in `src/personas.rs`; the rule for pastes is in the crate `sealedoff_policy`.

mod common;

use common::*;
use sealedoff_engine::kinds::Kind;
use sealedoff_engine::look::Color;
use sealedoff_engine::*;
use sealedoff_policy::Level;

/// A persona is a Space of the kind Social on the template Browser only, at Ask first. Its name,
/// its websites and its way to the internet are what the user answered.
#[test]
fn a_persona_is_a_space_of_its_own_with_who_it_is_its_sites_and_its_way_online() {
    use sealedoff_engine::appliances::{ApplianceKind, Internet};
    use sealedoff_engine::personas::{Who, TEMPLATE};
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();

    // A persona on the normal internet, with a known website and one of the user's own.
    let me = m
        .create_persona(
            "Me",
            Who::Me,
            None,
            &s(&["instagram", "example.social"]),
            None,
        )
        .unwrap();
    assert_eq!(
        (
            me.kind,
            me.level(),
            me.template.as_deref(),
            me.internet.clone()
        ),
        (
            Kind::Social,
            Some(Level::AskFirst),
            Some(TEMPLATE),
            Internet::Normal
        )
    );
    assert!(me.is_persona() && me.settings().persona);
    assert!(!m.space("work").unwrap().settings().persona);
    // What the user answered is in its record, and each website has its address.
    let part = m.persona_part(&me.id).unwrap();
    assert_eq!(part.who, Who::Me);
    assert_eq!(part.sites, s(&["instagram", "https://example.social/"]));
    assert_eq!(
        m.persona_site(&me.id, "instagram").unwrap(),
        "https://www.instagram.com/"
    );
    assert_eq!(
        m.persona_site(&me.id, "https://example.social/").unwrap(),
        "https://example.social/"
    );
    // Only a website that the user listed is ever opened by itself.
    assert!(m.persona_site(&me.id, "tiktok").is_err());
    assert!(m.persona_site(&me.id, "https://evil.example/").is_err());
    assert!(matches!(
        m.persona_site("work", "instagram"),
        Err(EngineError::NotAPersona(_))
    ));

    // A persona with a private name starts behind Tor. A second persona never gets a colour that is
    // in use, nor red.
    let owl = m
        .create_persona("Night Owl", Who::Private, Some(Color::Red), &[], None)
        .unwrap();
    assert_eq!(owl.internet, Internet::Through(vec![ApplianceKind::Tor]));
    assert_ne!(owl.color, Color::Red);
    assert_ne!(owl.color, me.color);
    assert!(m.shares_address_with(&me.id).is_empty());
    assert!(m.shares_address_with(&owl.id).is_empty());

    // Two personas on the normal internet both show the Mac's address, so each of them names the
    // other.
    let studio = m
        .create_persona("Studio Nord", Who::Brand, None, &s(&["linkedin"]), None)
        .unwrap();
    assert_eq!(m.shares_address_with(&me.id), ["Studio Nord"]);
    assert_eq!(m.shares_address_with(&studio.id), ["Me"]);
    m.set_internet(&studio.id, Internet::Through(vec![ApplianceKind::Tor]))
        .unwrap();
    assert!(m.shares_address_with(&me.id).is_empty());
    assert!(m.shares_address_with("work").is_empty(), "not a persona");

    // A persona that is to use a VPN is made with no internet, never with the normal way.
    let brand = m
        .create_persona("Client", Who::Brand, None, &[], Some(Internet::Off))
        .unwrap();
    assert_eq!(brand.internet, Internet::Off);
    assert!(m.shares_address_with(&brand.id).is_empty());
    // An airgapped persona, a bad website and a name that is taken are all refused, and nothing is
    // left half made.
    let before = m.spaces().count();
    assert!(m
        .create_persona("Sealed", Who::Me, None, &[], Some(Internet::Airgapped))
        .is_err());
    assert!(m
        .create_persona("Bad", Who::Me, None, &s(&["http://example.com"]), None)
        .is_err());
    assert!(m.create_persona("me", Who::Me, None, &[], None).is_err());
    assert_eq!(m.spaces().count(), before);

    assert_eq!(
        m.set_persona_sites(&me.id, &s(&["bluesky", "bluesky", "x"]))
            .unwrap(),
        s(&["bluesky", "x"])
    );
    assert!(m
        .set_persona_sites(&me.id, &s(&["ftp://x.example"]))
        .is_err());
    assert!(m.set_persona_sites("work", &[]).is_err());

    // All of it is in the record, and is read back after a restart.
    let m = manager(dir.path());
    let names: Vec<&str> = m.personas().iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["Client", "Me", "Night Owl", "Studio Nord"]);
    assert_eq!(m.persona_part(&me.id).unwrap().sites, s(&["bluesky", "x"]));
    assert_eq!(m.persona_part(&owl.id).unwrap().who, Who::Private);
    let made = m
        .activity(0)
        .into_iter()
        .filter(|e| e.key == "feed.persona.made")
        .count();
    assert_eq!(made, 4);
}

/// A paste between two personas asks every time, whatever the level. An "always allow" for it is
/// refused, and a record put at its safest keeps the rule.
#[test]
fn a_paste_between_two_personas_always_asks_and_is_never_allowed_for_good() {
    use sealedoff_engine::crossings::Paste;
    use sealedoff_engine::personas::Who;
    use sealedoff_policy::{Endpoint, Kind as Crossing};
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let a = m.create_persona("Me", Who::Me, None, &[], None).unwrap().id;
    let b = m
        .create_persona("Studio", Who::Brand, None, &[], None)
        .unwrap()
        .id;
    let work = m.create(Kind::Work, None).unwrap().id;
    for id in [&a, &b, &work] {
        m.set_level(id, Level::Everyday).unwrap();
    }
    let (ea, eb, ew) = (
        Endpoint::Space(a.clone()),
        Endpoint::Space(b.clone()),
        Endpoint::Space(work),
    );
    let text = || vec!["text/plain;charset=utf-8".to_string()];
    assert!(m.between_personas(&ea, &eb));
    assert!(!m.between_personas(&ea, &ea));
    assert!(!m.between_personas(&ea, &ew));
    assert!(!m.between_personas(&ea, &Endpoint::Mac));

    m.clipboard_offer(ea.clone(), text());
    let Paste::Ask { seq, .. } = m.paste(&eb).unwrap() else {
        panic!("persona → persona asks, even at Everyday")
    };
    assert!(m.paste_answer(seq, &eb, true).unwrap());
    // To another Space, a persona at Everyday behaves like any Space. To the Mac, it asks every
    // time.
    assert!(matches!(m.paste(&ew).unwrap(), Paste::Deliver { .. }));
    assert!(matches!(
        m.paste(&Endpoint::Mac).unwrap(),
        Paste::Ask { .. }
    ));
    assert!(matches!(
        m.always_allow(Crossing::Paste, ea.clone(), Endpoint::Mac),
        Err(EngineError::AsksEveryTime)
    ));

    assert!(matches!(
        m.always_allow(Crossing::Paste, ea.clone(), eb.clone()),
        Err(EngineError::BetweenPersonas)
    ));
    assert!(m.always_rules().is_empty());
    m.always_allow(Crossing::Paste, ea.clone(), ew.clone())
        .unwrap();
    // The next paste asks again, also after a restart.
    let mut m = manager(dir.path());
    m.clipboard_offer(ea.clone(), text());
    assert!(matches!(m.paste(&eb).unwrap(), Paste::Ask { .. }));
    // The grid on Advanced › Rules shows the same.
    let grid = m.crossing_grid(Crossing::Paste, &[ea.clone(), eb.clone()]);
    for (from, to, verdict) in grid {
        let want = if from == to {
            sealedoff_policy::Verdict::Allow
        } else {
            sealedoff_policy::Verdict::Ask
        };
        assert_eq!(verdict, want);
    }
    // Its record is not trusted, so it is put at its safest: it is still a persona, and now no
    // paste leaves it.
    let mut r = m.space(&a).unwrap().clone();
    r.persona = None;
    r.make_safest();
    assert!(r.settings().persona);
}
