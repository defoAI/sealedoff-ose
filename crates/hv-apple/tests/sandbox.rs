// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks what a VM's process can reach from inside its sandbox.
//!
//! Each test makes the profile for a VM and runs small system programs in it: `cat` and `touch` for
//! files, `curl` for the network. A program that fails could have failed for another reason, so the
//! tests first show that the same program works where the profile allows it.
//!
//! Where it fits:
//! - The profiles come from `src/sandbox.rs`. No VM is made here.

#![cfg(target_os = "macos")]

use sealedoff_hv_apple::sandbox::profile;
use sealedoff_hypervisor::{Device, VmSpec};
use sealedoff_policy::Level;
use std::io::{Read, Write};
use std::process::Command;

/// Runs a program inside `profile` with macOS's `sandbox-exec`. Returns whether it succeeded.
fn run(profile: &str, args: &[&str]) -> bool {
    Command::new("/usr/bin/sandbox-exec")
        .arg("-p")
        .arg(profile)
        .args(args)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Returns the rules that let `tools` start inside a profile. The real process enters its sandbox
/// while it runs and never starts a program, so its profile has no such rule. `curl` also reads a
/// settings file of its TLS library before anything else. Every other rule is the profile's own.
fn starting(tools: &[&str]) -> String {
    let named: String = tools
        .iter()
        .map(|t| format!(" (literal \"{t}\")"))
        .collect();
    format!(
        "(allow process-exec*{named})\n(allow file-read*{named} (literal \"/private/etc/ssl/openssl.cnf\"))\n"
    )
}

/// Checks that `ls` and `curl` work inside `profile` on what it allows. Where one of them fails
/// later, the profile is the reason. `image` is a file that the profile lets them read.
fn the_tools_run(profile: &str, image: &str) {
    assert!(run(profile, &["/bin/ls", "/System/Library"]), "ls");
    let url = format!("file://{image}");
    assert!(run(profile, &["/usr/bin/curl", "-s", &url]), "curl");
}

/// Checks that the user's home folder can't be listed, neither by its usual path nor by its path on
/// the data volume, which lies under `/System`.
fn no_home(profile: &str) {
    let home = std::env::var("HOME").unwrap();
    let on_its_volume = format!("/System/Volumes/Data{home}");
    for path in [&home, &on_its_volume] {
        assert!(std::fs::read_dir(path).is_ok(), "{path}, outside");
        assert!(!run(profile, &["/bin/ls", path]), "{path}");
    }
}

/// Starts a web server on this Mac and returns its address. A request to it can only fail because
/// of the sandbox, even on a Mac without a network.
fn web_server() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for mut s in listener.incoming().flatten() {
            let _ = s.read(&mut [0; 1024]);
            let _ = s.write_all(b"HTTP/1.0 200 OK\r\nContent-Length: 2\r\n\r\nok");
        }
    });
    let reached = Command::new("/usr/bin/curl")
        .args(["-s", "-m", "2", &url])
        .output()
        .unwrap();
    assert_eq!(reached.stdout, b"ok", "outside the sandbox");
    url
}

/// The process of a Linux Space reads its own boot files, but no file beside them, no home folder
/// and no network.
#[test]
fn a_vmm_reads_its_own_images_and_nothing_else() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    std::fs::create_dir_all(dir.join("logs")).unwrap();
    std::fs::write(dir.join("Image"), b"kernel").unwrap();
    std::fs::write(dir.join("initramfs.cpio"), b"initramfs").unwrap();
    std::fs::write(dir.join("other-space.key"), b"secret").unwrap();
    let spec = VmSpec {
        space: "work".into(),
        settings: Level::AskFirst.settings(),
        cpus: 1,
        memory_mb: 256,
        kernel: dir.join("Image"),
        initramfs: dir.join("initramfs.cpio"),
        devices: vec![
            Device::Console,
            Device::Disk {
                nbd: format!(
                    "nbd+unix:///space?socket={}",
                    dir.join("work.nbd").display()
                ),
            },
        ],
        mac: None,
        machine: None,
        pause_dir: None,
    };
    let p =
        profile(&spec, &dir.join("logs")) + &starting(&["/bin/cat", "/bin/ls", "/usr/bin/curl"]);
    assert!(
        run(&p, &["/bin/cat", dir.join("Image").to_str().unwrap()]),
        "its kernel"
    );
    assert!(
        !run(
            &p,
            &["/bin/cat", dir.join("other-space.key").to_str().unwrap()]
        ),
        "a file next to it"
    );
    let server = web_server();
    the_tools_run(&p, dir.join("Image").to_str().unwrap());
    no_home(&p);
    assert!(
        !run(&p, &["/usr/bin/curl", "-s", "-m", "2", &server]),
        "the network"
    );
}

