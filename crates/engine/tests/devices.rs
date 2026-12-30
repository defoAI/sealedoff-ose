// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests handing a device that is plugged into the Mac to one Space, and every way it comes back.
//!
//! The user allows devices for a Space, chooses the device in the Mac's own menu, and then only
//! that Space's VM has it. The Mac here is made up ([`Mac`]): it knows what is plugged in and what
//! was handed over.
//!
//! Where it fits:
//! - The code is in `src/devices.rs`; which kinds of device there are is in the crate
//!   `sealedoff_policy`. The codes DV-1 to DV-11 are rows in `docs/spec/requirements.md`.

mod common;

use common::{lines, text_of};
use sealedoff_engine::devices::{Cannot, Left, Where};
use sealedoff_engine::kinds::Kind;
use sealedoff_engine::*;
use sealedoff_hypervisor::fake::FakeHypervisor;
use sealedoff_hypervisor::{Claim, Device, DeviceHost, PlatformError, Plugged};
use sealedoff_policy::devices::{Classified, Refusal, UsbIdentity};
use sealedoff_policy::{DeviceKind, Devices};
use std::path::Path;
use std::sync::{Arc, Mutex};

/// The test's Mac: what is plugged in, what the user handed over in the Mac's own menu, and which
/// devices SealedOff waits for.
#[derive(Default)]
struct Mac {
    /// What is plugged into it.
    plugged: Mutex<Vec<Plugged>>,
    /// What the user handed over in the Mac's menu.
    handed: Mutex<Vec<u64>>,
    /// Which devices SealedOff waits for or holds.
    listening: Mutex<Vec<u64>>,
}

impl Mac {
    fn plug(&self, p: Plugged) {
        self.plugged.lock().unwrap().push(p);
    }
    fn unplug(&self, at: u64) {
        self.plugged.lock().unwrap().retain(|p| p.at != at);
    }
    /// Returns the user's step in the Mac's menu.
    fn hand_over(&self, at: u64) {
        self.handed.lock().unwrap().push(at);
    }
    fn listening(&self) -> Vec<u64> {
        self.listening.lock().unwrap().clone()
    }
}

impl DeviceHost for Mac {
    fn can_take(&self) -> bool {
        true
    }
    fn plugged(&self) -> Vec<Plugged> {
        self.plugged.lock().unwrap().clone()
    }
    fn claim(&self, device: &Plugged) -> Result<Claim, PlatformError> {
        let mut l = self.listening.lock().unwrap();
        if !l.contains(&device.at) {
            l.push(device.at);
        }
        Ok(if self.handed.lock().unwrap().contains(&device.at) {
            Claim::Token(format!("device at {}", device.at).into_bytes())
        } else {
            Claim::Waiting
        })
    }
    fn release(&self, device: &Plugged) {
        self.listening.lock().unwrap().retain(|a| *a != device.at);
    }
    fn held_idle(&self) -> Vec<Plugged> {
        // Like the real Mac: while SealedOff waits for any device, none counts as handed over but
        // unused.
        let listening = self.listening.lock().unwrap();
        if listening.is_empty() {
            return Vec::new();
        }
        let handed = self.handed.lock().unwrap();
        self.plugged
            .lock()
            .unwrap()
            .iter()
            .filter(|p| handed.contains(&p.at) && !listening.contains(&p.at))
            .cloned()
            .collect()
    }
}

/// Returns a made-up device plugged in at `at`. Each interface is its class, subclass and protocol.
fn device(at: u64, vendor: u16, product: u16, interfaces: &[(u8, u8, u8)], name: &str) -> Plugged {
    Plugged {
        at,
        identity: UsbIdentity {
            vendor,
            product,
            class: 0,
            interfaces: interfaces.to_vec(),
        },
        maker: "Maker".into(),
        name: name.into(),
        serial: format!("serial-{at}"),
        bytes: None,
        open_here: false,
    }
}

// The descriptors of real devices, read on 2026-12-25.
const KEY: u64 = 0x0310_0000;
/// The port that the made-up USB stick is plugged into.
const STICK: u64 = 0x0024_0000;
fn yubikey() -> Plugged {
    device(
        KEY,
        0x1050,
        0x0407,
        &[(3, 1, 1), (3, 0, 0), (0x0b, 0, 0)],
        "YubiKey OTP+FIDO+CCID",
    )
}
fn stick() -> Plugged {
    device(STICK, 0x0781, 0x55b1, &[(8, 6, 0x50)], "SanDisk 3.2 Gen1")
}

