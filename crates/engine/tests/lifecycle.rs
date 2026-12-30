// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests Spaces from the day they are made to the day they are deleted.
//!
//! That is their kind, name, look and apps, what is kept of them on the disk, and that a lock
//! closes every Space even when one of them fails.
//!
//! Where it fits:
//! - The code is in `src/create.rs`, `src/start.rs`, `src/stop.rs`, `src/look.rs` and
//!   `src/apps.rs`.

mod common;

use common::*;
use sealedoff_engine::devkeys::DevKeyStore;
use sealedoff_engine::kinds::Kind;
use sealedoff_engine::look::{Color, Symbol};
use sealedoff_engine::*;
use sealedoff_hypervisor::fake::FakeHypervisor;
use sealedoff_hypervisor::KeyStore;
use sealedoff_hypervisor::VmState;
use sealedoff_policy::Level;

/// A new Space gets its name, level, colour and symbol from its kind, and a second one of that name
/// is refused.
#[test]
fn a_space_comes_from_its_kind() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let money = m.create(Kind::Money, None).unwrap();
    assert_eq!(
        (
            money.name.as_str(),
            money.level().unwrap(),
            money.color,
            money.symbol
        ),
        (
            "Money",
            Level::LockedDown,
            Color::Magenta,
            Some(Symbol::Bank)
        )
    );
    let incognito = m.create(Kind::Incognito, None).unwrap();
    assert!(incognito.disposable);
    assert!(matches!(
        m.create(Kind::Money, None),
        Err(EngineError::SpaceNameTaken(_))
    ));
    let named = m.create(Kind::Work, Some("Client Acme")).unwrap();
    assert_eq!(named.id, "client-acme");
}

#[test]
fn a_new_space_skips_colours_in_use_but_never_takes_red() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let work = m.create(Kind::Work, None).unwrap();
    assert_eq!(
        (work.color, work.symbol),
        (Color::Blue, Some(Symbol::Briefcase))
    );
    // Work has blue, so the next Space of that kind gets the first free colour.
    let acme = m.create(Kind::Work, Some("Acme")).unwrap();
    assert_eq!(acme.color, Color::Teal);
    // When every colour but red is in use, a new Space shares its kind's colour rather than take
    // red.
    for (i, c) in [
        Color::Magenta,
        Color::Amber,
        Color::Green,
        Color::Violet,
        Color::Graphite,
    ]
    .into_iter()
    .enumerate()
    {
        m.create_space(SpaceChoices {
            name: Some(&format!("S{i}")),
            template: "everyday",
            color: Some(c),
            ..SpaceChoices::of(Kind::Other)
        })
        .unwrap();
    }
    assert_eq!(m.suggested_color(Kind::Personal), Color::Teal);
    // A colour that the user chooses may be in use already.
    let twin = m
        .create_space(SpaceChoices {
            name: Some("Twin"),
            template: "everyday",
            color: Some(Color::Blue),
            symbol: Some(Symbol::Leaf),
            ..SpaceChoices::of(Kind::Personal)
        })
        .unwrap();
    assert_eq!((twin.color, twin.symbol), (Color::Blue, Some(Symbol::Leaf)));
}

/// The id names the Space's files, so it stays when the name changes.
#[test]
fn a_space_changes_its_name_colour_and_symbol_but_keeps_its_id() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    m.create(Kind::Personal, None).unwrap();
    let r = m
        .set_look(
            "work",
            Some("  Acme "),
            Some(Color::Green),
            Some(Symbol::Globe),
        )
        .unwrap();
    assert_eq!(
        (r.id.as_str(), r.name.as_str(), r.color, r.symbol),
        ("work", "Acme", Color::Green, Some(Symbol::Globe))
    );
    assert!(matches!(
        m.set_look("work", Some("personal"), None, None),
        Err(EngineError::SpaceNameTaken(_))
    ));
    assert!(matches!(
        m.set_look("work", Some(""), None, None),
        Err(EngineError::SpaceName)
    ));
    // The old name is free again, but its id is not, so the new Space gets the next id.
    let w = m.create(Kind::Work, None).unwrap();
    assert_eq!((w.id.as_str(), w.name.as_str()), ("work-2", "Work"));
    // All of this is still there after a restart.
    drop(m);
    let m = manager(dir.path());
    assert_eq!(m.space("work").unwrap().name, "Acme");
    assert_eq!(m.space("work").unwrap().color, Color::Green);
}

