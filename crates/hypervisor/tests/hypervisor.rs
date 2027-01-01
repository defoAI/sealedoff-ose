// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks that a VM gets no device its Space may not have, and that the fake backend behaves like a
//! real one.
//!
//! Where it fits:
//! - Tests `VmSpec::validate` in `src/lib.rs` (VM-2), and `src/fake.rs`.

use sealedoff_hypervisor::fake::FakeHypervisor;
use sealedoff_hypervisor::*;
use sealedoff_policy::Level;
use std::io::{Read, Write};

/// Makes the spec of a Linux Space of this level with these devices.
fn spec(level: Level, devices: Vec<Device>) -> VmSpec {
    VmSpec {
        space: "Money".into(),
        settings: level.settings(),
        cpus: 2,
        memory_mb: 512,
        kernel: "Image".into(),
        initramfs: "initramfs.cpio".into(),
        devices,
        mac: None,
        machine: None,
        pause_dir: None,
    }
}

/// Lists the devices that every Linux Space has.
fn minimal() -> Vec<Device> {
    vec![
        Device::Console,
        Device::Entropy,
        Device::Vsock,
        Device::Balloon,
    ]
}

#[test]
fn only_an_airgapped_space_gets_no_sound_card() {
    let mut d = minimal();
    d.push(Device::Audio);
    for level in Level::ALL {
        let mut s = spec(level, d.clone());
        assert!(s.validate().is_ok());
        // With sound off in its settings, a Linux Space keeps its sound card.
        s.settings.sound = false;
        assert!(s.validate().is_ok());
    }
    let mut s = spec(Level::NoInternet, d);
    s.settings = sealedoff_policy::Settings::airgapped();
    assert!(matches!(
        s.validate(),
        Err(PlatformError::DeviceNotAllowed("audio"))
    ));
}

#[test]
fn a_space_with_no_internet_gets_no_network_device() {
    let mut d = minimal();
    d.push(Device::BrokerNet);
    assert!(spec(Level::NoInternet, d).validate().is_err());
}

#[test]
fn one_device_of_each_kind() {
    let mut d = minimal();
    d.push(Device::Vsock);
    assert!(spec(Level::Everyday, d).validate().is_err());
}

#[test]
fn the_fake_backend_runs_a_vm_lifecycle() {
    let hv = FakeHypervisor::default();
    let mut vm = hv.create(&spec(Level::AskFirst, minimal())).unwrap();
    assert!(vm.connect(1024).is_err(), "no channel before start");
    vm.start().unwrap();
    let mut ch = vm.connect(1024).unwrap();
    ch.write_all(b"ping").unwrap();
    let mut back = [0u8; 4];
    ch.read_exact(&mut back).unwrap();
    assert_eq!(&back, b"ping");
    vm.pause().unwrap();
    assert_eq!(vm.state(), VmState::Paused);
    vm.resume().unwrap();
    vm.stop().unwrap();
    assert_eq!(hv.created.lock().unwrap().as_slice(), ["Money"]);
}

fn with_devices(level: Level, keys: bool, drives: bool, devices: Vec<Device>) -> VmSpec {
    let mut s = spec(level, devices);
    s.settings.devices = sealedoff_policy::Devices { keys, drives };
    s
}

#[test]
fn a_space_has_a_device_socket_only_if_its_own_settings_allow_devices() {
    let mut d = minimal();
    d.push(Device::Usb);
    // DV-2: every level's preset allows no devices.
    for level in Level::ALL {
        assert!(matches!(
            spec(level, d.clone()).validate(),
            Err(PlatformError::DeviceNotAllowed("a device socket"))
        ));
    }
    assert!(with_devices(Level::LockedDown, true, false, d.clone())
        .validate()
        .is_ok());
    assert!(with_devices(Level::Everyday, false, true, d.clone())
        .validate()
        .is_ok());
    // The settings of an airgapped Space never allow devices.
    let mut airgapped = spec(Level::NoInternet, d.clone());
    airgapped.settings = sealedoff_policy::Settings::airgapped();
    assert!(airgapped.validate().is_err());
    // A second USB controller is refused.
    d.push(Device::Usb);
    assert!(with_devices(Level::Everyday, true, true, d)
        .validate()
        .is_err());
}

#[test]
fn the_fake_backend_hands_one_device_to_one_running_vm() {
    let hv = FakeHypervisor::default();
    let mut d = minimal();
    d.push(Device::Usb);
    let mut money = hv
        .create(&with_devices(Level::LockedDown, true, false, d.clone()))
        .unwrap();
    // A VM takes no device before it runs.
    assert!(money.take_device(b"key").is_err());
    money.start().unwrap();
    assert!(!money.holds_device());
    money.take_device(b"key").unwrap();
    assert!(money.holds_device());
    // A VM has one device at a time.
    assert!(money.take_device(b"another").is_err());
    // No other VM can take the device while this one has it.
    let mut work_spec = with_devices(Level::Everyday, true, false, d);
    work_spec.space = "Work".into();
    let mut work = hv.create(&work_spec).unwrap();
    work.start().unwrap();
    assert!(work.take_device(b"key").is_err());
    // Once the device is unplugged, the VM no longer has it.
    hv.devices.lock().unwrap().remove("Money");
    assert!(!money.holds_device());
    money.take_device(b"key").unwrap();
    money.let_go().unwrap();
    assert!(!money.holds_device());
    work.take_device(b"key").unwrap();
    // Stopping the VM lets the device go.
    work.stop().unwrap();
    assert!(!work.holds_device());
    assert!(hv.devices.lock().unwrap().is_empty());
}

#[test]
fn a_vm_without_the_socket_takes_no_device() {
    let hv = FakeHypervisor::default();
    let mut vm = hv.create(&spec(Level::Everyday, minimal())).unwrap();
    vm.start().unwrap();
    assert!(vm.take_device(b"key").is_err());
    assert!(!vm.holds_device());
}
