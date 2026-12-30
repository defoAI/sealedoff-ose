// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests Mac Spaces: making, setting up, starting, shutting down and deleting them.
//!
//! A Mac Space is a whole macOS in one window. It differs from other Spaces in several ways: there
//! may be two at most, it is asked to shut down before it is stopped, and its NVRAM is checked at
//! each start because nothing else shows whether it was changed.
//!
//! Where it fits:
//! - The code is in `src/macs.rs`. The install of macOS is played by the fake hypervisor.

mod common;

use sealedoff_engine::kinds::Kind;
use sealedoff_engine::look::{Color, Symbol};
use sealedoff_engine::*;
use sealedoff_hypervisor::fake::{FakeHypervisor, FAKE_HARDWARE_MODEL};
use sealedoff_hypervisor::{Device, VmState, WindowLook};
use sealedoff_policy::Level;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

/// Opens an engine that asks for no free room for an install and does not wait long for a shutdown.
fn manager_on(dir: &Path, hv: FakeHypervisor) -> SpaceManager {
    let mut m = common::manager_on(dir, hv);
    m.set_mac_room(0, 0);
    m.set_mac_shutdown_wait(Duration::from_millis(300));
    m
}

fn set_up(m: &mut SpaceManager, id: &str) -> Result<(), EngineError> {
    let steps = m.mac_setup_steps(id)?;
    m.set_up_mac(id, steps, &AtomicBool::new(false))
}

/// Returns a look for the window of a Mac Space.
fn look() -> WindowLook {
    WindowLook {
        name: "Studio".into(),
        symbol: "laptopcomputer".into(),
        light: [1, 2, 3],
        dark: [4, 5, 6],
        forgets: false,
        note: "Nothing crosses in or out of this Mac yet".into(),
        front: true,
    }
}

/// Takes a Mac Space through its whole life, and checks what each of its two VMs was given.
#[test]
fn a_mac_is_made_set_up_opened_and_shut_down_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let hv = FakeHypervisor::default();
    let (specs, shown) = (hv.specs.clone(), hv.shown.clone());
    let mut m = manager_on(dir.path(), hv);
    // Made, it can't be started before macOS is installed.
    let r = m.create_mac(Some("Studio"), None, None).unwrap();
    assert_eq!(
        (
            r.kind,
            r.level().unwrap(),
            r.color,
            r.symbol,
            r.template.as_deref()
        ),
        (
            Kind::Mac,
            Level::Everyday,
            Color::Graphite,
            Some(Symbol::Laptop),
            None
        )
    );
    let mac = r.mac.clone().unwrap();
    assert!(!mac.ready());
    assert!(matches!(
        m.start("studio"),
        Err(EngineError::MacNotSetUp(_))
    ));

    // The set-up installs macOS, and records the machine's identity and its NVRAM.
    set_up(&mut m, "studio").unwrap();
    let mac = m.space("studio").unwrap().mac.clone().unwrap();
    assert!(mac.ready());
    assert_eq!(mac.identity.unwrap().hardware_model, FAKE_HARDWARE_MODEL);
    assert_eq!(mac.macos.as_deref(), Some("27.0 (FAKE27)"));
    assert!(
        mac.nvram_sha256.is_some(),
        "its NVRAM is recorded as the install left it"
    );
    // The VM for the install has its disk, and nothing to see or to reach; the framework itself
    // reaches Apple.
    let install = specs.lock().unwrap().last().cloned().unwrap();
    assert_eq!(install.devices.len(), 1);
    assert!(matches!(install.devices[0], Device::Disk { .. }));
    assert!(install.mac.as_ref().unwrap().install_from.is_some());

    // Started, it boots its own disk.
    m.start("studio").unwrap();
    assert_eq!(m.state("studio"), VmState::Running);
    let boot = specs.lock().unwrap().last().cloned().unwrap();
    let mac_spec = boot.mac.clone().unwrap();
    assert!(mac_spec.install_from.is_none() && mac_spec.identity.is_some());
    // A Mac Space's VM has a disk, the broker's network, a display, a keyboard and trackpad, and
    // sound. It has no console, no vsock and no shared memory, because nothing of SealedOff's runs
    // inside it (VM-2).
    for d in [
        Device::BrokerNet,
        Device::Display,
        Device::Input,
        Device::Audio,
    ] {
        assert!(boot.devices.contains(&d), "{d:?}");
    }
    for d in [Device::Console, Device::Vsock] {
        assert!(!boot.devices.contains(&d), "{d:?}");
    }
    assert!(!boot
        .devices
        .iter()
        .any(|d| matches!(d, Device::SharedMemory { .. })));

    // Its window is shown.
    m.show_mac("studio", &look()).unwrap();
    assert_eq!(shown.lock().unwrap().last().unwrap().0, "studio");

    m.lock("studio").unwrap();
    assert_eq!(m.state("studio"), VmState::Stopped);
    assert!(!m.is_running("studio"));
    // At the lock, a snapshot of its one disk is taken, as for any Space.
    assert_eq!(m.snapshots("studio").len(), 1);
}

