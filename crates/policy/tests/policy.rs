// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks that the protection levels do what docs/product-requirements.md promises.
//!
//! Where it fits:
//! - Tests `src/lib.rs`. The rules for devices have their tests in `src/devices.rs`.

use sealedoff_policy::*;

/// Makes the endpoint for a Space.
fn space(name: &str) -> Endpoint {
    Endpoint::Space(name.into())
}

#[test]
fn the_presets_match_the_requirements_table() {
    use Verdict::*;
    let row = |l: Level| {
        let s = l.settings();
        (
            s.network,
            s.paste_in,
            s.paste_out,
            s.files,
            s.sound,
            s.unlock,
        )
    };
    assert_eq!(
        row(Level::Everyday),
        (
            Network::Direct,
            Allow,
            Allow,
            Allow,
            true,
            Unlock::WithSealedOff
        )
    );
    assert_eq!(
        row(Level::AskFirst),
        (
            Network::Direct,
            Allow,
            Ask,
            Ask,
            true,
            Unlock::WithSealedOff
        )
    );
    assert_eq!(
        row(Level::LockedDown),
        (
            Network::Allowlist,
            Allow,
            Block,
            Ask,
            true,
            Unlock::TouchIdEveryOpen
        )
    );
    assert_eq!(
        row(Level::NoInternet),
        (
            Network::None,
            Allow,
            Block,
            Ask,
            true,
            Unlock::TouchIdEveryOpen
        )
    );
}

#[test]
fn a_space_that_asks_closes_with_the_mac() {
    assert!(!Unlock::WithSealedOff.closes_with_mac());
    assert!(Unlock::TouchIdEveryOpen.closes_with_mac());
    assert!(Unlock::OwnPassword.closes_with_mac());
    // Of the levels, Everyday and Ask first stay open when the Mac locks, and the stricter ones
    // close.
    for l in [Level::Everyday, Level::AskFirst] {
        assert!(!l.settings().unlock.closes_with_mac(), "{l:?}");
    }
    for l in [Level::LockedDown, Level::NoInternet] {
        assert!(l.settings().unlock.closes_with_mac(), "{l:?}");
    }
    assert!(Settings::airgapped().unlock.closes_with_mac());
}

/// Only a Space that opens with SealedOff may keep running.
#[test]
fn only_a_space_that_opens_with_sealedoff_may_keep_running() {
    assert!(Unlock::WithSealedOff.may_keep_running());
    assert!(!Unlock::TouchIdEveryOpen.may_keep_running());
    assert!(!Unlock::OwnPassword.may_keep_running());
    assert!(!Settings::airgapped().unlock.may_keep_running());
}

#[test]
fn nothing_leaves_a_locked_down_space_by_paste() {
    let money = Level::LockedDown.settings();
    let work = Level::Everyday.settings();
    let d = crossing(
        Kind::Paste,
        (&space("Money"), Some(&money)),
        (&space("Work"), Some(&work)),
        &Rules::default(),
    );
    assert_eq!(d.verdict, Verdict::Block);
    assert_eq!(d.feed, "feed.paste.blocked");
    // Text does not reach the Mac either.
    let d = crossing(
        Kind::Paste,
        (&space("Money"), Some(&money)),
        (&Endpoint::Mac, None),
        &Rules::default(),
    );
    assert_eq!(d.verdict, Verdict::Block);
}

#[test]
fn pasting_into_a_locked_down_space_is_allowed() {
    let money = Level::LockedDown.settings();
    let d = crossing(
        Kind::Paste,
        (&Endpoint::Mac, None),
        (&space("Money"), Some(&money)),
        &Rules::default(),
    );
    assert_eq!(d.verdict, Verdict::Allow);
}

#[test]
fn ask_first_asks_before_text_leaves_and_always_allow_remembers() {
    let work = Level::AskFirst.settings();
    let personal = Level::AskFirst.settings();
    let mut rules = Rules::default();
    let from = (&space("Work"), Some(&work));
    let to = (&space("Personal"), Some(&personal));
    assert_eq!(
        crossing(Kind::Paste, from, to, &rules).verdict,
        Verdict::Ask
    );
    rules.always_allow(Kind::Paste, space("Work"), space("Personal"));
    assert_eq!(
        crossing(Kind::Paste, from, to, &rules).verdict,
        Verdict::Allow
    );
    // The rule holds for that direction only.
    assert_eq!(
        crossing(Kind::Paste, to, from, &rules).verdict,
        Verdict::Ask
    );
}

#[test]
fn always_allow_never_lifts_a_block() {
    let money = Level::LockedDown.settings();
    let work = Level::Everyday.settings();
    let mut rules = Rules::default();
    rules.always_allow(Kind::Paste, space("Money"), space("Work"));
    let d = crossing(
        Kind::Paste,
        (&space("Money"), Some(&money)),
        (&space("Work"), Some(&work)),
        &rules,
    );
    assert_eq!(d.verdict, Verdict::Block);
}

