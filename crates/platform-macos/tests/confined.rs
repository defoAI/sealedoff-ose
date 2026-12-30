// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests what an app's window process can still reach once it is in its sandbox.
//!
//! Each test runs an ordinary program of the Mac's, or this test program itself, under the profile
//! of the window process. It then runs the same program without the profile, to show that the
//! refusal comes from the sandbox.
//!
//! Where it fits:
//! - The profile is made by `src/helper.rs`. `tests/apps.rs` tests that real windows work under it.
#![cfg(target_os = "macos")]

use std::path::Path;
use std::process::Command;

/// Runs `program` for a user whose home folder is `home`, in the sandbox when `confined` is true.
/// Returns whether it succeeded, and what it printed.
fn run_at(home: &Path, confined: bool, program: &str, args: &[&str]) -> (bool, String) {
    // Starting a program is the only thing added to the profile, since `sandbox-exec` has to start
    // it.
    let profile = if confined {
        let own = Some(Path::new(program));
        let profile = sealedoff_platform_macos::helper::profile(Some(home), own);
        format!("{profile}(allow process-exec)(allow process-fork)")
    } else {
        "(version 1)(allow default)".into()
    };
    let out = Command::new("/usr/bin/sandbox-exec")
        .arg("-p")
        .arg(profile)
        .arg(program)
        .args(args)
        .output()
        .unwrap();
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

/// Runs `program` as [`run_at`] does, with a home folder that does not exist.
fn run(confined: bool, program: &str, args: &[&str]) -> (bool, String) {
    run_at(Path::new("/nowhere"), confined, program, args)
}

#[test]
fn no_network_and_nothing_written() {
    // A program runs in the sandbox, and reads the system's own files.
    let system = "/System/Library/CoreServices/SystemVersion.plist";
    assert!(run(true, "/bin/cat", &[system]).0, "nothing runs in it");

    // It writes no file.
    let new = std::env::temp_dir().join(format!("sealedoff-confined-{}", std::process::id()));
    let path = new.to_str().unwrap();
    assert!(!run(true, "/usr/bin/touch", &[path]).0 && !new.exists());
    assert!(run(false, "/usr/bin/touch", &[path]).0 && new.exists());
    let _ = std::fs::remove_file(&new);

    // It connects to nothing, not even on this Mac.
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port().to_string();
    let nc = ["-z", "-G", "2", "127.0.0.1", &port];
    assert!(run(false, "/usr/bin/nc", &nc).0);
    assert!(!run(true, "/usr/bin/nc", &nc).0, "reached the network");
}

#[test]
fn of_the_users_files_only_layouts_and_input_methods() {
    let tmp = std::env::temp_dir().canonicalize().unwrap();
    let homes = tmp.join(format!("sealedoff-homes-{}", std::process::id()));
    let (home, another) = (homes.join("a \"user\""), homes.join("another"));
    let read = |h: &Path, file: &str, confined| {
        let at = h.join(file);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(&at, "a user's file").unwrap();
        run_at(&home, confined, "/bin/cat", &[at.to_str().unwrap()]).0
    };
    let layout = "Library/Keyboard Layouts/Mine.keylayout";
    let method = "Library/Input Methods/Mine.app/Contents/Info.plist";
    for theirs in [layout, method] {
        assert!(read(&home, theirs, true), "{theirs}");
        assert!(read(&another, theirs, false));
        assert!(!read(&another, theirs, true), "another user's {theirs}");
    }
    for other in ["Documents/x", "Library/Preferences/x", "Library/x"] {
        assert!(read(&home, other, false));
        assert!(!read(&home, other, true), "read {other}");
    }
    std::fs::remove_dir_all(&homes).unwrap();
}

/// The user's settings can be read, as the profile says, but never changed.
#[test]
fn no_setting_is_changed() {
    let domain = format!("com.defoai.sealedoff.confined-test.{}", std::process::id());
    let write = |confined| {
        run(confined, "/usr/bin/defaults", &["write", &domain, "a", "1"]);
        run(false, "/usr/bin/defaults", &["read", &domain, "a"]).0
    };
    assert!(!write(true), "changed a setting");
    assert!(write(false));
    assert!(run(false, "/usr/bin/defaults", &["delete", &domain]).0);
}

extern "C" {
    /// The port on which macOS looks up its services.
    static bootstrap_port: u32;
    fn bootstrap_look_up(port: u32, name: *const std::ffi::c_char, service: *mut u32) -> i32;
}

/// Checks whether the pasteboard's service answers. The next test runs this one, in the sandbox and
/// outside it.
#[test]
#[ignore = "run by the_pasteboard_does_not_answer"]
fn the_pasteboard_answers() {
    let mut port = 0;
    // SAFETY: `bootstrap_port` is set before main and never changes; the name is a C string and
    // `port` outlives the call.
    let rc = unsafe {
        let name = c"com.apple.pasteboard.1";
        bootstrap_look_up(bootstrap_port, name.as_ptr(), &mut port)
    };
    assert_eq!(rc, 0);
}

/// In the sandbox the pasteboard's service cannot be reached. Only the service is looked up; what
/// is on the user's pasteboard is never read.
#[test]
fn the_pasteboard_does_not_answer() {
    let me = std::env::current_exe().unwrap().canonicalize().unwrap();
    let ask = |confined, args: &[&str]| run(confined, me.to_str().unwrap(), args);
    let answers = ["--ignored", "--exact", "the_pasteboard_answers"];
    let (ok, said) = ask(false, &answers);
    assert!(ok && said.contains("1 passed"), "{said}");
    assert!(ask(true, &["--list"]).0, "this program does not run in it");
    let (ok, said) = ask(true, &answers);
    assert!(!ok && said.contains("1 failed"), "{said}");
}