/// The process of a Mac Space writes its own NVRAM file and reads its restore image. It reads no
/// other file of the state folder, not the user's home, and has no network once macOS is installed.
#[test]
fn a_macs_vmm_reaches_its_nvram_and_image_and_nothing_else() {
    use sealedoff_hypervisor::MacGuest;
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    std::fs::create_dir_all(dir.join("logs")).unwrap();
    std::fs::write(dir.join("studio.nvram"), b"nvram").unwrap();
    std::fs::write(dir.join("27.ipsw"), b"restore image").unwrap();
    std::fs::write(dir.join("other.nvram"), b"another Mac's").unwrap();
    std::fs::write(dir.join("studio.key"), b"secret").unwrap();
    let spec = VmSpec {
        space: "studio".into(),
        settings: Level::Everyday.settings(),
        cpus: 4,
        memory_mb: 8192,
        kernel: "".into(),
        initramfs: "".into(),
        devices: vec![
            Device::Disk {
                nbd: format!(
                    "nbd+unix:///space?socket={}",
                    dir.join("studio.nbd").display()
                ),
            },
            Device::Display,
            Device::Input,
        ],
        mac: Some(MacGuest {
            aux_storage: dir.join("studio.nvram"),
            identity: None,
            install_from: Some(dir.join("27.ipsw")),
        }),
        machine: None,
        pause_dir: None,
    };
    let p = profile(&spec, &dir.join("logs"))
        + &starting(&["/bin/cat", "/bin/ls", "/usr/bin/curl", "/usr/bin/touch"]);
    let at = |f: &str| dir.join(f).to_str().unwrap().to_string();
    assert!(run(&p, &["/bin/cat", &at("studio.nvram")]), "its NVRAM");
    assert!(
        run(&p, &["/usr/bin/touch", &at("studio.nvram")]),
        "its NVRAM, written"
    );
    assert!(run(&p, &["/bin/cat", &at("27.ipsw")]), "the restore image");
    assert!(
        !run(&p, &["/usr/bin/touch", &at("27.ipsw")]),
        "the restore image, written"
    );
    assert!(
        !run(&p, &["/bin/cat", &at("other.nvram")]),
        "another Mac's NVRAM"
    );
    assert!(
        !run(&p, &["/bin/cat", &at("studio.key")]),
        "a key file next to it"
    );
    let server = web_server();
    the_tools_run(&p, &at("27.ipsw"));
    no_home(&p);
    // Of the user's cache folder it reaches only the graphics caches, by their names.
    let cache = {
        let out = std::process::Command::new("getconf")
            .arg("DARWIN_USER_CACHE_DIR")
            .output()
            .unwrap();
        std::fs::canonicalize(String::from_utf8(out.stdout).unwrap().trim()).unwrap()
    };
    let pvg = cache.join(format!(
        "com.apple.paravirtualizedgraphics-{}",
        std::process::id()
    ));
    let other = cache.join(format!("com.example.not-graphics-{}", std::process::id()));
    for d in [&pvg, &other] {
        std::fs::create_dir_all(d).unwrap();
        std::fs::write(d.join("f"), b"x").unwrap();
    }
    assert!(
        run(&p, &["/bin/cat", pvg.join("f").to_str().unwrap()]),
        "its graphics cache"
    );
    assert!(
        !run(&p, &["/bin/cat", other.join("f").to_str().unwrap()]),
        "another app's cache"
    );
    for d in [&pvg, &other] {
        let _ = std::fs::remove_dir_all(d);
    }
    // A Mac that boots, and is not being installed, has no network at all.
    let mut booting = spec.clone();
    booting.mac.as_mut().unwrap().install_from = None;
    let p = profile(&booting, &dir.join("logs")) + &starting(&["/usr/bin/curl"]);
    assert!(
        !p.contains("network-outbound (remote tcp"),
        "no HTTPS rule once installed"
    );
    let nvram = format!("file://{}", at("studio.nvram"));
    assert!(run(&p, &["/usr/bin/curl", "-s", &nvram]), "curl runs");
    assert!(
        !run(&p, &["/usr/bin/curl", "-s", "-m", "2", &server]),
        "the network"
    );
}