#[test]
fn two_macs_at_most_and_the_message_names_them() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager_on(dir.path(), FakeHypervisor::default());
    for name in ["Studio", "Xcode Beta", "Third"] {
        let id = m.create_mac(Some(name), None, None).unwrap().id;
        set_up(&mut m, &id).unwrap();
    }
    m.start("studio").unwrap();
    m.start("xcode-beta").unwrap();
    match m.start("third") {
        Err(EngineError::TwoMacs(names)) => {
            assert_eq!(names, ["Studio", "Xcode Beta"]);
        }
        other => panic!("{other:?}"),
    }
    // A Linux Space never has to wait because of the Macs.
    m.create_on(Kind::Work, None, "everyday").unwrap();
    m.lock("xcode-beta").unwrap();
    m.start("third").unwrap();
    assert_eq!(m.running_macs().len(), 2);
}

#[test]
fn a_mac_that_ignores_the_shutdown_is_stopped_anyway() {
    let dir = tempfile::tempdir().unwrap();
    let hv = FakeHypervisor::default();
    hv.ignores_shutdown.lock().unwrap().push("studio".into());
    let mut m = manager_on(dir.path(), hv);
    m.create_mac(Some("Studio"), None, None).unwrap();
    set_up(&mut m, "studio").unwrap();
    m.start("studio").unwrap();
    m.lock_all().unwrap();
    assert!(!m.is_running("studio"));
}

/// A Mac Space that asks before it opens is shut down when the Mac locks. If the Mac is about to
/// sleep it is stopped in time, and the feed says that it was stopped early. A Mac Space at
/// Everyday keeps running.
#[test]
fn a_mac_that_asks_closes_with_the_mac_and_in_time_for_its_sleep() {
    use sealedoff_policy::Unlock;
    let dir = tempfile::tempdir().unwrap();
    let hv = FakeHypervisor::default();
    hv.ignores_shutdown.lock().unwrap().push("studio".into());
    let mut m = manager_on(dir.path(), hv);
    m.create_mac(Some("Studio"), None, None).unwrap();
    m.create_mac(Some("Daily"), None, None).unwrap();
    set_up(&mut m, "studio").unwrap();
    set_up(&mut m, "daily").unwrap();
    m.set_opens("studio", Unlock::TouchIdEveryOpen).unwrap();
    m.start("studio").unwrap();
    m.start("daily").unwrap();
    // The wait is long, but the Mac announced its sleep some time ago, so there is no waiting at
    // all.
    m.set_mac_shutdown_wait(Duration::from_secs(60));
    m.sleep_signal()
        .announce_at(std::time::Instant::now() - macs::SLEEP_GRACE);
    let t = std::time::Instant::now();
    assert_eq!(m.close_asking(false).unwrap(), ["studio"]);
    assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    assert!(!m.is_running("studio"));
    assert!(m.is_running("daily"), "a Mac at Everyday stays open");
    assert!(m
        .audit()
        .entries
        .iter()
        .any(|e| e.entry.key == FEED_STOPPED_EARLY));
    m.sleep_signal().clear();
}

