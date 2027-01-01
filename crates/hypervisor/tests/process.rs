// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks that each VM runs in a process of its own (VM-1), and that the engine survives whatever
//! such a process does.
//!
//! The real program `sealedoff-fake-vmm` is started, with the fake backend inside: one that works,
//! one that is killed, one that hangs and one that never answers.
//!
//! Where it fits:
//! - Tests `src/process/`, with `src/bin/fake-vmm.rs` at the other end.

#![cfg(unix)]

use sealedoff_hypervisor::process::ProcessHypervisor;
use sealedoff_hypervisor::*;
use sealedoff_policy::Level;
use std::io::{Read, Write};

/// Makes the spec of a small Linux Space.
fn spec() -> VmSpec {
    VmSpec {
        space: "work".into(),
        settings: Level::AskFirst.settings(),
        cpus: 2,
        memory_mb: 512,
        kernel: "/images/Image".into(),
        initramfs: "/images/initramfs.cpio".into(),
        devices: vec![
            Device::Console,
            Device::Entropy,
            Device::Vsock,
            Device::Balloon,
        ],
        mac: None,
        machine: None,
        pause_dir: None,
    }
}

/// Makes a hypervisor that starts the fake VM process.
fn hv() -> ProcessHypervisor {
    ProcessHypervisor {
        vmm: env!("CARGO_BIN_EXE_sealedoff-fake-vmm").into(),
        args: vec![],
        run_as: None,
        control_timeout: None,
    }
}

#[test]
fn a_vm_in_its_own_process_runs_and_hands_back_a_channel() {
    let mut vm = hv().create(&spec()).unwrap();
    assert_eq!(vm.state(), VmState::Stopped);
    vm.start().unwrap();
    assert_eq!(vm.state(), VmState::Running);
    let mut ch = vm.connect(1024).unwrap();
    ch.write_all(b"hello across processes").unwrap();
    let mut back = [0u8; 22];
    ch.read_exact(&mut back).unwrap();
    assert_eq!(&back, b"hello across processes");
    vm.pause().unwrap();
    assert_eq!(vm.state(), VmState::Paused);
    vm.resume().unwrap();
    vm.stop().unwrap();
}

#[test]
fn a_crashed_vmm_takes_down_only_its_own_space() {
    let mut a = hv().create(&spec()).unwrap();
    let mut b = hv().create(&spec()).unwrap();
    a.start().unwrap();
    b.start().unwrap();
    // Killed, as a guest that escapes and then crashes would end it.
    let pid = a.pid().unwrap() as i32;
    // SAFETY: `kill` takes only numbers, and this test started the process and has not waited for
    // it.
    let killed = unsafe { libc::kill(pid, libc::SIGKILL) };
    assert_eq!(killed, 0);
    std::thread::sleep(std::time::Duration::from_millis(200));

    assert_eq!(a.state(), VmState::Failed, "its Space reports the crash");
    assert_eq!(b.state(), VmState::Running, "the other keeps running");
    let mut ch = b.connect(1024).unwrap();
    ch.write_all(b"still here").unwrap();
    let mut back = [0u8; 10];
    ch.read_exact(&mut back).unwrap();
    assert_eq!(&back, b"still here");
}

#[test]
fn display_memory_is_shared_between_the_vmm_and_the_engine() {
    let mut s = spec();
    s.devices.push(Device::SharedMemory { bytes: 1 << 20 });
    let mut vm = hv().create(&s).unwrap();
    assert_eq!(vm.display().unwrap().read(0), Some([0; 16]));
    vm.start().unwrap();
    // The "guest" in the other process drew into the memory, and the engine sees that in its own
    // mapping.
    let marker = sealedoff_hypervisor::fake::FAKE_FRAME_MARKER;
    let drawn = vm.display().unwrap().read::<64>(0).unwrap();
    assert!(drawn.starts_with(marker));
    // A new channel still works after a file descriptor was handed over.
    let mut ch = vm.connect(1024).unwrap();
    ch.write_all(b"ok").unwrap();
    let mut back = [0u8; 2];
    ch.read_exact(&mut back).unwrap();
    assert_eq!(&back, b"ok");
}

#[test]
fn errors_cross_the_process_boundary() {
    let mut vm = hv().create(&spec()).unwrap();
    assert!(vm.pause().is_err(), "cannot pause a stopped VM");
    let mut bad = spec();
    bad.settings = Level::NoInternet.settings();
    bad.devices.push(Device::BrokerNet);
    assert!(
        hv().create(&bad).is_err(),
        "VM-2 is checked before a process is spawned"
    );
}

/// Returns whether `fd` is close-on-exec in this process.
fn cloexec(fd: std::os::fd::RawFd) -> bool {
    // SAFETY: `fcntl` takes only numbers; a closed fd gives an error.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    assert!(flags >= 0, "fd {fd} is open");
    flags & libc::FD_CLOEXEC != 0
}

