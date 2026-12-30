// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks boot files and disk images before they are used.
//!
//! A Space may boot only from files whose hashes are signed or sealed. Images are gigabytes in
//! size, so hashing one at every start would take too long. An image is therefore hashed once. A
//! sealed record then keeps its hash together with the file's *fingerprint* (device, inode, size
//! and times), and a table with the hash of every chunk checks each later read. A file is hashed
//! again as soon as its fingerprint has changed or the record's seal does not hold.
//!
//! How it works:
//! 1. `verify_boot_files` checks the signed manifest of the kernel, the initramfs and the base
//!    images at every start.
//! 2. `verified_base` opens an image with its chunk table, and hashes it only if it has no valid
//!    record.
//! 3. `crates/desktop-macos` calls `images_to_check` ahead of a start, hashes those images without
//!    the engine's lock ([`ImageCheck::run`]), and records the result with `image_checked`.
//!
//! Where it fits:
//! - `start.rs` and the template builder call this before they serve a disk; `templates/commit.rs`
//!   records a newly built image.
//! - The manifest is in `crates/image`, and the chunk table in `crates/storage`.

use crate::{hex, sealed, sha256_of_hex, EngineError, SpaceManager};
use sealedoff_storage::BaseImage;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};

/// What tells whether a file may have changed: its device, inode, size, and the times of its last
/// change of content and of status, in nanoseconds.
type Fingerprint = (u64, u64, u64, i64, i64);

/// A disk image that still has to be hashed. This can be done without the engine, because it may
/// take many seconds.
pub struct ImageCheck {
    pub(crate) path: PathBuf,
    /// The hash it must have, in hexadecimal.
    pub(crate) sha: String,
}

/// An image that matched its hash, for [`SpaceManager::image_checked`] to record.
pub struct CheckedImage {
    pub(crate) path: PathBuf,
    pub(crate) sha: String,
    /// Its fingerprint from before it was hashed.
    pub(crate) print: Fingerprint,
    pub(crate) table: std::sync::Arc<sealedoff_storage::ChunkTable>,
}

impl ImageCheck {
    /// Returns the file to be hashed.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Hashes the image. Returns `None` when it can't be read or doesn't match; the start that
    /// needs it then checks it again and reports what is wrong.
    pub fn run(&self) -> Option<CheckedImage> {
        // The fingerprint is taken before hashing, so that a change meanwhile makes the result
        // void.
        let print = fingerprint(&self.path).ok()?;
        let sha = sha256_of_hex(&self.sha)?;
        let began = std::time::Instant::now();
        let image = BaseImage::open(File::open(&self.path).ok()?, &sha).ok();
        sealedoff_devlog::took("disk", "-", began, std::time::Duration::ZERO, || {
            let file = self.path.file_name().unwrap_or_default().to_string_lossy();
            let how = if image.is_some() {
                "matches"
            } else {
                "does not match"
            };
            format!("image {file} hashed: {how}")
        });
        let image = image?;
        Some(CheckedImage {
            path: self.path.clone(),
            sha: self.sha.clone(),
            print,
            table: image.table(),
        })
    }
}

/// The files whose hash has matched, so that a Space starts without hashing gigabytes again. A file
/// is trusted only while its fingerprint is unchanged. Any write, or a swapped file, changes the
/// status time or the inode, and a user cannot set the status time back. The record counts only
/// while its seal holds.
pub(crate) struct Verified {
    /// For each file its fingerprint, its SHA-256, and the digest of its chunk table (empty for a
    /// boot file, which has none).
    pub(crate) files: BTreeMap<String, (Fingerprint, String, String)>,
    /// Whether anything was added, so that the record must be written.
    pub(crate) changed: bool,
}

