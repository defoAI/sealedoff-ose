// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks that packing gives the same bytes for the same files, and that a changed image is
//! refused.
//!
//! Where it fits:
//! - Tests `src/lib.rs`: `write_initramfs`, and the signed `Manifest`.

use sealedoff_image::*;
use std::path::Path;

fn tree(dir: &Path) {
    std::fs::create_dir_all(dir.join("modules")).unwrap();
    std::fs::write(dir.join("init"), b"#!/bin/agent").unwrap();
    std::fs::write(dir.join("modules/vsock.ko"), vec![7u8; 1000]).unwrap();
    std::os::unix::fs::symlink("init", dir.join("sbin-init")).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(dir.join("init"), std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn the_same_tree_packs_to_the_same_bytes() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    tree(a.path());
    // The order in which files are made, and their times, must not matter.
    tree(b.path());
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(b.path().join("init"), b"#!/bin/agent").unwrap();
    assert_eq!(
        write_initramfs(a.path()).unwrap(),
        write_initramfs(b.path()).unwrap()
    );
}

#[test]
fn the_archive_is_a_valid_newc_cpio() {
    let d = tempfile::tempdir().unwrap();
    tree(d.path());
    let archive = write_initramfs(d.path()).unwrap();
    // Reads the archive as cpio(5) describes the "New ASCII Format".
    let field = |at: usize, n: usize| {
        let hex = &archive[at + 6 + 8 * n..at + 14 + 8 * n];
        usize::from_str_radix(std::str::from_utf8(hex).unwrap(), 16).unwrap()
    };
    let (mut at, mut seen) = (0, Vec::new());
    loop {
        assert_eq!(&archive[at..at + 6], b"070701");
        let (mode, size, name_len) = (field(at, 1), field(at, 6), field(at, 11));
        let name = at + 110;
        let data = (name + name_len).next_multiple_of(4);
        assert_eq!(archive[name + name_len - 1], 0, "a name ends in a NUL");
        let name = String::from_utf8(archive[name..name + name_len - 1].to_vec()).unwrap();
        if name == "TRAILER!!!" {
            break;
        }
        seen.push((name, mode, archive[data..data + size].to_vec()));
        at = (data + size).next_multiple_of(4);
    }
    let want = [
        ("init", 0o100755, b"#!/bin/agent".to_vec()),
        ("modules", 0o040755, vec![]),
        ("modules/vsock.ko", 0o100644, vec![7; 1000]),
        ("sbin-init", 0o120777, b"init".to_vec()),
    ];
    assert_eq!(seen, want.map(|(n, m, d)| (n.to_string(), m, d)));
}

#[test]
fn a_signing_key_is_its_users_alone_and_never_written_over() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("image.key");
    let key = generate_key().unwrap();
    save_signing_key(&key, &path).unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    assert!(save_signing_key(&generate_key().unwrap(), &path).is_err());
    let read = parse_signing_key(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(read.to_bytes(), key.to_bytes());
}

#[test]
fn a_signed_manifest_checks_signature_and_every_file() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("Image"), b"kernel").unwrap();
    std::fs::write(d.path().join("initramfs.cpio"), b"initramfs").unwrap();
    let key = generate_key().unwrap();
    let files = [d.path().join("Image"), d.path().join("initramfs.cpio")];
    let mut m =
        Manifest::describe("space", "1", &[files[0].as_path(), files[1].as_path()]).unwrap();
    m.sign(&key);
    assert!(m.verify_files(&key.verifying_key(), d.path()).is_ok());

    // Another key's signature is refused.
    let other = generate_key().unwrap();
    assert!(matches!(
        m.verify_files(&other.verifying_key(), d.path()),
        Err(ImageError::BadSignature)
    ));

    // A changed kernel is refused.
    std::fs::write(d.path().join("Image"), b"kernel, backdoored").unwrap();
    assert!(matches!(
        m.verify_files(&key.verifying_key(), d.path()),
        Err(ImageError::HashMismatch(_))
    ));

    // A manifest edited to match the changed kernel is refused too.
    let mut forged =
        Manifest::describe("space", "1", &[files[0].as_path(), files[1].as_path()]).unwrap();
    forged.signature = m.signature.clone();
    assert!(matches!(
        forged.verify_files(&key.verifying_key(), d.path()),
        Err(ImageError::BadSignature)
    ));
}

#[test]
fn keygen_never_writes_over_either_key() {
    let d = tempfile::tempdir().unwrap();
    let keygen = |secret: &str, public: &str| {
        std::process::Command::new(env!("CARGO_BIN_EXE_sealedoff-image"))
            .args(["keygen", secret, public])
            .current_dir(d.path())
            .output()
            .unwrap()
            .status
            .success()
    };
    let read = |f: &str| std::fs::read_to_string(d.path().join(f)).ok();
    assert!(keygen("a.key", "a.pub"));
    let (secret, public) = (read("a.key"), read("a.pub"));
    let signs_for = parse_signing_key(secret.as_ref().unwrap()).unwrap();
    assert_eq!(public, Some(public_key_text(&signs_for.verifying_key())));
    assert!(!keygen("b.key", "a.pub") && !keygen("a.key", "b.pub"));
    assert_eq!((read("a.key"), read("a.pub")), (secret, public));
    assert_eq!((read("b.key"), read("b.pub")), (None, None));
}
