// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks a volume's encryption: it gives the same bytes as OpenSSL, finds a wrong key before it
//! reads data, and never writes plain text.
//!
//! Where it fits:
//! - Tests `src/lib.rs`. The layers and the server have tests of their own beside this file.

use sealedoff_storage::*;
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read, Seek, SeekFrom};

/// Returns a fixed key: the bytes 0 to 63.
fn test_key() -> VolumeKey {
    let mut k = [0u8; 64];
    for (i, b) in k.iter_mut().enumerate() {
        *b = i as u8;
    }
    VolumeKey::from_bytes(&k)
}

fn pattern(sector: u64) -> Vec<u8> {
    (0..SECTOR)
        .map(|i| ((i as u64 * 7 + sector) & 0xff) as u8)
        .collect()
}

/// Known answers from another implementation: OpenSSL, through version 50.0.2 of Python's
/// `cryptography`. The key is the bytes 0 to 63, the plain text is `pattern(sector)`, and the tweak
/// is the sector's number, little-endian:
///
/// ```text
/// Cipher(algorithms.AES(bytes(range(64))), modes.XTS(sector.to_bytes(16, "little")))
/// ```
const KNOWN: [(u64, &str, &str); 3] = [
    (
        0,
        "aa9fc37e8223b8caf71e4ac9f8d4916f",
        "a5e38d1bf6ebb1b66e096f216711d38c90ccd3bfe50d205032336fddf71d4883",
    ),
    (
        1,
        "469ba21546c96b70cf0c96d150647ee9",
        "9c9497e1cdf33084f9d447c4c8da46e8cb4a392a9ebab4df7ad050b1a234f635",
    ),
    (
        0x1234,
        "b904fb78979f9447c13cfd482183e479",
        "1775da5eab1e033dc7010408a5f3d6ffe9b449643d78518fa2ac751240177928",
    ),
];

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[test]
fn xts_matches_openssl() {
    /// One of the two ways to write a sector.
    type Write = fn(&mut Volume<Cursor<Vec<u8>>>, u64, &[u8]) -> Result<(), StorageError>;
    let sectors = KNOWN.iter().map(|k| k.0 + 1).max().unwrap();
    // Written alone and as part of a run, a sector reaches the device as OpenSSL encrypts it.
    for write in [Volume::write_sector as Write, Volume::write_sectors] {
        let mut vol = Volume::create(Cursor::new(Vec::new()), &test_key(), sectors).unwrap();
        for (sector, _, _) in KNOWN {
            write(&mut vol, sector, &pattern(sector)).unwrap();
        }
        for (sector, _, _) in KNOWN {
            let mut data = vec![0u8; SECTOR];
            vol.read_sector(sector, &mut data).unwrap();
            assert_eq!(data, pattern(sector));
        }
        let device = vol.into_inner().into_inner();
        for (sector, first16, sha) in KNOWN {
            // The data begins after the header.
            let data = &device[(sector as usize + 1) * SECTOR..][..SECTOR];
            assert_eq!(hex(&data[..16]), first16, "sector {sector}");
            assert_eq!(hex(&Sha256::digest(data)), sha, "sector {sector}");
        }
    }
}

#[test]
fn a_volume_round_trips() {
    let key = VolumeKey::generate().unwrap();
    let mut vol = Volume::create(Cursor::new(Vec::new()), &key, 8).unwrap();
    for n in 0..8 {
        vol.write_sector(n, &pattern(n)).unwrap();
    }
    let mut vol = Volume::open(vol.into_inner(), &key).unwrap();
    let mut buf = vec![0u8; SECTOR];
    for n in 0..8 {
        vol.read_sector(n, &mut buf).unwrap();
        assert_eq!(buf, pattern(n));
    }
}

#[test]
fn a_wrong_key_is_found_before_any_data_is_read() {
    let key = VolumeKey::generate().unwrap();
    let vol = Volume::create(Cursor::new(Vec::new()), &key, 2).unwrap();
    let other = VolumeKey::generate().unwrap();
    assert!(matches!(
        Volume::open(vol.into_inner(), &other),
        Err(StorageError::WrongKey)
    ));
}