impl Verified {
    /// Reads the record. If its seal does not hold, no file counts as checked, and every image is
    /// hashed again.
    fn from_record(r: sealed::Record) -> Self {
        let files = match r {
            // A record this version can't read counts as empty too. It holds nothing that the user
            // would miss.
            sealed::Record::Trusted(b) => serde_json::from_slice(&b).unwrap_or_default(),
            _ => BTreeMap::new(),
        };
        Self {
            files,
            changed: false,
        }
    }

    /// Returns the bytes of the record to write, or `None` if nothing changed.
    fn changed_bytes(&self) -> std::io::Result<Option<Vec<u8>>> {
        if !self.changed {
            return Ok(None);
        }
        serde_json::to_vec(&self.files)
            .map(Some)
            .map_err(std::io::Error::other)
    }

    /// Returns how many files the record vouches for.
    #[cfg(test)]
    fn trusted_files(&self) -> usize {
        self.files.len()
    }

    /// Returns the digest of the chunk table if `file` is recorded with this fingerprint and this
    /// hash.
    pub(crate) fn matches(&self, file: &Path, print: Fingerprint, sha256: &str) -> Option<String> {
        match self.files.get(&file.to_string_lossy().into_owned()) {
            Some((p, s, t)) if *p == print && s == sha256 => Some(t.clone()),
            _ => None,
        }
    }

    /// Returns whether `file` is recorded with this fingerprint and this hash. For boot files,
    /// which have no chunk table.
    pub(crate) fn matches_file(&self, file: &Path, print: Fingerprint, sha256: &str) -> bool {
        self.matches(file, print, sha256).is_some()
    }

    /// Records that `file` has the hash `sha256` and a chunk table with the digest `table`. `print`
    /// must have been taken before hashing: if the file has changed since, nothing is recorded, and
    /// it is hashed again next time.
    pub(crate) fn record(&mut self, file: &Path, print: Fingerprint, sha256: &str, table: &str) {
        if fingerprint(file).ok() == Some(print) {
            self.files.insert(
                file.to_string_lossy().into_owned(),
                (print, sha256.to_string(), table.to_string()),
            );
            self.changed = true;
        }
    }
}

/// Returns the fingerprint of the file at `path`.
pub(crate) fn fingerprint(path: &Path) -> std::io::Result<Fingerprint> {
    use std::os::unix::fs::MetadataExt;
    let m = fs::metadata(path)?;
    Ok((
        m.dev(),
        m.ino(),
        m.size(),
        m.mtime() * 1_000_000_000 + m.mtime_nsec(),
        m.ctime() * 1_000_000_000 + m.ctime_nsec(),
    ))
}

impl SpaceManager {
    /// Checks the signed manifest and the files it names, before any VM boots and before its disk
    /// is served. The signature is checked at every start, and a file's hash only when the file has
    /// changed since it last matched (see [`Verified`]).
    pub(crate) fn verify_boot_files(&self) -> Result<(), EngineError> {
        let Some(key) = &self.base.trusted_image_key else {
            return Ok(());
        };
        let dir = self.base.initramfs.parent().unwrap_or(Path::new("."));
        let manifest = sealedoff_image::Manifest::load(&dir.join("manifest.json"))?;
        manifest.verify_signature(key)?;
        // The kernel and the initramfs must be among the signed files.
        for f in [&self.base.kernel, &self.base.initramfs] {
            let name = f
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            if f.parent() != Some(dir) || !manifest.files.iter().any(|e| e.name == name) {
                return Err(sealedoff_image::ImageError::Missing(name).into());
            }
        }
        let mut verified = self.verified();
        // Every signed file must match its hash.
        for entry in &manifest.files {
            let path = dir.join(&entry.name);
            let print = fingerprint(&path)
                .map_err(|_| sealedoff_image::ImageError::Missing(entry.name.clone()))?;
            if !verified.matches_file(&path, print, &entry.sha256) {
                if path == self.base.image || path == self.base.private_image {
                    // For a disk image, one pass gives both its hash and its chunk table, so it
                    // need not be read again before it is served.
                    let check = ImageCheck {
                        path: path.clone(),
                        sha: entry.sha256.clone(),
                    };
                    match check.run() {
                        Some(done) => {
                            self.save_chunks(&done.sha, &done.table)?;
                            verified.record(
                                &path,
                                done.print,
                                &done.sha,
                                &hex(&done.table.digest()),
                            );
                            continue;
                        }
                        // Let the manifest's own check report what is wrong.
                        None => entry.check(dir)?,
                    }
                } else {
                    entry.check(dir)?;
                }
                verified.record(&path, print, &entry.sha256, "");
            }
        }
        self.save_verified(&verified)?;
        Ok(())
    }

