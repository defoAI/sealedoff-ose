// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests that a Space boots only signed images that nobody has changed.
//!
//! An image is hashed once and the result is remembered, because hashing 4 GB takes many seconds.
//! So the tests also change a file after it was checked.
//!
//! Where it fits:
//! - The code is in `src/images.rs`; the signed manifest is the crate `sealedoff_image`.

mod common;

use common::base;
use sealedoff_engine::devkeys::DevKeyStore;
use sealedoff_engine::kinds::Kind;
use sealedoff_engine::*;
use sealedoff_hypervisor::fake::FakeHypervisor;
use sha2::{Digest, Sha256};

#[test]
fn a_space_boots_only_a_signed_untampered_image() {
    // A signed manifest over a kernel and an initramfs.
    let dir = tempfile::tempdir().unwrap();
    let img = dir.path().join("img");
    std::fs::create_dir_all(&img).unwrap();
    std::fs::write(img.join("Image"), b"kernel").unwrap();
    std::fs::write(img.join("initramfs.cpio"), b"initramfs").unwrap();
    let key = sealedoff_image::generate_key().unwrap();
    let mut man = sealedoff_image::Manifest::describe(
        "space",
        "1",
        &[&img.join("Image"), &img.join("initramfs.cpio")],
    )
    .unwrap();
    man.sign(&key);
    man.save(&img.join("manifest.json")).unwrap();

    // Opens an engine that boots the file named, and trusts only this key.
    let open = |kernel: &str| {
        let base = BaseConfig {
            kernel: img.join(kernel),
            initramfs: img.join("initramfs.cpio"),
            trusted_image_key: Some(key.verifying_key()),
            ..base(dir.path())
        };
        SpaceManager::open(
            dir.path(),
            base,
            Box::new(FakeHypervisor::default()),
            Box::new(DevKeyStore::open(dir.path()).unwrap()),
        )
        .unwrap()
    };
    // The signed kernel boots.
    let mut m = open("Image");
    let id = m.create(Kind::Work, None).unwrap().id;
    m.start(&id).unwrap();
    m.lock(&id).unwrap();

    // A kernel that was changed is refused before anything boots.
    std::fs::write(img.join("Image"), b"kernel, tampered").unwrap();
    assert!(matches!(m.start(&id), Err(EngineError::Image(_))));
    // A kernel that is not in the manifest is refused too.
    std::fs::write(img.join("other-kernel"), b"kernel").unwrap();
    let mut m2 = open("other-kernel");
    assert!(matches!(m2.start(&id), Err(EngineError::Image(_))));
}

#[test]
fn a_file_that_matched_is_trusted_only_until_it_changes() {
    // Checks are remembered from one run of the engine to the next, so a later engine must still
    // notice a file that was changed in place without changing its size.
    let dir = tempfile::tempdir().unwrap();
    let img = dir.path().join("img");
    std::fs::create_dir_all(&img).unwrap();
    std::fs::write(img.join("Image"), b"kernel").unwrap();
    std::fs::write(img.join("initramfs.cpio"), b"initramfs").unwrap();
    let image = img.join("base.img");
    std::fs::write(&image, vec![7u8; 64 * 4096]).unwrap();
    let key = sealedoff_image::generate_key().unwrap();
    let mut man = sealedoff_image::Manifest::describe(
        "space",
        "1",
        &[&img.join("Image"), &img.join("initramfs.cpio"), &image],
    )
    .unwrap();
    man.sign(&key);
    man.save(&img.join("manifest.json")).unwrap();
    let sha256: [u8; 32] = Sha256::digest(std::fs::read(&image).unwrap()).into();
    // Each call is a new engine over the same folder.
    let open = || {
        SpaceManager::open(
            dir.path(),
            BaseConfig {
                image: image.clone(),
                sha256,
                kernel: img.join("Image"),
                initramfs: img.join("initramfs.cpio"),
                trusted_image_key: Some(key.verifying_key()),
                ..base(dir.path())
            },
            Box::new(FakeHypervisor::default()),
            Box::new(DevKeyStore::open(dir.path()).unwrap()),
        )
        .unwrap()
    };
    // The first engine hashes the files and writes down that they matched.
    let mut m = open();
    let id = m.create(Kind::Work, None).unwrap().id;
    m.start(&id).unwrap();
    m.lock(&id).unwrap();
    assert!(dir.path().join("verified.json").exists());
    // A second engine starts with the remembered checks.
    let mut m = open();
    m.start(&id).unwrap();
    m.lock(&id).unwrap();

    // The file is changed in place, with the same size, and the next engine refuses it.
    std::fs::write(img.join("Image"), b"KERNEL").unwrap();
    assert!(matches!(open().start(&id), Err(EngineError::Image(_))));
    std::fs::write(img.join("Image"), b"kernel").unwrap();
    let mut base = std::fs::read(&image).unwrap();
    base[4096] ^= 1;
    std::fs::write(&image, base).unwrap();
    assert!(open().start(&id).is_err(), "a changed base is hashed again");
}