/// Only a Space whose settings allow devices may open one, and only through the user client of USB
/// devices: no other part of IOKit, and no more of the Mac's files.
#[test]
fn only_a_space_with_the_device_socket_may_open_a_device() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path();
    let spec = |devices: Vec<Device>, with: bool| {
        let mut settings = Level::Everyday.settings();
        settings.devices.keys = with;
        VmSpec {
            space: "money".into(),
            settings,
            cpus: 2,
            memory_mb: 512,
            kernel: dir.join("Image"),
            initramfs: dir.join("initramfs.cpio"),
            devices,
            mac: None,
            machine: None,
            pause_dir: None,
        }
    };
    for f in ["other.key", "Image"] {
        std::fs::write(dir.join(f), b"secret").unwrap();
    }
    let rule = "AppleUSBHostDeviceUserClient";
    let plain = profile(&spec(vec![Device::Console, Device::Entropy], false), dir);
    assert!(!plain.contains(rule), "a Space without the socket: {plain}");
    assert!(!plain.contains("iokit"), "no IOKit at all: {plain}");
    let with = profile(
        &spec(vec![Device::Console, Device::Entropy, Device::Usb], true),
        dir,
    );
    assert!(with.contains(rule));
    // The rule names that one class, and does not allow IOKit as a whole.
    assert_eq!(with.matches("iokit-open").count(), 1, "{with}");
    assert!(!with.contains("(allow iokit-open)"), "{with}");
    // With the USB controller, the process still reaches no other file.
    let with = with + &starting(&["/bin/cat"]);
    let read = |f: &str| run(&with, &["/bin/cat", dir.join(f).to_str().unwrap()]);
    assert!(read("Image"), "its kernel");
    assert!(!read("other.key"));
}

/// A VM process can write its memory into the pause folder of its own Space, only while it is given
/// one, and never into that of another Space.
#[test]
fn a_vmm_reaches_its_own_pause_folder_and_no_other_spaces() {
    let dir = std::env::temp_dir().join(format!("sosbx-pause-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for d in ["logs", "work", "vault"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
    }
    std::fs::write(dir.join("vault/memory"), b"another Space's").unwrap();
    std::fs::write(dir.join("Image"), b"kernel").unwrap();
    std::fs::write(dir.join("initramfs.cpio"), b"initramfs").unwrap();
    let spec = |pause: bool| VmSpec {
        space: "work".into(),
        settings: Level::AskFirst.settings(),
        cpus: 1,
        memory_mb: 256,
        kernel: dir.join("Image"),
        initramfs: dir.join("initramfs.cpio"),
        devices: vec![Device::Console],
        mac: None,
        machine: None,
        pause_dir: pause.then(|| dir.join("work")),
    };
    let tools = "(allow process-exec* (literal \"/bin/cat\") (literal \"/usr/bin/touch\"))\n(allow file-read* (literal \"/bin/cat\") (literal \"/usr/bin/touch\"))\n";
    let with = profile(&spec(true), &dir.join("logs")) + tools;
    let without = profile(&spec(false), &dir.join("logs")) + tools;
    let at = |f: &str| dir.join(f).to_str().unwrap().to_string();
    assert!(
        run(&with, &["/usr/bin/touch", &at("work/memory")]),
        "its own"
    );
    assert!(
        run(&with, &["/bin/cat", &at("work/memory")]),
        "its own, read"
    );
    assert!(
        !run(&without, &["/bin/cat", &at("work/memory")]),
        "no pause"
    );
    assert!(!run(&with, &["/bin/cat", &at("vault/memory")]), "another's");
    assert!(
        !run(&with, &["/usr/bin/touch", &at("vault/new")]),
        "written"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
