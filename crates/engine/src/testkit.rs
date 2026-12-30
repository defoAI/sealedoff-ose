// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Gives the tests an engine without real virtual machines, and made-up results of builds.
//!
//! The engine runs on the fake hypervisor and the development key store, with two tiny images.
//! Nothing here protects anything, so it is compiled only for tests and for the feature `dev-keys`.
//!
//! Where it fits:
//! - The unit tests in `src/` use all of it; the tests in `tests/` use the first part. The fake
//!   hypervisor is in the crate `sealedoff_hypervisor`, and the key store in `devkeys.rs`.

use crate::devkeys::DevKeyStore;
use crate::{BaseConfig, SpaceManager};
use sealedoff_hypervisor::{fake::FakeHypervisor, Hypervisor, KeyStore};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;

/// Returns the engine's configuration with the two images a Space needs. They are tiny, and are
/// made in `dir` the first time.
pub fn base(dir: &Path) -> BaseConfig {
    let (image, private_image) = (dir.join("base.img"), dir.join("private.img"));
    if !image.exists() {
        fs::write(&image, vec![7u8; 64 * 4096]).unwrap();
        fs::write(&private_image, vec![0u8; 32 * 4096]).unwrap();
    }
    let sha = |p: &Path| -> [u8; 32] { Sha256::digest(fs::read(p).unwrap()).into() };
    BaseConfig {
        sha256: sha(&image),
        image,
        kernel: "Image".into(),
        initramfs: "initramfs.cpio".into(),
        private_sha256: sha(&private_image),
        private_image,
        trusted_image_key: None,
    }
}

/// Opens an engine over the state folder `dir`, with this hypervisor and key store.
pub fn open(dir: &Path, vms: Box<dyn Hypervisor>, keys: Box<dyn KeyStore>) -> SpaceManager {
    let mut m = SpaceManager::open(dir, base(dir), vms, keys).unwrap();
    // The images are tiny, so the check for free room, which is meant for real builds, is turned
    // off.
    m.set_build_room(0);
    m
}

/// Opens an engine over `dir`, with the fake hypervisor and the development key store.
pub fn manager(dir: &Path) -> SpaceManager {
    open(
        dir,
        Box::new(FakeHypervisor::default()),
        Box::new(DevKeyStore::open(dir).unwrap()),
    )
}

/// Returns the length of a Space's disk and the hash of all that is in it. Two disks have the same exactly if
/// their bytes are the same. A disk is as long as it may grow, and nearly all of it is empty, so the empty
/// parts are skipped: read whole, it would fill the memory.
pub fn content(disk: &Path) -> (u64, [u8; 32]) {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::FileExt;
    let f = fs::File::open(disk).unwrap();
    let len = f.metadata().unwrap().len();
    // SAFETY: the descriptor is open for as long as `f` lives, and the call changes only its position.
    let next = |at: u64, what| unsafe { libc::lseek(f.as_raw_fd(), at as i64, what) };
    let (mut hash, mut at, mut block) = (Sha256::new(), 0, vec![0; 64 * 1024]);
    while at < len {
        // There is nothing but empty space from here on, if no data follows.
        let Ok(from) = u64::try_from(next(at, libc::SEEK_DATA)) else {
            break;
        };
        let to = u64::try_from(next(from, libc::SEEK_HOLE)).unwrap_or(len);
        at = from - from % block.len() as u64;
        while at < to {
            let n = (len - at).min(block.len() as u64) as usize;
            f.read_exact_at(&mut block[..n], at).unwrap();
            // Zeros that were written count as empty space, whichever way the disk keeps them.
            if block[..n].iter().any(|b| *b != 0) {
                hash.update(at.to_le_bytes());
                hash.update(&block[..n]);
            }
            at += n as u64;
        }
    }
    (len, hash.finalize().into())
}

/// Changes a byte in the middle and the last one of a Space's disk, as a running Space would. Its beginning
/// says that it is a disk, and stays.
pub fn change_disk(disk: &Path) {
    use std::os::unix::fs::FileExt;
    let f = fs::File::options()
        .read(true)
        .write(true)
        .open(disk)
        .unwrap();
    let len = f.metadata().unwrap().len();
    for at in [len / 2, len - 1] {
        let mut b = [0];
        f.read_exact_at(&mut b, at).unwrap();
        f.write_all_at(&[b[0] ^ 0xff], at).unwrap();
    }
}

/// Lets the sealed record `rel` of `dir` be written, or makes every write of it fail as on a full
/// disk. All other records can still be written.
#[cfg(test)]
pub(crate) fn can_write(dir: &Path, rel: &str, can: bool) {
    let in_the_way = dir.join(format!("{rel}.new.tmp"));
    match can {
        true => fs::remove_dir(in_the_way).unwrap(),
        false => fs::create_dir(in_the_way).unwrap(),
    }
}