    /// Returns the disk images that a start would have to hash first, because they are new or have
    /// changed since they last matched, for example after an app update. `of` limits this to the
    /// images that one Space needs. Every click waits for the engine's lock, so images must not be
    /// hashed under it.
    pub fn images_to_check(&self, of: Option<&str>) -> Vec<ImageCheck> {
        let template = of.and_then(|id| self.space(id)?.template.as_deref());
        let mut all = vec![
            (self.base.image.clone(), hex(&self.base.sha256)),
            (
                self.base.private_image.clone(),
                hex(&self.base.private_sha256),
            ),
        ];
        all.extend(
            self.template_images()
                .into_iter()
                .filter(|(id, _, _)| of.is_none() || Some(id.as_str()) == template)
                .map(|(_, path, sha)| (path, sha)),
        );
        let verified = self.verified();
        let mut seen = std::collections::BTreeSet::new();
        all.into_iter()
            .filter(|(path, _)| seen.insert(path.clone()))
            .filter(|(path, sha)| {
                fingerprint(path).is_ok_and(|print| {
                    verified
                        .matches(path, print, sha)
                        .is_none_or(|table| table.is_empty() || !self.chunks_path(sha).exists())
                })
            })
            .map(|(path, sha)| ImageCheck { path, sha })
            .collect()
    }

    /// Records an image that [`ImageCheck::run`] found to match, unless it has changed since.
    pub fn image_checked(&self, done: CheckedImage) -> Result<(), EngineError> {
        self.save_chunks(&done.sha, &done.table)?;
        let mut verified = self.verified();
        verified.record(
            &done.path,
            done.print,
            &done.sha,
            &hex(&done.table.digest()),
        );
        self.save_verified(&verified)
    }

    /// Reads the record of files whose hash matched.
    pub(crate) fn verified(&self) -> Verified {
        Verified::from_record(self.root.read("verified.json"))
    }

    /// Writes the record of hashed files, sealed, if it has changed.
    pub(crate) fn save_verified(&self, v: &Verified) -> Result<(), EngineError> {
        if let Some(bytes) = v.changed_bytes()? {
            self.root.write("verified.json", &bytes)?;
        }
        Ok(())
    }

    /// Opens the signed base image. It is hashed only if it has changed since it last matched.
    pub(crate) fn base_image(&self) -> Result<BaseImage<File>, EngineError> {
        self.verified_base(&self.base.image, &self.base.sha256)
    }

    /// Opens the empty image over which every Space's home disk is laid.
    pub(crate) fn private_base(&self) -> Result<BaseImage<File>, EngineError> {
        self.verified_base(&self.base.private_image, &self.base.private_sha256)
    }

    /// Opens the image at `path`, which must have the hash `sha256`. It is hashed only if it has
    /// changed since it last matched.
    pub(crate) fn verified_base(
        &self,
        path: &Path,
        sha256: &[u8; 32],
    ) -> Result<BaseImage<File>, EngineError> {
        let print = fingerprint(path)?;
        let sha = hex(sha256);
        let mut verified = self.verified();
        // The image was checked before, and its chunk table is intact. Every read is checked
        // against that table, so the file can't change under a running Space without being noticed.
        if let Some(digest) = verified.matches(path, print, &sha) {
            if let Some(t) = self.load_chunks(&sha, &digest) {
                return Ok(BaseImage::open_with_table(
                    File::open(path)?,
                    std::sync::Arc::new(t),
                )?);
            }
        }
        let image = BaseImage::open(File::open(path)?, sha256)?;
        let table = image.table();
        self.save_chunks(&sha, &table)?;
        verified.record(path, print, &sha, &hex(&table.digest()));
        self.save_verified(&verified)?;
        Ok(image)
    }