#[test]
fn an_nvram_changed_while_stopped_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager_on(dir.path(), FakeHypervisor::default());
    m.create_mac(Some("Studio"), None, None).unwrap();
    set_up(&mut m, "studio").unwrap();
    let nvram = dir.path().join("volumes/studio.nvram");
    std::fs::write(&nvram, b"someone else's boot arguments").unwrap();
    assert!(matches!(m.start("studio"), Err(EngineError::MacChanged(_))));
    assert!(!m.is_running("studio"));
}

#[test]
fn a_mac_left_running_by_a_crash_opens_unchecked_once_and_the_feed_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager_on(dir.path(), FakeHypervisor::default());
    m.create_mac(Some("Studio"), None, None).unwrap();
    set_up(&mut m, "studio").unwrap();
    m.start("studio").unwrap();
    // SealedOff ends while the Mac Space runs, so the Space is never locked and its NVRAM is not
    // recorded.
    std::mem::forget(m);
    let nvram = dir.path().join("volumes/studio.nvram");
    std::fs::write(&nvram, b"written while it ran").unwrap();
    let mut m = manager_on(dir.path(), FakeHypervisor::default());
    m.start("studio").unwrap();
    assert!(m.activity(0).iter().any(|e| e.key == "feed.mac.unchecked"));
    // After a proper lock it is checked again: changed while stopped, it is refused.
    m.lock("studio").unwrap();
    std::fs::write(&nvram, b"someone else's boot arguments").unwrap();
    assert!(matches!(m.start("studio"), Err(EngineError::MacChanged(_))));
}

/// Somebody who edits the record without the key can choose neither the hash against which the
/// NVRAM is checked, nor that the Mac Space was left open. The user can still open it, and the feed
/// says that it was not checked.
#[test]
fn a_distrusted_mac_is_not_open_and_its_nvram_not_taken_as_checked() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager_on(dir.path(), FakeHypervisor::default());
    m.create_mac(Some("Studio"), None, None).unwrap();
    set_up(&mut m, "studio").unwrap();
    m.start("studio").unwrap();
    m.lock("studio").unwrap();
    assert!(!m.activity(0).iter().any(|e| e.key == "feed.mac.unchecked"));
    drop(m);
    // The attacker's NVRAM, the attacker's hash of it, and "it was left open".
    let nvram = dir.path().join("volumes/studio.nvram");
    std::fs::write(&nvram, b"someone else's boot arguments").unwrap();
    let theirs: String = Sha256::digest(b"someone else's boot arguments")
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let path = dir.path().join("spaces.json");
    let mut spaces: serde_json::Value =
        serde_json::from_str(&common::text_of(dir.path(), "spaces.json")).unwrap();
    spaces["studio"]["mac"]["nvram_sha256"] = theirs.into();
    spaces["studio"]["mac"]["open"] = true.into();
    std::fs::write(&path, serde_json::to_vec(&spaces).unwrap()).unwrap();

    let mut m = manager_on(dir.path(), FakeHypervisor::default());
    assert!(m.take_distrusted().contains(&"spaces"));
    let mac = m.space("studio").unwrap().mac.clone().unwrap();
    assert!(mac.ready() && !mac.open && mac.nvram_sha256.is_none());
    drop(m);
    // The record is sealed as unknown, so the NVRAM is still not known at the next start.
    let mut m = manager_on(dir.path(), FakeHypervisor::default());
    assert!(m.take_distrusted().is_empty());
    m.start("studio").unwrap();
    assert!(m.activity(0).iter().any(|e| e.key == "feed.mac.unchecked"));
    // After a proper lock it is checked again.
    m.lock("studio").unwrap();
    std::fs::write(&nvram, b"changed again").unwrap();
    assert!(matches!(m.start("studio"), Err(EngineError::MacChanged(_))));
}

