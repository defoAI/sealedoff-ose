// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks a disk of two layers: what a Space writes stays in its own layer, and nothing of it can
//! be read after a reset.
//!
//! Where it fits:
//! - Tests `src/layered.rs`. The check of single chunks of a base is tested with the engine's
//!   images.

use sealedoff_storage::*;
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::Arc;

/// The size of the test's base image.
const SECTORS: u64 = 40;

fn base_bytes() -> Vec<u8> {
    (0..SECTORS as usize * SECTOR)
        .map(|i| (i / SECTOR) as u8)
        .collect()
}

fn base() -> BaseImage<Cursor<Vec<u8>>> {
    let bytes = base_bytes();
    let hash: [u8; 32] = Sha256::digest(&bytes).into();
    BaseImage::open(Cursor::new(bytes), &hash).unwrap()
}

#[test]
fn reads_fall_through_to_the_base_until_the_space_writes() {
    let key = VolumeKey::generate().unwrap();
    let mut disk = Layered::create(base(), Cursor::new(Vec::new()), &key).unwrap();
    let mut buf = vec![0u8; SECTOR];
    disk.read_sector(7, &mut buf).unwrap();
    assert!(buf.iter().all(|&b| b == 7));
    disk.write_sector(7, &vec![0xEE; SECTOR]).unwrap();
    disk.read_sector(7, &mut buf).unwrap();
    assert!(buf.iter().all(|&b| b == 0xEE));
    disk.read_sector(8, &mut buf).unwrap();
    assert!(
        buf.iter().all(|&b| b == 8),
        "neighbours still come from the base"
    );
    assert_eq!(disk.written_sectors(), 1);
}

#[test]
fn the_base_is_never_changed() {
    let key = VolumeKey::generate().unwrap();
    let mut disk = Layered::create(base(), Cursor::new(Vec::new()), &key).unwrap();
    for n in 0..SECTORS {
        disk.write_sector(n, &vec![0xAB; SECTOR]).unwrap();
    }
    // `BaseImage` can only read its device. That the image still matches its hash proves that it
    // was not changed.
    drop(disk);
    let bytes = base_bytes();
    let hash: [u8; 32] = Sha256::digest(&bytes).into();
    assert!(BaseImage::open(Cursor::new(bytes), &hash).is_ok());
}

#[test]
fn a_persistent_space_keeps_its_changes_across_reopen() {
    let key = VolumeKey::generate().unwrap();
    let mut disk = Layered::create(base(), Cursor::new(Vec::new()), &key).unwrap();
    disk.write_sector(3, &vec![0x33; SECTOR]).unwrap();
    let (_, top) = disk.into_parts();
    let mut disk = Layered::open(base(), top, &key).unwrap();
    let mut buf = vec![0u8; SECTOR];
    disk.read_sector(3, &mut buf).unwrap();
    assert!(buf.iter().all(|&b| b == 0x33));
    assert_eq!(disk.written_sectors(), 1);
}

#[test]
fn a_new_layer_returns_to_the_base_and_the_old_one_is_unreadable() {
    let old_key = VolumeKey::generate().unwrap();
    let mut disk = Layered::create(base(), Cursor::new(Vec::new()), &old_key).unwrap();
    disk.write_sector(5, &vec![0x55; SECTOR]).unwrap();
    // The old top layer, as an attacker with the disk might have kept it.
    let (b, stolen) = disk.into_parts();

    let new_key = VolumeKey::generate().unwrap();
    let mut disk = Layered::create(b, Cursor::new(Vec::new()), &new_key).unwrap();
    let mut buf = vec![0u8; SECTOR];
    disk.read_sector(5, &mut buf).unwrap();
    assert!(buf.iter().all(|&b| b == 5), "back to the clean image");
    assert_eq!(disk.written_sectors(), 0);

    // Without the old key, the kept layer does not open.
    let wrong = VolumeKey::generate().unwrap();
    assert!(matches!(
        Layered::open(base(), stolen, &wrong),
        Err(StorageError::WrongKey)
    ));
}

/// A device that has no room for the bitmap while `full` is set. A full Mac disk is like that for
/// blocks that a snapshot shares.
#[derive(Clone)]
struct Full {
    data: Cursor<Vec<u8>>,
    full: Arc<AtomicBool>,
}