#[test]
fn nothing_on_disk_is_plaintext() {
    let key = VolumeKey::generate().unwrap();
    let mut vol = Volume::create(Cursor::new(Vec::new()), &key, 4).unwrap();
    // The same plain text in two sectors must look different on the disk.
    let secret = vec![0x41u8; SECTOR];
    vol.write_sector(1, &secret).unwrap();
    vol.write_sector(2, &secret).unwrap();
    let mut raw = vol.into_inner();
    let mut s1 = vec![0u8; SECTOR];
    let mut s2 = vec![0u8; SECTOR];
    raw.seek(SeekFrom::Start(2 * SECTOR as u64)).unwrap();
    raw.read_exact(&mut s1).unwrap();
    raw.read_exact(&mut s2).unwrap();
    assert_ne!(s1, secret);
    assert_ne!(
        s1, s2,
        "the sector number tweaks the cipher, so equal data differs on disk"
    );
}

#[test]
fn bounds_and_sizes_are_enforced() {
    let key = VolumeKey::generate().unwrap();
    let mut vol = Volume::create(Cursor::new(Vec::new()), &key, 2).unwrap();
    assert!(matches!(
        vol.write_sector(2, &[0u8; SECTOR]),
        Err(StorageError::OutOfRange(2, 2))
    ));
    assert!(matches!(
        vol.write_sector(0, &[0u8; 100]),
        Err(StorageError::SectorSize)
    ));
    assert!(matches!(
        Volume::open(Cursor::new(vec![0u8; SECTOR]), &key),
        Err(StorageError::NotAVolume)
    ));
}

#[test]
fn a_file_backed_volume_works() {
    let key = VolumeKey::generate().unwrap();
    let file = tempfile::tempfile().unwrap();
    let mut vol = Volume::create(file, &key, 3).unwrap();
    vol.write_sector(2, &pattern(2)).unwrap();
    let mut vol = Volume::open(vol.into_inner(), &key).unwrap();
    let mut buf = vec![0u8; SECTOR];
    vol.read_sector(2, &mut buf).unwrap();
    assert_eq!(buf, pattern(2));
}

#[test]
fn keys_do_not_print() {
    assert_eq!(format!("{:?}", test_key()), "VolumeKey(…)");
}

/// Everything that holds key material wipes it when dropped. The compiler checks this: the test
/// stops building if the cipher crates lose their feature `zeroize`.
#[test]
fn key_material_is_wiped_when_dropped() {
    /// Compiles only for a type that wipes itself when dropped.
    fn wiped_on_drop<T: zeroize::ZeroizeOnDrop>() {}
    wiped_on_drop::<sealedoff_storage::VolumeKey>();
    wiped_on_drop::<aes::Aes256>();
    // A key made from an unwrapped buffer is the same key.
    let raw = [9u8; 70];
    let key = sealedoff_storage::VolumeKey::from_slice(&raw).unwrap();
    assert_eq!(key.expose(), &[9u8; 64]);
    assert!(sealedoff_storage::VolumeKey::from_slice(&raw[..63]).is_none());
}

/// The header is not protected, so a number of sectors that are not there, or that no file could
/// hold, is refused before anything is read with it.
#[test]
fn a_header_that_names_more_than_the_file_holds_is_refused() {
    let key = VolumeKey::generate().unwrap();
    let vol = Volume::create(Cursor::new(Vec::new()), &key, 4).unwrap();
    let bytes = vol.into_inner().into_inner();
    let with = |sectors: u64| {
        let mut b = bytes.clone();
        b[16..24].copy_from_slice(&sectors.to_le_bytes());
        Volume::open(Cursor::new(b), &key).map(|v| v.sectors())
    };
    assert_eq!(with(4).unwrap(), 4);
    for more in [5, u64::MAX / SECTOR as u64, u64::MAX - 1, u64::MAX] {
        assert!(matches!(with(more), Err(StorageError::Short(n)) if n == more));
    }
}