#[test]
fn files_ask_unless_both_sides_are_everyday() {
    let r = Level::Everyday.settings();
    let s = Level::LockedDown.settings();
    let none = Rules::default();
    assert_eq!(
        crossing(
            Kind::File,
            (&space("A"), Some(&r)),
            (&space("B"), Some(&r)),
            &none
        )
        .verdict,
        Verdict::Allow
    );
    assert_eq!(
        crossing(
            Kind::File,
            (&space("A"), Some(&r)),
            (&space("B"), Some(&s)),
            &none
        )
        .verdict,
        Verdict::Ask
    );
    assert_eq!(
        crossing(
            Kind::File,
            (&Endpoint::Mac, None),
            (&space("B"), Some(&s)),
            &none
        )
        .verdict,
        Verdict::Ask
    );
}

#[test]
fn settings_know_their_preset_and_how_guarded_they_are() {
    // Every level's settings are recognised as its preset, and changed ones are not.
    for l in Level::ALL {
        assert_eq!(l.settings().preset(), Some(l));
    }
    let guards: Vec<u8> = Level::ALL.iter().map(|l| l.settings().guard()).collect();
    assert_eq!(guards, [0, 1, 2, 3]);
    let mut s = Level::AskFirst.settings();
    s.network = Network::Allowlist;
    assert_eq!(s.preset(), None, "its own mix is no level's preset");
    assert_eq!(s.guard(), 2);
    s.network = Network::Direct;
    s.paste_out = Verdict::Block;
    assert_eq!(s.guard(), 1);
    assert!(!Settings::airgapped().sound);
}

#[test]
fn an_advanced_edit_overrides_one_value() {
    let mut s = Level::LockedDown.settings();
    s.paste_out = Verdict::Ask;
    let d = crossing(
        Kind::Paste,
        (&space("Money"), Some(&s)),
        (&Endpoint::Mac, None),
        &Rules::default(),
    );
    assert_eq!(d.verdict, Verdict::Ask);
}

#[test]
fn a_space_with_no_settings_is_never_decided_as_the_mac() {
    // A Space was deleted between the question and the answer.
    let gone = Endpoint::Space("gone".into());
    let work = Level::Everyday.settings();
    for kind in [Kind::File, Kind::Paste] {
        let d = crossing(
            kind,
            (&gone, None),
            (&Endpoint::Mac, None),
            &Rules::default(),
        );
        assert_eq!(d.verdict, Verdict::Block, "{kind:?} from an unknown Space");
        let d = crossing(
            kind,
            (&Endpoint::Mac, None),
            (&gone, None),
            &Rules::default(),
        );
        assert_eq!(d.verdict, Verdict::Block, "{kind:?} into an unknown Space");
        let d = crossing(
            kind,
            (&Endpoint::Mac, None),
            (&Endpoint::Space("w".into()), Some(&work)),
            &Rules::default(),
        );
        assert_eq!(d.verdict, Verdict::Allow, "{kind:?} into an Everyday Space");
    }
}

#[test]
fn links_go_to_a_throwaway_only_by_rule_and_only_for_the_web() {
    assert_eq!(link(false, "https://example.com"), LinkTarget::Here);
    assert_eq!(link(true, "https://example.com"), LinkTarget::NewThrowaway);
    assert_eq!(link(true, "HTTP://example.com"), LinkTarget::NewThrowaway);
    assert_eq!(link(true, "mailto:a@b.c"), LinkTarget::Here);
    assert_eq!(link(true, "file:///etc/passwd"), LinkTarget::Here);
    assert_eq!(link(true, "no scheme"), LinkTarget::Here);
}

#[test]
fn a_file_into_a_throwaway_is_asked_unless_files_may_not_leave() {
    for level in [
        Level::Everyday,
        Level::AskFirst,
        Level::LockedDown,
        Level::NoInternet,
    ] {
        let d = file_to_throwaway(&level.settings());
        let want = if level.settings().files == Verdict::Block {
            Verdict::Block
        } else {
            Verdict::Ask
        };
        assert_eq!(d.verdict, want, "{level:?}");
    }
    let mut s = Level::Everyday.settings();
    s.files = Verdict::Block;
    assert_eq!(file_to_throwaway(&s).verdict, Verdict::Block);
    s.files = Verdict::Allow;
    assert_eq!(file_to_throwaway(&s).verdict, Verdict::Ask, "never silent");
}