#[test]
fn a_failed_install_can_be_set_up_again() {
    let dir = tempfile::tempdir().unwrap();
    let hv = FakeHypervisor::default();
    hv.install_fails.lock().unwrap().push("studio".into());
    let fails = hv.install_fails.clone();
    let mut m = manager_on(dir.path(), hv);
    m.create_mac(Some("Studio"), None, None).unwrap();
    assert!(set_up(&mut m, "studio").is_err());
    assert!(!m.space("studio").unwrap().mac.as_ref().unwrap().ready());
    assert!(m.mac_setting_up("studio").failed.is_some());
    assert!(m.mac_setting_up("studio").steps.is_none());
    // Tried again, the install works, and this time the Space's key comes from the key store.
    fails.lock().unwrap().clear();
    set_up(&mut m, "studio").unwrap();
    assert!(m.space("studio").unwrap().mac.as_ref().unwrap().ready());
    assert!(m.mac_setting_up("studio").failed.is_none());
}

#[test]
fn an_install_without_room_on_the_system_volume_is_refused_and_says_how_much() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager_on(dir.path(), FakeHypervisor::default());
    // No volume has this much free room, so the install must not begin, and the card says why.
    m.set_mac_room(0, u64::MAX >> 1);
    m.create_mac(Some("Studio"), None, None).unwrap();
    let e = set_up(&mut m, "studio").unwrap_err();
    assert!(matches!(e, EngineError::DiskFull { .. }), "{e}");
    let up = m.mac_setting_up("studio");
    assert_eq!(up.need_mb, Some((u64::MAX >> 1) >> 20));
    assert!(up.steps.is_none());
    assert!(!m.space("studio").unwrap().mac.as_ref().unwrap().ready());
    // With enough room it is set up, and the reason is gone.
    m.set_mac_room(0, 0);
    set_up(&mut m, "studio").unwrap();
    assert_eq!(m.mac_setting_up("studio").need_mb, None);
}

#[test]
fn a_kept_copy_of_macos_that_changed_is_not_used() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager_on(dir.path(), FakeHypervisor::default());
    m.create_mac(Some("Studio"), None, None).unwrap();
    set_up(&mut m, "studio").unwrap();
    let kept = m.kept_images();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].build, "FAKE27");
    // The copy was changed on the disk after its download, so the next set-up refuses it.
    std::fs::write(dir.path().join("macos/FAKE27.ipsw"), b"not Apple's").unwrap();
    m.create_mac(Some("Second"), None, None).unwrap();
    let e = set_up(&mut m, "second").unwrap_err();
    assert!(e.to_string().contains("changed"), "{e}");
}

/// No appliances, no forgetting, no apps from a template: each is refused with a reason of its own.
#[test]
fn what_a_mac_cannot_do_yet_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager_on(dir.path(), FakeHypervisor::default());
    m.create_mac(Some("Studio"), None, None).unwrap();
    use sealedoff_engine::appliances::{ApplianceKind, Internet};
    assert!(matches!(
        m.set_internet("studio", Internet::Through(vec![ApplianceKind::Tor])),
        Err(EngineError::MacNoAppliances(_))
    ));
    assert!(matches!(
        m.set_forgets("studio", true),
        Err(EngineError::MacOnly(_))
    ));
    assert!(matches!(
        m.set_app("studio", "org.gnome.TextEditor", true),
        Err(EngineError::MacOnly(_))
    ));
    assert!(matches!(
        m.set_space_template("studio", "everyday"),
        Err(EngineError::MacOnly(_))
    ));
    // "No internet" can be chosen for a Mac Space.
    set_up(&mut m, "studio").unwrap();
    m.set_level("studio", Level::NoInternet).unwrap();
    m.start("studio").unwrap();
    m.lock("studio").unwrap();
}