/// Returns the text of record `rel`, decrypted. Its seal is not checked.
#[cfg(test)]
pub(crate) fn text_of(dir: &Path, rel: &str) -> String {
    let key = DevKeyStore::open(dir).unwrap().integrity_key().unwrap();
    crate::sealed::StateRoot::open(dir, Some(*key)).text_of(rel)
}

#[cfg(test)]
pub(crate) use builds::*;

/// Results of builds as a builder VM would give them, for the engine's own tests.
#[cfg(test)]
mod builds {
    use crate::kinds::Kind;
    use crate::templates::{BuildRequest, Built, Change};
    use crate::{hex, SpaceManager};
    use sealedoff_protocol::{InstalledApp, PackageChange};
    use sha2::{Digest, Sha256};
    use std::fs;
    use std::sync::Arc;

    /// Returns an app of this id from this package.
    pub(crate) fn app(id: &str, package: &str) -> InstalledApp {
        InstalledApp {
            id: id.into(),
            name: id.into(),
            package: package.into(),
        }
    }

    /// Returns what a builder VM would give back: a version whose image is filled with `fill`,
    /// holding these apps.
    pub(crate) fn built(
        m: &SpaceManager,
        template: &str,
        fill: u8,
        recipe: &[&str],
        apps: Vec<InstalledApp>,
        change: Change,
    ) -> Built {
        let images = m.images_dir();
        fs::create_dir_all(&images).unwrap();
        // The image is named after its hash and has its chunk table, like a real one.
        let bytes = vec![fill; 64 * 4096];
        let sha = hex(&Sha256::digest(&bytes));
        let name = format!("{}.img", &sha[..16]);
        let mut chunks = sealedoff_storage::ChunkTable::builder();
        chunks.update(&bytes);
        fs::write(images.join(&name), bytes).unwrap();
        // The build of an ordinary change; a test sets the other fields itself.
        Built {
            template: template.into(),
            image: Some((name, sha, Arc::new(chunks.finish()))),
            start_sha: m.template(template).unwrap().current.sha256.clone(),
            parent: m.signed(),
            apps,
            recipe: recipe.iter().map(|p| p.to_string()).collect(),
            kits: Vec::new(),
            languages: Some(m.languages_for(template)),
            for_languages: false,
            change,
            upgrade: false,
            changes: Vec::new(),
            without: Vec::new(),
            kit_files: None,
            from_base: false,
        }
    }

    /// Returns a build like [`built`], which also holds `kits`.
    pub(crate) fn built_kits(
        m: &SpaceManager,
        template: &str,
        fill: u8,
        kits: &[&str],
        apps: Vec<InstalledApp>,
    ) -> Built {
        let recipe = m.template(template).unwrap().recipe.clone();
        let recipe: Vec<&str> = recipe.iter().map(String::as_str).collect();
        let mut b = built(m, template, fill, &recipe, apps, Change::Install);
        b.kits = kits.iter().map(|k| k.to_string()).collect();
        b
    }

    /// Returns the change of a package from version `old` to `new`.
    pub(crate) fn change(name: &str, old: &str, new: &str) -> PackageChange {
        PackageChange {
            name: name.into(),
            old: old.into(),
            new: new.into(),
        }
    }

    /// Builds the template Everyday once with these apps, makes a Space on it, and returns the
    /// Space's id.
    pub(crate) fn everyday(m: &mut SpaceManager, apps: &[&str]) -> String {
        m.prepare_build("everyday", BuildRequest::default())
            .unwrap();
        let held = apps.iter().map(|a| app(a, a)).collect();
        let b = built(m, "everyday", 1, apps, held, Change::Build);
        m.commit_build(b).unwrap();
        m.create(Kind::Work, None).unwrap().id
    }

    /// Records an update of Everyday, as its builder would give it back. `fill` is what the new
    /// image is filled with, or `None` when no package changed.
    pub(crate) fn updated(
        m: &mut SpaceManager,
        fill: Option<u8>,
        apps: &[&str],
        moved: &[PackageChange],
    ) {
        let req = BuildRequest {
            upgrade: true,
            ..Default::default()
        };
        m.prepare_build("everyday", req).unwrap();
        let held = apps.iter().map(|a| app(a, a)).collect();
        let mut b = built(m, "everyday", fill.unwrap_or(0), apps, held, Change::Update);
        if fill.is_none() {
            let (file, ..) = b.image.take().unwrap();
            fs::remove_file(m.images_dir().join(file)).unwrap();
        }
        b.upgrade = true;
        b.changes = moved.to_vec();
        m.commit_build(b).unwrap();
    }

    /// Makes Everyday look as if it was last updated `days` days and a minute ago.
    pub(crate) fn aged(m: &mut SpaceManager, days: u64) {
        let t = m.template_mut("everyday").unwrap();
        t.updated_at = Some(crate::now() - days * DAY - 60);
    }

    pub(crate) use crate::DAY;
}