/// Spaces can be named in any script. Each gets an id of its own, and names count as equal when a
/// reader would take them for the same.
#[test]
fn spaces_are_named_in_any_script() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    // One name in each of many scripts, and one of emoji alone: each Space gets an id in ASCII.
    let names = [
        "仕事",
        "銀行",
        "عمل",
        "בית",
        "काम",
        "งาน",
        "업무",
        "Работа",
        "Τράπεζα",
        "👨‍👩‍👧 🏳️‍🌈",
        "Büro",
    ];
    let mut ids = std::collections::HashSet::new();
    for n in names {
        let r = m.create(Kind::Work, Some(n)).unwrap();
        assert_eq!(r.name, n);
        assert!(!r.id.is_empty() && r.id.is_ascii(), "{n}: {}", r.id);
        assert!(ids.insert(r.id), "{n}: an id of its own");
    }
    // Capitals, combined accents and invisible marks make no new name.
    for same in ["BU\u{308}RO", "работа", "ΤΡΆΠΕΖΑ", "\u{200F}עבודה\u{200F}"] {
        let made = m.create(Kind::Work, Some(same));
        if same.contains("עבודה") {
            assert_eq!(made.unwrap().name, "עבודה", "a keyboard's marks go");
        } else {
            assert!(
                matches!(made, Err(EngineError::SpaceNameTaken(_))),
                "{same}"
            );
        }
    }
    // Renaming follows the same rules.
    assert!(matches!(
        m.set_look("space", Some("バ銀行"), None, None).map(|r| r.name),
        Ok(n) if n == "バ銀行"
    ));
    assert!(m.set_look("space", Some("बैंक"), None, None).is_ok());
    assert!(matches!(
        m.set_look("space", Some("업무"), None, None),
        Err(EngineError::SpaceNameTaken(_))
    ));
    drop(m);
    let m = manager(dir.path());
    assert_eq!(
        m.spaces().count(),
        names.len() + 1,
        "all there after a restart"
    );
}

/// A record with a hex colour gets the nearest named one, and its kind's symbol.
#[test]
fn records_from_before_named_colours_carry_over() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut m = manager(dir.path());
        m.create(Kind::Money, None).unwrap();
    }
    // Rewrite the record as an earlier version wrote it, with a hex colour and no symbol.
    rewrite(dir.path(), "spaces.json", |v| {
        v["money"]["color"] = "#A78BFA".into();
        v["money"].as_object_mut().unwrap().remove("symbol");
    });
    let mut m = manager(dir.path());
    assert!(
        m.take_distrusted().is_empty(),
        "sealed, so it is read as it is"
    );
    let r = m.space("money").unwrap();
    assert_eq!((r.color, r.symbol), (Color::Violet, Some(Symbol::Bank)));
    // It is written back with the colours' names only.
    let v: serde_json::Value = serde_json::from_str(&text_of(dir.path(), "spaces.json")).unwrap();
    assert_eq!(
        (v["money"]["color"].as_str(), v["money"]["symbol"].as_str()),
        (Some("violet"), Some("bank"))
    );
}

#[test]
fn a_running_space_is_watched_until_it_locks() {
    // The monitor watches every running Space, and only while it runs.
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Work, None).unwrap();
    let mon = m.monitor();
    assert!(mon.snapshot().is_empty());
    m.start("work").unwrap();
    mon.sample();
    mon.sample();
    let s = mon.snapshot();
    assert_eq!(s.len(), 1);
    assert_eq!(
        (s[0].key.as_str(), s[0].kind),
        ("space:work", sealedoff_engine::monitor::Kind::Space)
    );
    let size = m.size_of("work").unwrap();
    assert_eq!((s[0].cpus, s[0].memory_mb), size);
    assert_eq!(s[0].history.len(), 1);
    m.lock("work").unwrap();
    assert!(mon.snapshot().is_empty(), "a locked Space is not running");
}