fn manager_on(dir: &Path, hv: FakeHypervisor, mac: Arc<Mac>) -> SpaceManager {
    let mut m = common::manager_on(dir, hv);
    m.set_device_host(mac);
    m
}

/// The setting that allows security keys only.
const KEYS: Devices = Devices {
    keys: true,
    drives: false,
};
/// The setting that allows security keys and drives.
const BOTH: Devices = Devices {
    keys: true,
    drives: true,
};

/// Hands a device to a Space in all its steps, as the app does between its calls to the engine.
fn hand(m: &mut SpaceManager, mac: &Mac, at: u64, id: &str) -> Result<DeviceKind, String> {
    let (plugged, _) = m
        .device_begin(at, id, false)
        .map_err(|c| format!("{c:?}"))?;
    mac.hand_over(at);
    let Claim::Token(token) = mac.claim(&plugged).unwrap() else {
        panic!("handed over")
    };
    let kind = m.device_take(id, &token).map_err(|e| e.to_string())?;
    assert!(m.device_ready(id, true, true));
    Ok(kind)
}

/// The engine, the test's Mac and the folder of a test.
struct World {
    _dir: tempfile::TempDir,
    m: SpaceManager,
    /// Shares its records with the engine's hypervisor, so that a test can look at them.
    hv: FakeHypervisor,
    mac: Arc<Mac>,
}

/// Makes an engine whose Mac is the test's own, and which has no Space of its own yet.
fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let hv = FakeHypervisor::default();
    let mac = Arc::new(Mac::default());
    let shared = FakeHypervisor {
        specs: hv.specs.clone(),
        devices: hv.devices.clone(),
        loses_devices: hv.loses_devices.clone(),
        ..Default::default()
    };
    let m = manager_on(dir.path(), shared, mac.clone());
    World {
        _dir: dir,
        m,
        hv,
        mac,
    }
}

/// Checks whether the VM last made for Space `id` has the socket for devices.
fn socket(hv: &FakeHypervisor, id: &str) -> bool {
    hv.specs
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|s| s.space == id)
        .is_some_and(|s| s.devices.contains(&Device::Usb))
}

// A Space has no socket for devices until the user allows devices, and then only from its next
// start (DV-2).
#[test]
fn a_space_has_no_socket_until_its_owner_allows_devices_and_then_from_its_next_start() {
    let mut w = world();
    w.m.create(Kind::Money, None).unwrap();
    w.m.create(Kind::Work, None).unwrap();
    assert_eq!(
        w.m.space("money").unwrap().settings().devices,
        Devices::NONE
    );
    w.m.start("money").unwrap();
    assert!(!socket(&w.hv, "money"), "every new Space: none");

    // Devices are allowed while the Space runs, so they work from its next start.
    assert_eq!(
        w.m.set_protection("money", Protect::Devices(KEYS)).unwrap(),
        Applied::DevicesOnNextStart
    );
    w.mac.plug(yubikey());
    assert_eq!(
        w.m.device_begin(KEY, "money", false).unwrap_err(),
        Cannot::NextStart
    );
    w.m.restart("money").unwrap();
    assert!(socket(&w.hv, "money"));
    assert!(w.m.device_begin(KEY, "money", false).is_ok());

    // Devices are allowed before the Space starts, so they work at once.
    assert_eq!(
        w.m.set_protection("work", Protect::Devices(KEYS)).unwrap(),
        Applied::Now
    );
    w.m.start("work").unwrap();
    assert!(socket(&w.hv, "work"));
}

