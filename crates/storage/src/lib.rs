// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Encrypts a Space's disk: one file, one key, the same format on every platform (requirements PL-2
//! and SE-1).
//!
//! A [`Volume`] is a raw file. Its first sector is a header in plain text. Each sector after that
//! is encrypted with AES-256-XTS under the Space's own 512-bit key, with the sector's number as the
//! tweak. The engine does the encryption, not APFS or LUKS.
//!
//! Sectors are encrypted, not authenticated. A volume that is put back to an older copy, whole or
//! in part, opens and reads as it was then; an overwritten sector reads as noise; and two copies of
//! one volume show which sectors changed between them. docs/security-model.md says what follows
//! from that (L-02).
//!
//! How it works:
//! 1. A [`VolumeKey`] is generated here for each Space. The platform's `KeyStore` wraps it; this
//!    crate never writes a key anywhere.
//! 2. [`Volume::create`] writes the header, and [`Volume::open`] checks it and the key.
//! 3. Sectors are read and written, alone or many in a row.
//!
//! The files beside this one:
//! - `layered.rs`: a disk made of a shared base image and an encrypted layer on top.
//! - `nbd.rs`: serves such a disk to the VM's process.
//!
//! Where it fits:
//! - The engine opens and serves the disks (`crates/engine/src/disk.rs`), and keeps the wrapped
//!   keys (`keybind.rs`).

#![forbid(unsafe_code)]

mod layered;
pub mod nbd;
pub use layered::{hash_with_chunks, BaseImage, ChunkBuilder, ChunkTable, Layered, CHUNK};

use std::io::{Read, Seek, SeekFrom, Write};

use aes::cipher::KeyInit;
use aes::Aes256;
use xts_mode::{get_tweak_default, Xts128};
use zeroize::{Zeroize, ZeroizeOnDrop};

/// Bytes in a sector.
pub const SECTOR: usize = 4096;
/// The first bytes of every volume.
const MAGIC: &[u8; 8] = b"SEALDVOL";
/// The version of the format, which follows them.
const FORMAT: u32 = 1;
/// The version of a volume whose disk has grown past its base (`layered.rs`). Its header also says how
/// large the disk is.
const GROWN: u32 = 2;
/// Where the header of a [`GROWN`] volume has the number of sectors of its disk.
const DISK_AT: std::ops::Range<usize> = 56..64;
/// The tweak of the key check: 32 zero bytes, which are encrypted and stored in the header. They
/// tell a wrong key from a damaged disk before a sector is read.
///
/// Anyone can see them, and they give away nothing that matters. The text is known, but no data
/// sector has this tweak (their numbers are 64 bits long), so it matches nothing in the volume, and
/// AES does not reveal its key to someone who knows a text and its cipher.
const KEY_CHECK_TWEAK: u128 = u128::MAX;

/// Why a volume did not open, or a sector was not read or written.
#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("not a SealedOff volume")]
    NotAVolume,
    #[error("volume format {0}, this build reads up to {GROWN}")]
    Format(u32),
    #[error("wrong key for this volume")]
    WrongKey,
    #[error("sector {0} is outside the volume ({1} sectors)")]
    OutOfRange(u64, u64),
    #[error("a sector is exactly {SECTOR} bytes")]
    SectorSize,
    #[error("the volume's file is shorter than the {0} sectors its header names")]
    Short(u64),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("block device protocol: {0}")]
    Protocol(&'static str),
    #[error("the base image is not the one the manifest names")]
    BaseMismatch,
    #[error("no randomness from the OS: {0}")]
    Random(String),
}

/// A Space's volume key: two AES-256 keys, for the data and for the tweak. It is wiped from memory
/// when dropped, and it can't be cloned: whoever needs another one has to make it from
/// [`Self::expose`].
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct VolumeKey([u8; 64]);

impl VolumeKey {
    /// Makes a new random key, for a new Space.
    pub fn generate() -> Result<Self, StorageError> {
        let mut key = Self([0u8; 64]);
        getrandom::fill(&mut key.0).map_err(|e| StorageError::Random(e.to_string()))?;
        Ok(key)
    }