impl Read for Full {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.data.read(b)
    }
}
impl Seek for Full {
    fn seek(&mut self, p: SeekFrom) -> std::io::Result<u64> {
        self.data.seek(p)
    }
}
impl Write for Full {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        // The bitmap is the volume's first sector after the header.
        if self.full.load(SeqCst) && self.data.position() == SECTOR as u64 {
            return Err(std::io::ErrorKind::StorageFull.into());
        }
        self.data.write(b)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl Durable for Full {}

/// When a write or a flush has succeeded, its data is there after the disk is opened again, even if
/// the bitmap could not be saved at first.
#[test]
fn a_bitmap_write_that_failed_is_made_good_before_anything_is_answered_as_done() {
    /// What is done after the failure: another write, or a flush.
    type Again = fn(&mut Layered<Cursor<Vec<u8>>, Full>, &[u8]) -> Result<(), StorageError>;
    let key = VolumeKey::generate().unwrap();
    let full = Arc::new(AtomicBool::new(false));
    let device = Full {
        data: Cursor::new(Vec::new()),
        full: full.clone(),
    };
    let data = vec![0x77; SECTOR];
    let retry: [Again; 3] = [
        |d, data| d.write_sector(6, data),
        |d, data| d.write_sectors(6, data),
        |d, _| d.sync(),
    ];
    for again in retry {
        let mut disk = Layered::create(base(), device.clone(), &key).unwrap();
        full.store(true, SeqCst);
        assert!(disk.write_sector(6, &data).is_err());
        assert!(again(&mut disk, &data).is_err(), "still full");
        full.store(false, SeqCst);
        again(&mut disk, &data).unwrap();
        let mut disk = Layered::open(base(), disk.into_parts().1, &key).unwrap();
        let mut buf = vec![0u8; SECTOR];
        disk.read_sector(6, &mut buf).unwrap();
        assert!(buf == data, "the write was answered, and is lost");
    }
}

#[test]
fn a_tampered_base_is_refused() {
    let mut bytes = base_bytes();
    let hash: [u8; 32] = Sha256::digest(&bytes).into();
    bytes[100] ^= 1;
    assert!(matches!(
        BaseImage::open(Cursor::new(bytes), &hash),
        Err(StorageError::BaseMismatch)
    ));
}

#[test]
fn a_new_layer_is_sparse_and_reads_through_correctly() {
    let file = tempfile::tempfile().unwrap();
    let key = VolumeKey::generate().unwrap();
    let mut disk = Layered::create(base(), file, &key).unwrap();
    let mut buf = vec![0u8; SECTOR];
    // Sectors that were never written come from the base, not from holes that decrypt to noise.
    disk.read_sector(9, &mut buf).unwrap();
    assert!(buf.iter().all(|&b| b == 9));
    disk.write_sector(9, &vec![0x99; SECTOR]).unwrap();
    let (_, top) = disk.into_parts();
    let mut disk = Layered::open(base(), top, &key).unwrap();
    disk.read_sector(9, &mut buf).unwrap();
    assert!(buf.iter().all(|&b| b == 0x99));
    disk.read_sector(10, &mut buf).unwrap();
    assert!(buf.iter().all(|&b| b == 10));
}

#[test]
fn a_disk_over_zeros_reads_zero_until_written_and_keeps_only_what_was_written() {
    // A Mac Space's disk has no base file. Every sector that was not written reads as zero, and the
    // top layer holds only the sectors that the guest wrote.
    let key = VolumeKey::generate().unwrap();
    let big: u64 = 1 << 20; // A 4 GiB disk, which takes no room until it is written.
    let zeros = BaseImage::<Cursor<Vec<u8>>>::zeros(big);
    let mut disk = Layered::create(zeros, Cursor::new(Vec::new()), &key).unwrap();
    assert_eq!(disk.sectors(), big);
    let mut buf = vec![0xFFu8; SECTOR];
    disk.read_sector(big - 1, &mut buf).unwrap();
    assert!(buf.iter().all(|&b| b == 0), "never written: zero");
    disk.write_sector(big - 1, &vec![0x5A; SECTOR]).unwrap();
    let (_, top) = disk.into_parts();
    let mut disk = Layered::open(BaseImage::<Cursor<Vec<u8>>>::zeros(big), top, &key).unwrap();
    disk.read_sector(big - 1, &mut buf).unwrap();
    assert!(buf.iter().all(|&b| b == 0x5A));
    assert_eq!(disk.written_sectors(), 1);
    assert!(
        Layered::open(
            BaseImage::<Cursor<Vec<u8>>>::zeros(big - 8),
            disk.into_parts().1,
            &key
        )
        .is_err(),
        "a disk of another size is refused"
    );
}

/// A copy reads the same under its own key and does not open with the first key. The digest depends
/// on the data only, not on the key.
#[test]
fn a_copy_under_a_new_key_holds_the_same_and_opens_with_no_other() {
    let (first, second) = (
        VolumeKey::generate().unwrap(),
        VolumeKey::generate().unwrap(),
    );
    let mut disk = Layered::create(base(), Cursor::new(Vec::new()), &first).unwrap();
    for n in [0, 1, 2, 9, 31, 39] {
        disk.write_sector(n, &vec![0xA0 | n as u8; SECTOR]).unwrap();
    }
    let mut copy = Layered::create(base(), Cursor::new(Vec::new()), &second).unwrap();
    let digest = disk.copy_written(&mut copy, |_| true).unwrap().unwrap();
    assert_eq!(copy.written_sectors(), 6);
    let (mut a, mut b) = (vec![0u8; SECTOR], vec![0u8; SECTOR]);
    for n in 0..SECTORS {
        disk.read_sector(n, &mut a).unwrap();
        copy.read_sector(n, &mut b).unwrap();
        assert_eq!(a, b, "sector {n}");
    }
    // Writing to the copy does not change the original.
    copy.write_sector(9, &vec![1; SECTOR]).unwrap();
    disk.read_sector(9, &mut a).unwrap();
    assert_eq!(a, vec![0xA9; SECTOR]);

    // A copy of the copy has the same digest only while the data is the same.
    let mut third = Layered::create(base(), Cursor::new(Vec::new()), &first).unwrap();
    let changed = copy.copy_written(&mut third, |_| true).unwrap().unwrap();
    assert_ne!(changed, digest);
    copy.write_sector(9, &vec![0xA9; SECTOR]).unwrap();
    let mut fourth = Layered::create(base(), Cursor::new(Vec::new()), &first).unwrap();
    assert_eq!(
        copy.copy_written(&mut fourth, |_| true).unwrap(),
        Some(digest)
    );

    let (_, file) = copy.into_parts();
    assert!(matches!(
        Layered::open(base(), file, &first),
        Err(StorageError::WrongKey)
    ));
}

#[test]
fn a_copy_can_be_stopped_and_never_goes_over_data() {
    let key = VolumeKey::generate().unwrap();
    let mut disk = Layered::create(base(), Cursor::new(Vec::new()), &key).unwrap();
    disk.write_sector(3, &vec![3; SECTOR]).unwrap();
    let mut copy = Layered::create(base(), Cursor::new(Vec::new()), &key).unwrap();
    assert_eq!(disk.copy_written(&mut copy, |_| false).unwrap(), None);
    copy.write_sector(5, &vec![5; SECTOR]).unwrap();
    assert!(disk.copy_written(&mut copy, |_| true).is_err());
}

#[test]
fn written_runs_are_found_in_order_and_no_longer_than_asked() {
    let key = VolumeKey::generate().unwrap();
    let mut disk = Layered::create(base(), Cursor::new(Vec::new()), &key).unwrap();
    assert_eq!(disk.next_written(0, 8), None);
    for n in [6, 7, 8, 9, 33] {
        disk.write_sector(n, &vec![1; SECTOR]).unwrap();
    }
    assert_eq!(disk.next_written(0, 100), Some((6, 4)));
    assert_eq!(disk.next_written(0, 3), Some((6, 3)));
    assert_eq!(disk.next_written(9, 100), Some((9, 1)));
    assert_eq!(disk.next_written(10, 100), Some((33, 1)));
    assert_eq!(disk.next_written(34, 100), None);
}