#[test]
fn what_comes_into_an_airgapped_space_asks_and_a_copy_goes_out_freely() {
    let vault = Settings::airgapped();
    let personal = Level::AskFirst.settings();
    let money = Level::LockedDown.settings();
    let r = Rules::default();
    let paste = |from: (&Endpoint, Option<&Settings>), to: (&Endpoint, Option<&Settings>)| {
        crossing(Kind::Paste, from, to, &r).verdict
    };
    let (v, p, m, mac) = (
        space("vault"),
        space("personal"),
        space("money"),
        Endpoint::Mac,
    );
    assert_eq!(
        paste((&p, Some(&personal)), (&v, Some(&vault))),
        Verdict::Ask
    );
    assert_eq!(paste((&mac, None), (&v, Some(&vault))), Verdict::Ask);
    assert_eq!(
        paste((&v, Some(&vault)), (&p, Some(&personal))),
        Verdict::Allow
    );
    assert_eq!(
        paste((&v, Some(&vault)), (&m, Some(&money))),
        Verdict::Allow
    );
    // Every app on the Mac can read the Mac's clipboard, so that asks.
    assert_eq!(paste((&v, Some(&vault)), (&mac, None)), Verdict::Ask);
    // A Locked down Space never lets text out, not even to an airgapped one.
    assert_eq!(
        paste((&m, Some(&money)), (&v, Some(&vault))),
        Verdict::Block
    );
    let file = |from: (&Endpoint, Option<&Settings>), to: (&Endpoint, Option<&Settings>)| {
        crossing(Kind::File, from, to, &r).verdict
    };
    assert_eq!(file((&mac, None), (&v, Some(&vault))), Verdict::Ask);
    assert_eq!(file((&v, Some(&vault)), (&mac, None)), Verdict::Ask);
    assert_eq!(vault.network, Network::None);
    assert_eq!(vault.clipboard_clears_after, Some(30));
    for l in [
        Level::Everyday,
        Level::AskFirst,
        Level::LockedDown,
        Level::NoInternet,
    ] {
        assert_eq!(l.settings().clipboard_clears_after, None, "{l:?}");
    }
}

#[test]
fn to_the_mac_every_space_asks_until_a_rule_and_some_ask_for_ever() {
    let (work, mac) = (Endpoint::Space("work".into()), Endpoint::Mac);
    let verdict = |s: Option<&Settings>, r: &Rules| {
        crossing(Kind::Paste, (&work, s), (&mac, None), r).verdict
    };
    let none = Rules::default();
    let mut yes = Rules::default();
    yes.always_allow(Kind::Paste, work.clone(), mac.clone());
    for level in [Level::Everyday, Level::AskFirst] {
        let s = level.settings();
        assert_eq!(verdict(Some(&s), &none), Verdict::Ask, "{level:?}");
        assert_eq!(verdict(Some(&s), &yes), Verdict::Allow, "{level:?}");
    }
    let blocked = Level::LockedDown.settings();
    assert_eq!(verdict(Some(&blocked), &yes), Verdict::Block);
    let everyday = Level::Everyday.settings();
    for s in [
        Settings::airgapped(),
        Settings {
            persona: true,
            ..everyday
        },
        Settings {
            mac_asks: true,
            ..everyday
        },
    ] {
        assert_eq!(verdict(Some(&s), &yes), Verdict::Ask, "{s:?}");
    }
    assert_eq!(verdict(None, &yes), Verdict::Block, "a Space nobody knows");
}

/// Returns the settings of a persona of this level.
fn persona(level: Level) -> Settings {
    Settings {
        persona: true,
        ..level.settings()
    }
}

/// This is the one crossing that could undo the purpose of personas.
#[test]
fn a_paste_between_two_personas_asks_at_every_level_and_no_rule_lifts_it() {
    let (a, b, work, mac) = (
        space("me"),
        space("night-owl"),
        space("work"),
        Endpoint::Mac,
    );
    let mut rules = Rules::default();
    rules.always_allow(Kind::Paste, a.clone(), b.clone());
    for from in [Level::Everyday, Level::AskFirst] {
        for to in [
            Level::Everyday,
            Level::AskFirst,
            Level::LockedDown,
            Level::NoInternet,
        ] {
            let d = crossing(
                Kind::Paste,
                (&a, Some(&persona(from))),
                (&b, Some(&persona(to))),
                &rules,
            );
            assert_eq!(d.verdict, Verdict::Ask, "{from:?} → {to:?}");
            assert_eq!(d.feed, "feed.paste.asked");
        }
    }
    // A level that lets nothing out also blocks a paste to another persona.
    let d = crossing(
        Kind::Paste,
        (&a, Some(&persona(Level::LockedDown))),
        (&b, Some(&persona(Level::Everyday))),
        &rules,
    );
    assert_eq!(d.verdict, Verdict::Block);
    // This is only so between two personas: between a persona and another Space or the Mac, the
    // usual rules apply.
    let everyday = Level::Everyday.settings();
    let p = persona(Level::Everyday);
    let none = Rules::default();
    for (from, to) in [
        ((&a, Some(&p)), (&work, Some(&everyday))),
        ((&work, Some(&everyday)), (&a, Some(&p))),
        ((&mac, None), (&a, Some(&p))),
    ] {
        assert_eq!(
            crossing(Kind::Paste, from, to, &none).verdict,
            Verdict::Allow
        );
    }
    // Within one persona, a paste is always allowed.
    assert_eq!(
        crossing(Kind::Paste, (&a, Some(&p)), (&a, Some(&p)), &none).verdict,
        Verdict::Allow
    );
    // Files between personas follow their settings; a picture is cleaned of its hidden data on the
    // way.
    assert_eq!(
        crossing(Kind::File, (&a, Some(&p)), (&b, Some(&p)), &none).verdict,
        Verdict::Allow
    );
    assert!(between_personas(Some(&p), Some(&p)));
    assert!(!between_personas(Some(&p), Some(&everyday)));
    assert!(!between_personas(Some(&p), None));
}