    /// Copies the key in `bytes`, which the caller must wipe. They are passed by reference so that
    /// no further copy is made here; when the returned key is moved, the compiler may still leave
    /// one on the stack.
    pub fn from_bytes(bytes: &[u8; 64]) -> Self {
        let mut key = Self([0u8; 64]);
        key.0.copy_from_slice(bytes);
        key
    }

    /// Copies the key from the start of a buffer that the `KeyStore` has unwrapped. Returns `None`
    /// if the buffer is shorter than a key.
    pub fn from_slice(bytes: &[u8]) -> Option<Self> {
        bytes.first_chunk().map(Self::from_bytes)
    }

    /// Returns the raw key, only to be handed to the `KeyStore` for wrapping.
    pub fn expose(&self) -> &[u8; 64] {
        &self.0
    }

    /// Prepares the key for use.
    fn cipher(&self) -> Xts128<Aes256> {
        let a = Aes256::new_from_slice(&self.0[..32]).expect("32-byte key");
        let b = Aes256::new_from_slice(&self.0[32..]).expect("32-byte key");
        Xts128::new(a, b)
    }
}

impl std::fmt::Debug for VolumeKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VolumeKey(…)")
    }
}

/// Makes the header of a volume of `sectors` sectors. `disk` is the size of the disk in it, if that has
/// grown past its base.
fn header(cipher: &Xts128<Aes256>, sectors: u64, disk: Option<u64>) -> [u8; SECTOR] {
    let mut header = [0u8; SECTOR];
    header[..8].copy_from_slice(MAGIC);
    let format = if disk.is_some() { GROWN } else { FORMAT };
    header[8..12].copy_from_slice(&format.to_le_bytes());
    header[12..16].copy_from_slice(&(SECTOR as u32).to_le_bytes());
    header[16..24].copy_from_slice(&sectors.to_le_bytes());
    let mut check = [0u8; 32];
    cipher.encrypt_sector(&mut check, get_tweak_default(KEY_CHECK_TWEAK));
    header[24..56].copy_from_slice(&check);
    if let Some(disk) = disk {
        header[DISK_AT].copy_from_slice(&disk.to_le_bytes());
    }
    header
}

/// The most bytes that a volume encrypts for one write to its device.
const WRITE_AT_ONCE: usize = 1 << 20;

/// An open volume. It holds the prepared key, which is as secret as the key itself and is wiped
/// when dropped.
pub struct Volume<D> {
    device: D,
    cipher: Xts128<Aes256>,
    /// The number of data sectors, without the header.
    sectors: u64,
    /// How many sectors the disk in it has, if it has grown past its base.
    disk: Option<u64>,
}

/// Storage whose data can be made to survive a power cut.
pub trait Durable: Write {
    /// Returns once everything written so far would survive a power cut. A file is synced; memory
    /// has nothing to sync.
    fn make_durable(&mut self) -> std::io::Result<()> {
        self.flush()
    }

    /// Makes room for `len` bytes, if there is less, without taking it from the disk yet. Memory grows
    /// as it is written.
    fn lengthen(&mut self, _len: u64) -> std::io::Result<()> {
        Ok(())
    }
}

impl Durable for std::fs::File {
    fn make_durable(&mut self) -> std::io::Result<()> {
        self.sync_data()
    }

    /// The length is set, and nothing is written at the far end. macOS can fill all of the gap before
    /// such a write with zeros: 56 GB, when a home of 8 GB grew.
    fn lengthen(&mut self, len: u64) -> std::io::Result<()> {
        if self.metadata()?.len() < len {
            self.set_len(len)?;
        }
        Ok(())
    }
}

impl<T> Durable for std::io::Cursor<T> where std::io::Cursor<T>: Write {}

impl<D: Read + Write + Seek + Durable> Volume<D> {
    /// Makes everything written so far durable.
    pub fn sync(&mut self) -> Result<(), StorageError> {
        Ok(self.device.make_durable()?)
    }