// A device goes only to the Space the user chose, by the user's own steps (DV-1, DV-8, DV-11).
#[test]
fn a_device_goes_to_one_space_by_its_owners_steps_and_to_no_other() {
    let mut w = world();
    for kind in [Kind::Money, Kind::Work] {
        w.m.create(kind, None).unwrap();
    }
    for id in ["money", "work"] {
        w.m.set_protection(id, Protect::Devices(BOTH)).unwrap();
        w.m.start(id).unwrap();
    }
    w.mac.plug(yubikey());
    w.mac.plug(stick());

    // The device is meant for the Space, but the user has not handed it over in the Mac's menu yet,
    // so the panel says that it waits.
    let (plugged, kind) = w.m.device_begin(KEY, "money", false).unwrap();
    assert_eq!(kind, DeviceKind::SecurityKey);
    assert_eq!(w.mac.claim(&plugged).unwrap(), Claim::Waiting);
    let line =
        |m: &SpaceManager, at: u64| m.devices(false).into_iter().find(|l| l.at == at).unwrap();
    assert_eq!(
        line(&w.m, KEY).state,
        Where::Waiting {
            space: "money".into()
        }
    );
    assert_eq!(lines(&w.m, "feed.device.used.key"), 0, "nothing said yet");

    // Hands a device over, as the user does in the Mac's menu.
    w.mac.hand_over(KEY);
    let Claim::Token(token) = w.mac.claim(&plugged).unwrap() else {
        panic!()
    };
    w.m.device_take("money", &token).unwrap();
    assert!(w.m.device_ready("money", true, true));
    assert_eq!(w.hv.devices.lock().unwrap().get("money"), Some(&token));
    assert_eq!(
        line(&w.m, KEY).state,
        Where::InSpace {
            space: "money".into(),
            unreadable: false
        }
    );
    assert_eq!(lines(&w.m, "feed.device.used.key"), 1);
    // A key that does not answer the Space's agent stays with the Space, and the panel says so. A
    // real key that was left busy answered nothing until it was unplugged.
    assert!(w.m.device_ready("money", true, false));
    assert_eq!(
        line(&w.m, KEY).state,
        Where::InSpace {
            space: "money".into(),
            unreadable: true
        }
    );
    assert!(w.m.device_ready("money", true, true));

    // No other Space gets it meanwhile, and a Space has one device at a time.
    assert_eq!(
        w.m.device_begin(KEY, "work", false).unwrap_err(),
        Cannot::Elsewhere {
            space: "money".into()
        }
    );
    assert_eq!(
        w.m.device_begin(STICK, "money", false).unwrap_err(),
        Cannot::HasOne
    );
    // The stick may go to Work at the same time.
    assert_eq!(
        hand(&mut w.m, &w.mac, STICK, "work").unwrap(),
        DeviceKind::Drive
    );
    assert_eq!(lines(&w.m, "feed.device.used.drive"), 1);
    assert_eq!(w.mac.listening(), vec![KEY, STICK]);

    // Given back, it is out of the VM, and SealedOff no longer waits for it.
    assert_eq!(w.m.device_back("money", Left::GivenBack).unwrap().at, KEY);
    assert!(!w.hv.devices.lock().unwrap().contains_key("money"));
    assert_eq!(w.mac.listening(), vec![STICK]);
    assert_eq!(lines(&w.m, "feed.device.back"), 1);
    // The Mac itself does not get it back while Work has the stick, and the panel says so (DV-6).
    assert_eq!(line(&w.m, KEY).state, Where::HeldIdle);
    w.m.device_back("work", Left::GivenBack);
    assert_eq!(line(&w.m, KEY).state, Where::Free);
    assert!(w.mac.listening().is_empty());
}

// Every way in which a device leaves a Space gives it back, and none stays held (DV-7).
#[test]
fn every_way_a_device_leaves_gives_it_back_and_leaves_none_held() {
    type Leaves = Box<dyn Fn(&mut World)>;
    // Each case: what happens, how to make it happen, and the line it leaves in the feed.
    let cases: Vec<(&str, Leaves, &str)> = vec![
        (
            "its Space stops",
            Box::new(|w| w.m.lock("money").unwrap()),
            "feed.device.backStopped",
        ),
        (
            "it is unplugged",
            Box::new(|w| {
                w.mac.unplug(KEY);
                assert_eq!(w.m.devices_check(&[]), vec!["money".to_string()]);
            }),
            "feed.device.unplugged",
        ),
        (
            "its VM lost it",
            Box::new(|w| {
                w.hv.devices.lock().unwrap().remove("money");
                assert_eq!(w.m.devices_check(&[]), vec!["money".to_string()]);
            }),
            "feed.device.unplugged",
        ),
        (
            "the Mac locks",
            Box::new(|w| assert_eq!(w.m.devices_back(Left::MacLocked), vec!["money".to_string()])),
            "feed.device.backLocked",
        ),
        (
            "SealedOff quits",
            Box::new(|w| {
                w.m.devices_back(Left::Quit);
            }),
            "feed.device.backQuit",
        ),
        (
            "its owner turns devices off",
            Box::new(|w| {
                w.m.set_protection("money", Protect::Devices(Devices::NONE))
                    .unwrap();
            }),
            "feed.device.notFound",
        ),
    ];
    for (what, leave, feed) in cases {
        // Hand a key to a Space that runs, then let it leave.
        let mut w = world();
        w.m.create(Kind::Money, None).unwrap();
        w.m.set_protection("money", Protect::Devices(KEYS)).unwrap();
        w.m.start("money").unwrap();
        w.mac.plug(yubikey());
        hand(&mut w.m, &w.mac, KEY, "money").unwrap();
        leave(&mut w);
        // The Space, the VM and the Mac have all let go of it, and that is said once.
        assert!(w.m.device_of("money").is_none(), "{what}");
        assert!(w.hv.devices.lock().unwrap().is_empty(), "{what}: the VM");
        assert!(w.mac.listening().is_empty(), "{what}: the Mac");
        assert_eq!(lines(&w.m, feed), 1, "{what}");
        assert!(w.m.devices_check(&[]).is_empty(), "{what}: once");
    }
}