/// A Mac Space's level and sound setting decide which devices its VM has.
#[test]
fn levels_decide_a_macs_network_and_sound() {
    let dir = tempfile::tempdir().unwrap();
    let hv = FakeHypervisor::default();
    let specs = hv.specs.clone();
    let mut m = manager_on(dir.path(), hv);
    m.create_mac(Some("Studio"), None, None).unwrap();
    set_up(&mut m, "studio").unwrap();
    // Apple's sound card comes and goes with the setting; the card of any other Space stays.
    for (level, net, audio) in [
        (Level::Everyday, true, true),
        (Level::LockedDown, true, false),
        (Level::NoInternet, false, true),
    ] {
        m.set_level("studio", level).unwrap();
        m.set_sound("studio", audio).unwrap();
        m.start("studio").unwrap();
        let s = specs.lock().unwrap().last().cloned().unwrap();
        assert_eq!(s.devices.contains(&Device::BrokerNet), net, "{level:?}");
        assert_eq!(s.devices.contains(&Device::Audio), audio, "{level:?}");
        m.lock("studio").unwrap();
    }
}

#[test]
fn a_running_macs_sound_waits_for_its_next_start_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager_on(dir.path(), FakeHypervisor::default());
    m.create_mac(Some("Studio"), None, None).unwrap();
    set_up(&mut m, "studio").unwrap();
    m.set_sound("studio", true).unwrap();
    m.start("studio").unwrap();
    assert_eq!(m.at_next_start("studio"), (vec![], vec![]));
    m.set_sound("studio", false).unwrap();
    assert_eq!(m.at_next_start("studio").1, [NextStart::Sound]);
    m.restart("studio").unwrap();
    assert_eq!(m.at_next_start("studio"), (vec![], vec![]));
    m.lock("studio").unwrap();
}

#[test]
fn deleting_a_mac_removes_its_disk_nvram_and_key() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager_on(dir.path(), FakeHypervisor::default());
    m.create_mac(Some("Studio"), None, None).unwrap();
    set_up(&mut m, "studio").unwrap();
    m.delete("studio").unwrap();
    for f in [
        "volumes/studio.top",
        "volumes/studio.nvram",
        "keys/studio.wrapped",
    ] {
        assert!(!dir.path().join(f).exists(), "{f}");
    }
    assert!(m.space("studio").is_none());
}

#[test]
fn a_macs_size_changes_only_while_it_is_stopped() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager_on(dir.path(), FakeHypervisor::default());
    m.create_mac(Some("Studio"), None, None).unwrap();
    set_up(&mut m, "studio").unwrap();
    m.set_mac_size("studio", 2, 6144).unwrap();
    let mac = m.space("studio").unwrap().mac.clone().unwrap();
    assert_eq!((mac.cpus, mac.memory_mb), (2, 6144));
    assert!(
        m.set_mac_size("studio", 2, 1024).is_err(),
        "too little memory"
    );
    m.start("studio").unwrap();
    assert!(matches!(
        m.set_mac_size("studio", 2, 8192),
        Err(EngineError::Running(_))
    ));
}

#[test]
fn a_mac_takes_the_size_chosen_when_it_is_made() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager_on(dir.path(), FakeHypervisor::default());
    let r = m
        .create_mac_sized(Some("Runner"), None, None, Some((2, 6144)))
        .unwrap();
    let mac = r.mac.unwrap();
    assert_eq!((mac.cpus, mac.memory_mb), (2, 6144));
    // With a size that this Mac can't give, nothing is made: no record and no disk.
    assert!(m
        .create_mac_sized(Some("Tiny"), None, None, Some((2, 1024)))
        .is_err());
    assert!(m.space("tiny").is_none());
    assert!(m
        .create_mac_sized(Some("Huge"), None, None, Some((100_000, 8192)))
        .is_err());
    assert!(m.space("huge").is_none());
}

/// A Mac Space that is set up is not set up again, whoever asks: that would erase what is in it.
#[test]
fn a_second_setup_erases_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut m = manager_on(dir.path(), FakeHypervisor::default());
    let id = m.create_mac(Some("Studio"), None, None).unwrap().id.clone();
    set_up(&mut m, &id).unwrap();
    let was = m.space(&id).unwrap().mac.clone();
    assert!(was.as_ref().is_some_and(|w| w.ready()));
    for _ in 0..2 {
        assert!(matches!(
            set_up(&mut m, &id),
            Err(EngineError::Mac(macs::MacError::SetUpAlready(_)))
        ));
    }
    assert_eq!(m.space(&id).unwrap().mac, was);
}