    /// Adds sectors at the end, so that there are `sectors`, for a disk of `disk` sectors. The first
    /// `zeros` of the new ones are written as zeros; the others are a hole.
    ///
    /// The header is written last, after everything it speaks of is durable. If this stops at any point
    /// before, the volume opens as it was, only in a longer file, and this can be done again.
    pub(crate) fn extend(
        &mut self,
        sectors: u64,
        zeros: u64,
        disk: u64,
    ) -> Result<(), StorageError> {
        let was = self.sectors;
        self.sectors = sectors;
        let zero = [0u8; SECTOR];
        let done = (|| {
            self.device.lengthen((sectors + 1) * SECTOR as u64)?;
            for n in was..was + zeros {
                self.write_sector(n, &zero)?;
            }
            // Also for a device that only grows as it is written.
            self.write_sector(sectors - 1, &zero)?;
            self.sync()?;
            self.device.seek(SeekFrom::Start(0))?;
            let header = header(&self.cipher, sectors, Some(disk));
            self.device.write_all(&header)?;
            self.sync()
        })();
        match done {
            Ok(()) => self.disk = Some(disk),
            Err(_) => self.sectors = was,
        }
        done
    }

    /// Sets how many sectors the disk in it has, once it was extended for that many or more. Only the
    /// header is written, in one go.
    pub(crate) fn resize_disk(&mut self, disk: u64) -> Result<(), StorageError> {
        self.sync()?;
        self.device.seek(SeekFrom::Start(0))?;
        let header = header(&self.cipher, self.sectors, Some(disk));
        self.device.write_all(&header)?;
        self.sync()?;
        self.disk = Some(disk);
        Ok(())
    }
}

impl<D: Read + Write + Seek> Volume<D> {
    /// Formats `device` as a volume of `sectors` sectors.
    ///
    /// Only the header and the last sector are written. The rest stays a hole in the file, and
    /// reads as noise until it is written. The caller has to know which sectors hold data
    /// ([`crate::Layered`]).
    pub fn create(mut device: D, key: &VolumeKey, sectors: u64) -> Result<Self, StorageError> {
        let cipher = key.cipher();
        device.seek(SeekFrom::Start(0))?;
        device.write_all(&header(&cipher, sectors, None))?;
        let mut vol = Self {
            device,
            cipher,
            sectors,
            disk: None,
        };
        if sectors > 0 {
            // This sets the file's length; everything before it stays a hole.
            vol.write_sector(sectors - 1, &[0u8; SECTOR])?;
        }
        Ok(vol)
    }

    /// Opens a volume. Fails with [`StorageError::WrongKey`] before any data is read if the key is
    /// not the volume's.
    ///
    /// Nothing protects the header against changes, so the sectors it names must really be there.
    pub fn open(mut device: D, key: &VolumeKey) -> Result<Self, StorageError> {
        let mut header = [0u8; SECTOR];
        device.seek(SeekFrom::Start(0))?;
        device
            .read_exact(&mut header)
            .map_err(|_| StorageError::NotAVolume)?;
        if &header[..8] != MAGIC {
            return Err(StorageError::NotAVolume);
        }
        // The format and the size of a sector must be this version's.
        let format = u32::from_le_bytes(header[8..12].try_into().unwrap());
        if format != FORMAT && format != GROWN {
            return Err(StorageError::Format(format));
        }
        if u32::from_le_bytes(header[12..16].try_into().unwrap()) as usize != SECTOR {
            return Err(StorageError::SectorSize);
        }
        // The key must be the right one.
        let sectors = u64::from_le_bytes(header[16..24].try_into().unwrap());
        let cipher = key.cipher();
        let mut check = [0u8; 32];
        cipher.encrypt_sector(&mut check, get_tweak_default(KEY_CHECK_TWEAK));
        if check != header[24..56] {
            return Err(StorageError::WrongKey);
        }
        // The file must be as long as the header says.
        let end = sectors
            .checked_add(1)
            .and_then(|n| n.checked_mul(SECTOR as u64));
        let len = device.seek(SeekFrom::End(0))?;
        if end.is_none_or(|end| end > len) {
            return Err(StorageError::Short(sectors));
        }
        let disk =
            (format == GROWN).then(|| u64::from_le_bytes(header[DISK_AT].try_into().unwrap()));
        Ok(Self {
            device,
            cipher,
            sectors,
            disk,
        })
    }