#[test]
fn no_other_spaces_fd_reaches_a_new_vmm() {
    use std::os::fd::AsRawFd;
    // Space A runs, and the engine holds its display memory and a guest channel.
    let mut a_spec = spec();
    a_spec.devices.push(Device::SharedMemory { bytes: 1 << 20 });
    let mut a = hv().create(&a_spec).unwrap();
    a.start().unwrap();
    let channel = a.connect_fd(1024).unwrap();
    // The channel was received over `SCM_RIGHTS` and the memory made with `shm_open`, neither of
    // which sets close-on-exec by itself.
    assert!(
        cloexec(channel.as_raw_fd()),
        "a received channel is close-on-exec"
    );
    // A descriptor that another part of the engine, or a framework, opened without close-on-exec.
    // SAFETY: `channel` keeps its fd open.
    let leaky = unsafe { libc::dup(channel.as_raw_fd()) };
    assert!(leaky > 3 && !cloexec(leaky));

    // Space B's VMM writes down every file descriptor it was started with.
    let dir = tempfile::tempdir().unwrap();
    let report = dir.path().join("fds");
    let mut hv_b = hv();
    hv_b.args = vec!["--fds-to".into(), report.to_string_lossy().into_owned()];
    let b = hv_b.create(&spec()).unwrap();
    let fds: Vec<i32> = std::fs::read_to_string(&report)
        .unwrap()
        .lines()
        .map(|l| l.parse().unwrap())
        .collect();
    drop(b);
    // SAFETY: `leaky` was made above, and nothing else owns it.
    unsafe { libc::close(leaky) };
    assert!(fds.contains(&3), "the control socket is on fd 3: {fds:?}");
    assert!(
        fds.iter().all(|&fd| fd <= 3),
        "only stdio and the control socket reach a VMM, got {fds:?}"
    );
}

/// A VMM that never answers can't hold up the engine: stopping it returns within the control
/// timeout, the process is killed, and dropping it does not wait indefinitely either.
#[test]
fn a_vmm_that_never_answers_is_killed_not_waited_on() {
    let mut hv = hv();
    hv.args = vec!["--hang-stop".into()];
    hv.control_timeout = Some(std::time::Duration::from_millis(500));
    let mut vm = hv.create(&spec()).unwrap();
    vm.start().unwrap();
    let pid = vm.pid().unwrap() as i32;
    let t0 = std::time::Instant::now();
    vm.stop().unwrap();
    assert!(
        t0.elapsed() < std::time::Duration::from_secs(5),
        "{:?}",
        t0.elapsed()
    );
    // SAFETY: `kill` takes only numbers; signal 0 only asks whether the process is there.
    assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "the hung VMM is gone");
    drop(vm);
    assert!(t0.elapsed() < std::time::Duration::from_secs(10));
}

/// Whatever a VMM that does not answer is asked, the engine waits only once: the VMM is then
/// killed, and everything after that fails at once.
#[test]
fn a_mute_vmm_costs_one_wait_whatever_is_asked() {
    let mut hv = hv();
    hv.args = vec!["--mute".into()];
    hv.control_timeout = Some(std::time::Duration::from_millis(500));
    for ask in [0, 1, 2] {
        let mut vm = hv.create(&spec()).unwrap();
        let pid = vm.pid().unwrap() as i32;
        let t0 = std::time::Instant::now();
        match ask {
            0 => assert_eq!(vm.state(), VmState::Failed),
            1 => assert!(vm.connector().unwrap().connect_fd(1024).is_err()),
            _ => assert!(vm.take_network_link().is_none()),
        }
        // SAFETY: `kill` takes only numbers; signal 0 only asks whether the process is there.
        assert_ne!(unsafe { libc::kill(pid, 0) }, 0, "{ask}: it is gone");
        for _ in 0..3 {
            assert_eq!(vm.state(), VmState::Failed);
        }
        assert!(vm.connect_fd(1024).is_err());
        vm.stop().unwrap();
        drop(vm);
        assert!(
            t0.elapsed() < std::time::Duration::from_millis(1500),
            "{ask}"
        );
    }
}

/// The lookup of the newest macOS also ends when its process never answers.
#[test]
fn a_lookup_that_never_answers_is_given_up() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let vmm = dir.path().join("vmm");
    std::fs::write(&vmm, "#!/bin/sh\nexec sleep 60\n").unwrap();
    std::fs::set_permissions(&vmm, std::fs::Permissions::from_mode(0o755)).unwrap();
    let hv = ProcessHypervisor {
        vmm,
        control_timeout: Some(std::time::Duration::from_millis(300)),
        ..hv()
    };
    let began = std::time::Instant::now();
    let e = hv.mac_restore_image().unwrap_err().to_string();
    assert!(e.contains("did not answer in time"), "{e}");
    assert!(began.elapsed().as_secs() < 30);
}

/// A VM in a process of its own saves its memory, and a new VM in another process restores it.
#[test]
fn a_vm_in_its_own_process_writes_its_memory_and_another_takes_it() {
    let dir = std::env::temp_dir().join(format!("so-memory-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("memory");
    let mut vm = hv().create(&spec()).unwrap();
    vm.start().unwrap();
    let f = vm.freezer().expect("it can be paused to disk");
    assert!(f.save(&file).is_err(), "only a paused VM");
    vm.pause().unwrap();
    f.save(&file).unwrap();
    assert!(f.save(&file).is_err(), "never over another");
    vm.stop().unwrap();
    let mut again = hv().create(&spec()).unwrap();
    let f = again.freezer().unwrap();
    assert!(f.restore(&dir.join("none")).is_err());
    f.restore(&file).unwrap();
    assert_eq!(again.state(), VmState::Paused);
    again.resume().unwrap();
    assert_eq!(again.state(), VmState::Running);
    f.end();
    let _ = std::fs::remove_dir_all(&dir);
}