// A drive may be handed over only while files may go into and out of the Space (DV-5).
#[test]
fn a_drive_follows_files_in_and_out() {
    let mut w = world();
    w.m.create(Kind::Work, None).unwrap();
    w.m.set_protection("work", Protect::Devices(BOTH)).unwrap();
    w.m.start("work").unwrap();
    w.mac.plug(stick());
    hand(&mut w.m, &w.mac, STICK, "work").unwrap();
    // When files are blocked, the drive goes back and no other can come.
    w.m.set_protection("work", Protect::Files(sealedoff_policy::Verdict::Block))
        .unwrap();
    assert!(w.m.device_of("work").is_none());
    assert!(w.mac.listening().is_empty());
    assert_eq!(
        w.m.device_begin(STICK, "work", false).unwrap_err(),
        Cannot::NotAllowed
    );
    // A security key may still be handed over.
    w.mac.plug(yubikey());
    assert!(w.m.device_begin(KEY, "work", false).is_ok());
}

// A drive that the Space could not read stays with it, and the panel says so; a device that the
// Space did not find goes back (DV-5).
#[test]
fn what_the_space_says_of_its_device() {
    let mut w = world();
    w.m.create(Kind::Work, None).unwrap();
    w.m.set_protection("work", Protect::Devices(BOTH)).unwrap();
    w.m.start("work").unwrap();
    w.mac.plug(stick());
    let (p, _) = w.m.device_begin(STICK, "work", false).unwrap();
    w.mac.hand_over(STICK);
    let Claim::Token(token) = w.mac.claim(&p).unwrap() else {
        panic!()
    };
    w.m.device_take("work", &token).unwrap();
    assert!(w.m.device_ready("work", true, false));
    assert_eq!(
        w.m.devices(false)[0].state,
        Where::InSpace {
            space: "work".into(),
            unreadable: true
        }
    );
    w.m.device_back("work", Left::GivenBack);

    let (p, _) = w.m.device_begin(STICK, "work", false).unwrap();
    let Claim::Token(token) = w.mac.claim(&p).unwrap() else {
        panic!()
    };
    w.m.device_take("work", &token).unwrap();
    assert!(!w.m.device_ready("work", false, false));
    assert!(w.m.device_of("work").is_none());
    assert!(w.mac.listening().is_empty());
    assert_eq!(lines(&w.m, "feed.device.notFound"), 1);

    // The VM does not find the device it was handed: it goes back to the Mac, with an error.
    w.hv.loses_devices.lock().unwrap().push("work".into());
    let (p, _) = w.m.device_begin(STICK, "work", false).unwrap();
    let Claim::Token(token) = w.mac.claim(&p).unwrap() else {
        panic!()
    };
    assert!(w.m.device_take("work", &token).is_err());
    assert!(w.m.device_of("work").is_none());
    assert!(w.mac.listening().is_empty());
}

