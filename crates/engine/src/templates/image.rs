// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Writes the image of a new template version from the image a build started on and what the build
//! changed.
//!
//! The file is read through the build's layers, hashed and written in one pass, so that several
//! gigabytes are read only once. Runs of zeros take no room on the disk. The image is named after
//! its hash, so two templates that built the same thing share one file.
//!
//! Where it fits:
//! - Called by `build.rs` at the end of a build. `commit.rs` keeps the chunk table that is made
//!   here, and every later read of the image is checked against it.

use crate::{hex, punch_hole, remove_said, EngineError};
use sealedoff_storage::{Layered, SECTOR};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Arc;

/// Writes the new version's image into `dir`, and returns its file name, its hash and its chunk
/// table.
///
/// `layered` is the start image with the build's changed sectors over it. `progress` gets the bytes
/// done and the total, and answers whether to go on. If the writing fails or is stopped, the
/// half-written file is deleted.
pub(crate) fn flatten(
    layered: &mut Layered<File, File>,
    dir: &Path,
    template: &str,
    progress: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<(String, String, Arc<sealedoff_storage::ChunkTable>), EngineError> {
    // Only one build per template runs at a time, so nothing else writes this file.
    let tmp = dir.join(format!("version-{template}.tmp"));
    let out = flatten_into(layered, dir, &tmp, progress);
    if out.is_err() {
        remove_said(&tmp);
    }
    out
}

/// Writes the image to `tmp`, then renames it to its final name in `dir`.
fn flatten_into(
    layered: &mut Layered<File, File>,
    dir: &Path,
    tmp: &Path,
    progress: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<(String, String, Arc<sealedoff_storage::ChunkTable>), EngineError> {
    /// How much is read and written at a time.
    const CHUNK: usize = 256 * SECTOR;
    /// After how many bytes the progress is reported.
    const SAY_EVERY: u64 = 64 << 20;
    let mut out = File::create(tmp)?;
    let total = layered.sectors() * SECTOR as u64;
    let mut hasher = Sha256::new();
    // The new image's chunk table is made from the bytes as they are written.
    let mut chunks = sealedoff_storage::ChunkTable::builder();
    let mut chunk = vec![0u8; CHUNK];
    let mut at = 0u64;
    // Runs of zero chunks, to be punched out afterwards, because APFS fills gaps of less than about
    // 32 MB between writes with real zeros.
    let mut zeros: Vec<(u64, u64)> = Vec::new();
    while at < total {
        let len = CHUNK.min((total - at) as usize);
        let buf = &mut chunk[..len];
        let first = at / SECTOR as u64;
        // Every sector is read through the layers. The start image's sectors are checked against
        // its chunk table there, and never read directly from its path.
        layered.read_sectors(first, buf)?;
        sealedoff_storage::hash_with_chunks(&mut hasher, &mut chunks, buf);
        if buf.iter().any(|b| *b != 0) {
            out.seek(SeekFrom::Start(at))?;
            out.write_all(buf)?;
        } else {
            match zeros.last_mut() {
                Some((start, run)) if *start + *run == at => *run += len as u64,
                _ => zeros.push((at, len as u64)),
            }
        }
        at += len as u64;
        // Report the progress, and stop if the build was cancelled.
        if (at.is_multiple_of(SAY_EVERY) || at == total) && !progress(at, total) {
            return Err(EngineError::Stopped(crate::jobs::Stop::Cancelled));
        }
    }
    // Everything is written. Give back the room of the zeros, and make sure the file is on the
    // disk.
    out.set_len(total)?;
    out.sync_all()?;
    for (start, len) in zeros {
        punch_hole(&out, start, len);
    }
    out.sync_all()?;
    drop(out);
    // Name the image after its hash.
    let sha = hex(&hasher.finalize());
    let name = format!("{}.img", &sha[..16]);
    let dest = dir.join(&name);
    if dest.exists() {
        // Another template built exactly the same image, so share that file.
        remove_said(tmp);
    } else {
        fs::rename(tmp, dest)?;
    }
    Ok((name, sha, Arc::new(chunks.finish())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_rw;
    use sealedoff_storage::{BaseImage, VolumeKey};

    /// A new version is the base with the build's sectors over it, its name and hash are those of
    /// its bytes, and zeros take no room.
    #[test]
    fn a_version_is_the_base_with_the_build_written_over_it() {
        let dir = tempfile::tempdir().unwrap();
        let base_path = dir.path().join("base.img");
        // A base with two written sectors and zeros in between.
        let sectors = 8192u64; // 32 MiB, several chunks with zero runs between them
        let mut base = vec![0u8; (sectors as usize) * SECTOR];
        base[..SECTOR].fill(1);
        base[(1000 * SECTOR)..(1001 * SECTOR)].fill(2);
        fs::write(&base_path, &base).unwrap();
        let top = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(dir.path().join("top"))
            .unwrap();
        let base_sha: [u8; 32] = Sha256::digest(&base).into();
        // The build changes one of them and writes the last sector.
        let mut layered = Layered::create(
            BaseImage::open(File::open(&base_path).unwrap(), &base_sha).unwrap(),
            top,
            &VolumeKey::generate().unwrap(),
        )
        .unwrap();
        layered.write_sector(1000, &[3u8; SECTOR]).unwrap();
        layered.write_sector(sectors - 1, &[4u8; SECTOR]).unwrap();
        let mut seen = Vec::new();
        let (name, sha, table) = flatten(&mut layered, dir.path(), "t", &mut |d, t| {
            seen.push((d, t));
            true
        })
        .unwrap();
        assert_eq!(
            seen.last().map(|(d, t)| d == t),
            Some(true),
            "it reports reaching the end"
        );

        // The image must be exactly the base with those changes.
        let mut want = base.clone();
        want[(1000 * SECTOR)..(1001 * SECTOR)].fill(3);
        want[((sectors - 1) as usize * SECTOR)..].fill(4);
        let got = fs::read(dir.path().join(&name)).unwrap();
        assert!(got == want, "the version's bytes");
        assert_eq!(sha, hex(&Sha256::digest(&want)));
        assert_eq!(name, format!("{}.img", &sha[..16]));
        use std::os::unix::fs::MetadataExt;
        let used = fs::metadata(dir.path().join(&name)).unwrap().blocks() * 512;
        assert!(used < 8 << 20, "zeros stay holes ({used} bytes used)");
        // The chunk table made while writing is the one that reading the image again gives.
        let again = BaseImage::open(
            File::open(dir.path().join(&name)).unwrap(),
            &Sha256::digest(&want).into(),
        )
        .unwrap()
        .table();
        assert_eq!(*again, *table);
    }

    /// An image that is changed after it was checked is never read, neither by a build nor by a
    /// Space.
    #[test]
    fn a_start_image_changed_under_a_build_fails_it_and_becomes_no_version() {
        let dir = tempfile::tempdir().unwrap();
        let base_path = dir.path().join("base.img");
        let sectors = 1024u64;
        let base = vec![5u8; (sectors as usize) * SECTOR];
        fs::write(&base_path, &base).unwrap();
        let sha: [u8; 32] = Sha256::digest(&base).into();
        let checked = BaseImage::open(File::open(&base_path).unwrap(), &sha).unwrap();
        let table = checked.table();
        // A process of the user writes into the image after the check.
        let mut f = fs::OpenOptions::new().write(true).open(&base_path).unwrap();
        f.seek(SeekFrom::Start(300 * SECTOR as u64)).unwrap();
        f.write_all(&[0xEE; SECTOR]).unwrap();
        drop(f);
        let top = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(dir.path().join("top"))
            .unwrap();
        let mut layered = Layered::create(
            BaseImage::open_with_table(File::open(&base_path).unwrap(), table).unwrap(),
            top,
            &VolumeKey::generate().unwrap(),
        )
        .unwrap();
        let mut out = [0u8; SECTOR];
        layered.read_sector(10, &mut out).unwrap();
        assert_eq!(out, [5u8; SECTOR], "untouched chunks still read");
        assert!(
            layered.read_sector(300, &mut out).is_err(),
            "the changed chunk is refused"
        );
        let images = dir.path().join("images");
        fs::create_dir_all(&images).unwrap();
        assert!(flatten(&mut layered, &images, "t", &mut |_, _| true).is_err());
        assert_eq!(
            fs::read_dir(&images).unwrap().count(),
            0,
            "what it wrote is gone"
        );
        // A cancelled one leaves nothing either.
        let top = file_rw(&dir.path().join("top"), true).unwrap();
        fs::write(&base_path, &base).unwrap();
        let mut whole = Layered::create(
            BaseImage::open(File::open(&base_path).unwrap(), &sha).unwrap(),
            top,
            &VolumeKey::generate().unwrap(),
        )
        .unwrap();
        assert!(matches!(
            flatten(&mut whole, &images, "t", &mut |_, _| false),
            Err(EngineError::Stopped(crate::jobs::Stop::Cancelled))
        ));
        assert_eq!(fs::read_dir(&images).unwrap().count(), 0);
    }
}