/// A build that installs has all the steps; one with nothing to install neither fetches an index
/// nor seals a version.
#[test]
fn a_build_plans_its_steps() {
    use sealedoff_engine::templates::BuildRequest;
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let keys = |job: &sealedoff_engine::templates::BuildJob| -> Vec<&'static str> {
        job.steps().list().iter().map(|s| s.key).collect()
    };
    let install = m
        .prepare_build("everyday", BuildRequest::default())
        .unwrap();
    assert_eq!(
        keys(&install),
        ["start", "index", "packages", "languages", "apps", "seal"]
    );
    drop(install);
    m.build_failed("everyday", &EngineError::Build("test".into()));
    let empty = m.prepare_build("empty", BuildRequest::default()).unwrap();
    assert_eq!(
        keys(&empty),
        ["start", "apps"],
        "nothing to install: no index, no seal"
    );
}

/// Starts three Spaces, locks them all and deletes them, and checks that no key and no disk is
/// left.
#[test]
fn three_spaces_start_lock_and_wipe() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let ids: Vec<String> = [Kind::Work, Kind::Money, Kind::Incognito]
        .into_iter()
        .map(|k| m.create(k, None).unwrap().id)
        .collect();
    for id in &ids {
        m.start(id).unwrap();
        assert_eq!(m.state(id), VmState::Running);
    }
    m.lock_all().unwrap();
    for id in &ids {
        // Incognito forgets, so a lock pauses it.
        let want = if id == "incognito" {
            VmState::Paused
        } else {
            VmState::Stopped
        };
        assert_eq!(m.state(id), want, "{id}");
    }
    m.forget("incognito", throwaways::Ended::Forgotten).unwrap();
    for id in &ids {
        m.delete(id).unwrap();
        assert!(!dir
            .path()
            .join("keys")
            .join(format!("{id}.wrapped"))
            .exists());
        assert!(!dir
            .path()
            .join("volumes")
            .join(format!("{id}.top"))
            .exists());
    }
    assert_eq!(m.spaces().count(), 0);
}

#[test]
fn a_running_space_cannot_be_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let id = m.create(Kind::Work, None).unwrap().id;
    m.start(&id).unwrap();
    assert!(matches!(m.delete(&id), Err(EngineError::Running(_))));
}

#[test]
fn spaces_survive_a_restart_of_the_engine() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mut m = manager(dir.path());
        m.create(Kind::Work, None).unwrap();
        m.create(Kind::Money, None).unwrap();
    }
    let mut m = manager(dir.path());
    assert_eq!(
        m.spaces().map(|s| s.name.clone()).collect::<Vec<_>>(),
        ["Money", "Work"]
    );
    m.start("work").unwrap();
}

#[test]
fn space_accounts_follow_the_helper_naming() {
    assert_eq!(accounts::name("client-acme"), "_sealedoff_client_acme");
    assert_eq!(accounts::lookup_user("root"), Some((0, 0)));
    assert_eq!(accounts::lookup("no-such-space-xyz"), None);
}

#[test]
fn nothing_secret_is_written_in_the_state_file() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    m.create(Kind::Money, None).unwrap();
    let state = text_of(dir.path(), "spaces.json");
    assert!(state.contains("Money"));
    // Neither its key nor its wrapped key is there, as hexadecimal or as a list of numbers.
    let wrapped = std::fs::read(dir.path().join("keys/money.wrapped")).unwrap();
    let keys = DevKeyStore::open(dir.path()).unwrap();
    let opened = keys.unwrap(&wrapped, "look").unwrap();
    let key = &opened[opened.len() - 64..];
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    let list = |b: &[u8]| b.iter().map(u8::to_string).collect::<Vec<_>>().join(",");
    let bare: String = state.split_whitespace().collect();
    for secret in [&wrapped[..], key] {
        for part in secret.chunks_exact(16) {
            assert!(!bare.to_lowercase().contains(&hex(part)));
            assert!(!bare.contains(&list(part)));
        }
    }
}