// Some kinds of device never go to a Space, whatever it allows (DV-3, DV-4).
#[test]
fn what_never_crosses_is_refused_whatever_the_space_allows() {
    let mut w = world();
    w.m.create(Kind::Work, None).unwrap();
    w.m.set_protection("work", Protect::Devices(BOTH)).unwrap();
    w.m.start("work").unwrap();
    let adapter = device(1, 0x0bda, 0x8156, &[(2, 6, 0), (0x0a, 0, 0)], "USB LAN");
    let keyboard = device(2, 0x05ac, 0x024f, &[(3, 1, 1)], "Keyboard");
    let unlisted = device(3, 0x1234, 0x0001, &[(3, 0, 0)], "Some key");
    let hub = device(4, 0x2109, 0x0817, &[(9, 0, 0)], "Hub");
    for d in [&adapter, &keyboard, &unlisted, &hub] {
        w.mac.plug(d.clone());
    }
    assert_eq!(
        w.m.device_begin(1, "work", true).unwrap_err(),
        Cannot::Never {
            kind: Refusal::Network
        }
    );
    assert_eq!(
        w.m.device_begin(2, "work", true).unwrap_err(),
        Cannot::Never {
            kind: Refusal::Typing
        }
    );
    // A device that is on no list is offered only with Advanced on.
    assert_eq!(
        w.m.device_begin(3, "work", false).unwrap_err(),
        Cannot::NeedsAdvanced
    );
    assert!(w.m.device_begin(3, "work", true).is_ok());
    w.m.device_back("work", Left::GivenBack);
    // The panel lists what is refused and why, offers it to no Space, and leaves out hubs.
    let shown = w.m.devices(false);
    assert_eq!(
        shown.iter().map(|l| l.at).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert!(shown.iter().all(|l| l.spaces.is_empty()), "{shown:?}");
    assert!(matches!(
        shown[0].verdict,
        Classified::Refused {
            why: Refusal::Network
        }
    ));
    assert_eq!(
        w.m.devices(true)[2].spaces,
        vec![("work".to_string(), None)]
    );
    // A copy of SealedOff that lacks the right to take devices says that first.
    w.m.set_device_host(Arc::new(sealedoff_hypervisor::NoDevices));
    assert_eq!(
        w.m.device_begin(3, "work", true).unwrap_err(),
        Cannot::ThisCopy
    );
}

// Some Spaces never have a device (DV-2).
#[test]
fn the_spaces_that_never_have_a_device() {
    let mut w = world();
    // The Vault is airgapped, so its settings are fixed.
    let vault = w.m.first_run().unwrap().unwrap();
    assert!(matches!(
        w.m.set_protection(&vault.id, Protect::Devices(KEYS)),
        Err(EngineError::Airgapped(_))
    ));
    // A Space that forgets may have a drive, but never a security key or a wallet.
    w.m.create(Kind::Incognito, None).unwrap();
    assert!(matches!(
        w.m.set_protection("incognito", Protect::Devices(KEYS)),
        Err(EngineError::Device(_))
    ));
    let drives = Devices {
        keys: false,
        drives: true,
    };
    w.m.set_protection("incognito", Protect::Devices(drives))
        .unwrap();
    w.m.start("incognito").unwrap();
    assert!(socket(&w.hv, "incognito"));
    w.mac.plug(stick());
    w.mac.plug(yubikey());
    assert_eq!(
        hand(&mut w.m, &w.mac, STICK, "incognito").unwrap(),
        DeviceKind::Drive
    );
    w.m.device_back("incognito", Left::GivenBack);
    assert_eq!(
        w.m.device_begin(KEY, "incognito", false).unwrap_err(),
        Cannot::NotAllowed
    );
}

// "Always use" is the user's own tick. It is listed, sealed, and gone with its Space (DV-9).
#[test]
fn always_use_is_its_owners_tick_listed_sealed_and_gone_with_its_space() {
    let dir = tempfile::tempdir().unwrap();
    let mac = Arc::new(Mac::default());
    {
        let mut m = manager_on(dir.path(), FakeHypervisor::default(), mac.clone());
        m.create(Kind::Money, None).unwrap();
        m.create(Kind::Work, None).unwrap();
        m.set_protection("money", Protect::Devices(KEYS)).unwrap();
        m.start("money").unwrap();
        mac.plug(yubikey());
        // The tick is offered only for a device that the Space has now.
        assert!(m.device_always("money", true).is_err());
        hand(&mut m, &mac, KEY, "money").unwrap();
        m.device_always("money", true).unwrap();
        assert_eq!(m.device_rules().len(), 1);
        assert_eq!(m.device_rules()[0].space, "money");
        assert_eq!(m.devices(false)[0].always.as_deref(), Some("money"));
        // While the device is with the Space, the rule asks for nothing. Once the user gives it
        // back, the rule does not take it again, not even after the Mac was locked, until it is
        // plugged in anew.
        assert!(m.devices_wanted().is_empty());
        m.device_back("money", Left::GivenBack);
        assert!(m.devices_wanted().is_empty());
        mac.unplug(KEY);
        assert!(m.devices_wanted().is_empty());
        mac.plug(yubikey());
        assert_eq!(m.devices_wanted(), vec![(KEY, "money".to_string())]);
        hand(&mut m, &mac, KEY, "money").unwrap();
        m.devices_back(Left::MacLocked);
        assert!(m.devices_wanted().is_empty());
        mac.unplug(KEY);
        m.devices_wanted();
        mac.plug(yubikey());
        assert_eq!(m.devices_wanted(), vec![(KEY, "money".to_string())]);
        // The rule does nothing while its Space is closed.
        m.lock("money").unwrap();
        assert!(m.devices_wanted().is_empty());
    }
    // The rule is still there after a restart.
    {
        let m = manager_on(dir.path(), FakeHypervisor::default(), mac.clone());
        assert_eq!(m.device_rules().len(), 1);
    }
    // A rule whose record is not sealed is not trusted.
    let forged = text_of(dir.path(), "devices.json").replace("money", "work");
    std::fs::write(dir.path().join("devices.json"), forged).unwrap();
    {
        let mut m = manager_on(dir.path(), FakeHypervisor::default(), mac.clone());
        assert!(m.device_rules().is_empty());
        assert!(m.take_distrusted().contains(&"devices"));
    }
    // A rule is deleted with its Space.
    {
        let mut m = manager_on(dir.path(), FakeHypervisor::default(), mac.clone());
        m.start("money").unwrap();
        hand(&mut m, &mac, KEY, "money").unwrap();
        m.device_always("money", true).unwrap();
        m.lock("money").unwrap();
        m.delete("money").unwrap();
        assert!(m.device_rules().is_empty());
    }
}

// A persona has no "always use": each device is asked about every time (DV-9).
#[test]
fn a_persona_has_no_always_use() {
    use sealedoff_engine::personas::Who;
    let mut w = world();
    // This persona is on the normal internet, because one behind Tor needs a gateway that this test
    // has not built.
    let p =
        w.m.create_persona("Studio Nord", Who::Brand, None, &[], None)
            .unwrap();
    w.m.set_protection(&p.id, Protect::Devices(KEYS)).unwrap();
    w.m.start(&p.id).unwrap();
    w.mac.plug(yubikey());
    hand(&mut w.m, &w.mac, KEY, &p.id).unwrap();
    assert!(w.m.device_always(&p.id, true).is_err());
    assert!(w.m.device_rules().is_empty());
}

// A Space that hides who the user is asks about a device every time. A Pi-hole hides nothing, so it
// changes nothing here (DV-9).
#[test]
fn a_device_is_asked_for_every_time_behind_tor_and_not_behind_a_pihole() {
    use sealedoff_engine::appliances::{ApplianceKind::*, Internet};
    let mut w = world();
    w.m.create(Kind::Work, None).unwrap();
    for (path, every_time) in [
        (vec![PiHole], false),
        (vec![Tor], true),
        (vec![PiHole, Tor], true),
    ] {
        w.m.set_internet("work", Internet::Through(path.clone()))
            .unwrap();
        assert_eq!(w.m.device_asks_every_time("work"), every_time, "{path:?}");
    }
}

// A Space that forgets ends or pauses where others stop, and its device still goes back (DV-7).
#[test]
fn a_space_that_forgets_gives_its_drive_back_when_it_ends_or_pauses() {
    let drives = Devices {
        keys: false,
        drives: true,
    };
    for ends in [true, false] {
        let mut w = world();
        w.m.create(Kind::Incognito, None).unwrap();
        w.m.set_protection("incognito", Protect::Devices(drives))
            .unwrap();
        w.m.start("incognito").unwrap();
        w.mac.plug(stick());
        hand(&mut w.m, &w.mac, STICK, "incognito").unwrap();
        if ends {
            w.m.forget("incognito", sealedoff_engine::throwaways::Ended::Forgotten)
                .unwrap();
        } else {
            // Behind a lock the Space is paused, never stopped.
            w.m.lock("incognito").unwrap();
        }
        assert!(w.m.device_of("incognito").is_none(), "ends: {ends}");
        assert!(w.hv.devices.lock().unwrap().is_empty(), "ends: {ends}");
        assert!(w.mac.listening().is_empty(), "ends: {ends}");
    }
}