    /// Returns where the chunk table of an image is kept, by the image's hash.
    fn chunks_path(&self, sha: &str) -> PathBuf {
        self.dir.join("verified").join(format!("{sha}.chunks"))
    }

    /// Reads the chunk table of an image. Returns `None` if it is missing or is not the one that
    /// the sealed record names.
    fn load_chunks(&self, sha: &str, digest: &str) -> Option<sealedoff_storage::ChunkTable> {
        let t = sealedoff_storage::ChunkTable::from_bytes(&fs::read(self.chunks_path(sha)).ok()?)?;
        (hex(&t.digest()) == digest).then_some(t)
    }

    /// Writes the chunk table of an image, in one step.
    pub(crate) fn save_chunks(
        &self,
        sha: &str,
        t: &sealedoff_storage::ChunkTable,
    ) -> Result<(), EngineError> {
        fs::create_dir_all(self.dir.join("verified"))?;
        let path = self.chunks_path(sha);
        let tmp = path.with_extension("new");
        fs::write(&tmp, t.to_bytes())?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::manager;

    /// An image is hashed once, ahead of the start that needs it. A changed image is not recorded,
    /// so the start still refuses it.
    #[test]
    fn images_are_checked_ahead_of_a_start() {
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path());
        let todo = m.images_to_check(None);
        assert!(!todo.is_empty());
        for c in todo {
            m.image_checked(c.run().expect("it matches")).unwrap();
        }
        assert!(m.images_to_check(None).is_empty(), "nothing left to hash");
        // An image that was changed in place must be checked again, and is not recorded.
        let mut bytes = fs::read(&m.base.image).unwrap();
        bytes[0] ^= 1;
        fs::write(&m.base.image, bytes).unwrap();
        let todo = m.images_to_check(None);
        assert_eq!(todo.len(), 1);
        assert_eq!(todo[0].path(), m.base.image);
        assert!(todo[0].run().is_none());
        assert!(m.base_image().is_err(), "a start refuses it");
        // An image that changes between the check and the record is not trusted.
        let sound = m.private_base().unwrap();
        drop(sound);
        let c = crate::ImageCheck {
            path: m.base.private_image.clone(),
            sha: crate::hex(&m.base.private_sha256),
        };
        let done = c.run().unwrap();
        let mut bytes = fs::read(&m.base.private_image).unwrap();
        bytes[0] ^= 1;
        fs::write(&m.base.private_image, bytes).unwrap();
        m.image_checked(done).unwrap();
        assert!(m.private_base().is_err(), "changed since: refused");
    }

    /// The record of already-hashed images is believed only while its seal holds. If it is changed
    /// or deleted, images are hashed again.
    #[test]
    fn the_hash_cache_is_believed_only_when_sealed() {
        let dir = tempfile::tempdir().unwrap();
        let m = manager(dir.path());
        m.base_image().unwrap();
        assert!(m.verified().trusted_files() > 0);
        let path = dir.path().join("verified.json");
        let mut forged = fs::read(&path).unwrap();
        let at = forged.len() - 3;
        forged[at] ^= 1;
        fs::write(&path, forged).unwrap();
        assert_eq!(m.verified().trusted_files(), 0, "changed");
        m.base_image().unwrap();
        assert!(m.verified().trusted_files() > 0, "hashed again and sealed");
        fs::remove_file(&path).unwrap();
        assert_eq!(m.verified().trusted_files(), 0, "deleted");
    }
}