/// A Space shows those apps of its template that are turned on in it. An app must be installed in
/// the template before it can be turned on, and only an app that is on can be started.
#[test]
fn apps_are_turned_on_per_space_from_the_template() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let work = m.create(Kind::Work, None).unwrap();
    assert_eq!(work.template.as_deref(), Some("everyday"));
    // Its template is not built yet, so its apps are turned on when it is.
    assert!(work.apps.is_empty() && work.fresh);
    assert!(matches!(
        m.set_app(&work.id, "firefox", true),
        Err(EngineError::NotInstalled { .. })
    ));
    // Development apps are built into every image.
    m.set_app(&work.id, "dev.sealedoff.probe-client", true)
        .unwrap();
    m.set_app(&work.id, "dev.sealedoff.probe-client", true)
        .unwrap();
    assert_eq!(
        m.space(&work.id).unwrap().apps,
        ["dev.sealedoff.probe-client"]
    );
    assert!(m
        .check_launch(&work.id, "dev.sealedoff.probe-client")
        .is_ok());
    assert!(matches!(
        m.check_launch(&work.id, "firefox"),
        Err(EngineError::AppOff { .. })
    ));
    m.set_app(&work.id, "dev.sealedoff.probe-client", false)
        .unwrap();
    assert!(m.space(&work.id).unwrap().apps.is_empty());
    // They are still on after the engine restarts.
    m.set_app(&work.id, "dev.sealedoff.probe-client", true)
        .unwrap();
    drop(m);
    let m = manager(dir.path());
    assert_eq!(
        m.space(&work.id).unwrap().apps,
        ["dev.sealedoff.probe-client"]
    );
    let ids: Vec<String> = m.templates().into_iter().map(|t| t.id).collect();
    assert_eq!(
        ids,
        ["everyday", "browser", "developer", "empty", "passwords"]
    );
    assert!(m
        .templates()
        .iter()
        .all(|t| t.stock && t.needs_build && t.apps.is_none()));
}

/// A Space keeps its home across starts, while its root is new every time. A Space made before
/// there were templates is refused, with a way to go on.
#[test]
fn a_space_has_a_kept_home_and_a_throwaway_root() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let id = m.create(Kind::Personal, None).unwrap().id;
    let vols = dir.path().join("volumes");
    assert!(vols.join(format!("{id}.top")).exists());
    m.start(&id).unwrap();
    assert!(
        vols.join(format!("{id}.root")).exists(),
        "the root layer exists while it runs"
    );
    m.lock(&id).unwrap();
    assert!(
        !vols.join(format!("{id}.root")).exists(),
        "and goes when it stops"
    );
    assert!(vols.join(format!("{id}.top")).exists());

    // A record from an earlier version, without a template.
    let state = dir.path().join("spaces.json");
    let mut json: serde_json::Value =
        serde_json::from_str(&text_of(dir.path(), "spaces.json")).unwrap();
    json[&id].as_object_mut().unwrap().remove("template");
    std::fs::write(&state, serde_json::to_vec(&json).unwrap()).unwrap();
    let mut m = manager(dir.path());
    assert!(matches!(m.start(&id), Err(EngineError::Legacy(_))));
    m.delete(&id).unwrap();
}

/// One Space whose VM can't be stopped does not keep the others open at a lock, and a Space that
/// forgets and can't be paused is ended rather than left running.
#[test]
fn lock_all_locks_every_space_even_when_one_fails() {
    let dir = tempfile::tempdir().unwrap();
    let hv = FakeHypervisor::default();
    let stuck = hv.stuck.clone();
    let mut m = manager_on(dir.path(), hv);
    let work = m.create(Kind::Work, None).unwrap().id;
    let personal = m.create(Kind::Personal, None).unwrap().id;
    let incognito = m.create(Kind::Incognito, None).unwrap();
    assert!(incognito.disposable);
    for id in [&work, &personal, &incognito.id] {
        m.start(id).unwrap();
    }
    // Incognito's VM process can't pause, and Work's can't stop. Spaces are locked in the order of
    // their names, so Incognito fails first, and the ones after it are locked all the same.
    stuck
        .lock()
        .unwrap()
        .extend([work.clone(), incognito.id.clone()]);
    assert!(m.lock_all().is_err(), "the failure is reported");
    for id in [&work, &personal, &incognito.id] {
        assert!(!m.is_running(id), "{id} still runs behind the lock");
    }
}