    /// Returns the number of data sectors.
    pub fn sectors(&self) -> u64 {
        self.sectors
    }

    /// Returns how many sectors the disk in it has, if it has grown past its base.
    pub(crate) fn disk(&self) -> Option<u64> {
        self.disk
    }

    /// Reads and decrypts sector `n`. `out` must be exactly one sector long.
    pub fn read_sector(&mut self, n: u64, out: &mut [u8]) -> Result<(), StorageError> {
        if out.len() != SECTOR {
            return Err(StorageError::SectorSize);
        }
        self.locate(n, out.len())?;
        self.device.read_exact(out)?;
        self.cipher
            .decrypt_sector(out, get_tweak_default(n as u128));
        Ok(())
    }

    /// Encrypts and writes sector `n`. `data` must be exactly one sector long.
    pub fn write_sector(&mut self, n: u64, data: &[u8]) -> Result<(), StorageError> {
        if data.len() != SECTOR {
            return Err(StorageError::SectorSize);
        }
        self.locate(n, data.len())?;
        let mut buf = [0u8; SECTOR];
        buf.copy_from_slice(data);
        self.cipher
            .encrypt_sector(&mut buf, get_tweak_default(n as u128));
        self.device.write_all(&buf)?;
        Ok(())
    }

    /// Reads whole sectors from `n` on, with one read of the device.
    pub fn read_sectors(&mut self, n: u64, out: &mut [u8]) -> Result<(), StorageError> {
        self.locate(n, out.len())?;
        self.device.read_exact(out)?;
        self.cipher
            .decrypt_area(out, SECTOR, n as u128, get_tweak_default);
        Ok(())
    }

    /// Writes whole sectors from `n` on. They are encrypted and written up to [`WRITE_AT_ONCE`]
    /// bytes at a time.
    pub fn write_sectors(&mut self, n: u64, data: &[u8]) -> Result<(), StorageError> {
        self.locate(n, data.len())?;
        let mut buf = vec![0u8; data.len().min(WRITE_AT_ONCE)];
        for (i, part) in data.chunks(WRITE_AT_ONCE).enumerate() {
            let buf = &mut buf[..part.len()];
            buf.copy_from_slice(part);
            let first = n + (i * (WRITE_AT_ONCE / SECTOR)) as u64;
            self.cipher
                .encrypt_area(buf, SECTOR, first as u128, get_tweak_default);
            self.device.write_all(buf)?;
        }
        Ok(())
    }

    /// Checks that `len` bytes from sector `n` on are whole sectors inside the volume, and moves
    /// the device to them.
    fn locate(&mut self, n: u64, len: usize) -> Result<(), StorageError> {
        if len == 0 || !len.is_multiple_of(SECTOR) {
            return Err(StorageError::SectorSize);
        }
        let last = n.checked_add((len / SECTOR) as u64 - 1);
        if last.is_none_or(|last| last >= self.sectors) {
            return Err(StorageError::OutOfRange(n, self.sectors));
        }
        self.device.seek(SeekFrom::Start((n + 1) * SECTOR as u64))?;
        Ok(())
    }

    /// Has `give` give the room of `count` sectors from `n` on back.
    pub(crate) fn give_back(&self, n: u64, count: u64, give: fn(&D, u64, u64)) {
        give(&self.device, (n + 1) * SECTOR as u64, count * SECTOR as u64);
    }

    /// Closes the volume and returns its device.
    pub fn into_inner(self) -> D {
        self.device
    }
}

#[cfg(test)]
mod tests {
    /// Without two build flags every disk is encrypted in software, 60 times slower, and nothing
    /// else would show it.
    #[test]
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    #[allow(unexpected_cfgs)]
    fn the_macs_own_aes_instructions_are_used() {
        const { assert!(cfg!(aes_armv8) && cfg!(polyval_armv8), ".cargo/config.toml") };
        assert!(std::arch::is_aarch64_feature_detected!("aes"));
    }
}