/// When the Mac locks, one Space that can't be stopped does not keep the other Spaces that ask
/// open, and the rest keep running.
#[test]
fn the_mac_s_lock_closes_every_asking_space_even_when_one_fails() {
    use sealedoff_policy::Unlock;
    let dir = tempfile::tempdir().unwrap();
    let hv = FakeHypervisor::default();
    let stuck = hv.stuck.clone();
    let mut m = manager_on(dir.path(), hv);
    let work = m.create(Kind::Work, None).unwrap().id;
    let money = m.create(Kind::Money, None).unwrap().id;
    let personal = m.create(Kind::Personal, None).unwrap().id;
    let incognito = m.create(Kind::Incognito, None).unwrap().id;
    m.set_opens(&personal, Unlock::TouchIdEveryOpen).unwrap();
    m.set_opens(&incognito, Unlock::TouchIdEveryOpen).unwrap();
    for id in [&work, &money, &personal, &incognito] {
        m.start(id).unwrap();
    }
    // Money can't be stopped and Incognito can't be paused. Both are closed anyway, and so is
    // Personal.
    stuck
        .lock()
        .unwrap()
        .extend([money.clone(), incognito.clone()]);
    assert!(m.close_asking(false).is_err(), "the failure is reported");
    for id in [&money, &personal, &incognito] {
        assert!(!m.is_running(id), "{id} still runs behind the lock");
    }
    assert!(
        m.is_running(&work),
        "a Space that opens with SealedOff stays open"
    );
}

#[test]
fn the_state_folder_is_the_owner_s_alone() {
    // Even if SEALEDOFF_STATE puts the folder in /tmp, other users must not be able to read the
    // keys or the records.
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state");
    std::fs::create_dir(&state).unwrap();
    std::fs::set_permissions(&state, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut m = manager(&state);
    m.create(Kind::Work, None).unwrap();
    for d in [state.clone(), state.join("keys"), state.join("volumes")] {
        let mode = std::fs::metadata(&d).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "{}", d.display());
    }
}

#[test]
fn a_space_named_like_a_throwaway_gets_its_own_account() {
    // A Space called "Throwaway-1" and throwaway 1 must not share the account
    // `_sealedoff_throwaway_1`.
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager(dir.path());
    let r = m.create(Kind::Other, Some("Throwaway-1")).unwrap();
    assert_eq!(r.id, "space-throwaway-1");
    assert_ne!(
        sealedoff_engine::accounts::name(&r.id),
        sealedoff_engine::accounts::name("throwaway_1")
    );
}

/// Whatever makes a start fail, no file is left that belongs only to a running Space.
#[test]
fn a_start_that_fails_leaves_no_files_of_a_run() {
    use sealedoff_hypervisor::{Capabilities, Hypervisor, PlatformError, Vm, VmSpec};
    /// A hypervisor that can't make any VM.
    struct NoVms;
    impl Hypervisor for NoVms {
        fn capabilities(&self) -> Capabilities {
            FakeHypervisor::default().capabilities()
        }
        fn create(&self, _: &VmSpec) -> Result<Box<dyn Vm>, PlatformError> {
            Err(PlatformError::Backend("no VM today".into()))
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager_on(dir.path(), NoVms);
    let work = m.create(Kind::Work, None).unwrap().id;
    let incognito = m.create(Kind::Incognito, None).unwrap().id;
    let volume = |name: String| dir.path().join("volumes").join(name);
    for id in [&work, &incognito] {
        assert!(m.start(id).is_err());
        assert!(!volume(format!("{id}.root")).exists(), "{id}: its root");
        assert!(!m.is_running(id));
    }
    assert!(m.volume_bytes(&work) > 0, "its home stays");
    assert_eq!(m.volume_bytes(&incognito), 0, "one that forgets has none");
    drop(m);
    let mut m = manager(dir.path());
    for id in [&work, &incognito] {
        m.start(id).unwrap();
    }
}
