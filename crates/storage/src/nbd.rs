// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Serves a Space's disk to its VM as a network block device (NBD, in its *fixed newstyle*
//! protocol).
//!
//! The VM's process never has a key (VM-1). The engine decrypts here, and the hypervisor attaches
//! the stream as a plain disk: on macOS through Virtualization.framework's
//! `VZNetworkBlockDeviceStorageDeviceAttachment`, and there are NBD clients for every VMM on KVM.
//!
//! A guest that escapes its VM can send whatever it likes here. So only the requests a disk needs
//! are served (read, write, flush, trim, disconnect), each is checked against the disk's size and a
//! greatest length, and everything else ends the connection.
//!
//! How it works:
//! 1. In the handshake the client names the disk it wants. The name is a secret that only the
//!    Space's own VM process was given; any other name ends the connection.
//! 2. Each request is a header of 28 bytes, with the data after it for a write.
//! 3. A range that does not begin or end at a sector's edge is put together from whole sectors.
//!
//! Where it fits:
//! - `crates/engine/src/disk.rs` calls [`serve_export`] for each connection, after it has checked
//!   which process connects.
//! - The protocol is described at
//!   <https://github.com/NetworkBlockDevice/nbd/blob/master/doc/proto.md>.

use crate::{Layered, StorageError, Volume, SECTOR};
use std::io::{Read, Seek, Write};
use subtle::ConstantTimeEq;

// The numbers of the protocol. Their names are close to those in its document.
const NBDMAGIC: u64 = 0x4e42_444d_4147_4943; // "NBDMAGIC"
const IHAVEOPT: u64 = 0x4948_4156_454F_5054; // "IHAVEOPT"
const OPT_REPLY_MAGIC: u64 = 0x0003_e889_0455_65a9;
const REQUEST_MAGIC: u32 = 0x2560_9513;
const SIMPLE_REPLY_MAGIC: u32 = 0x6744_6698;

const FLAG_FIXED_NEWSTYLE: u16 = 1;
const FLAG_NO_ZEROES: u16 = 2;
const OPT_EXPORT_NAME: u32 = 1;
const OPT_ABORT: u32 = 2;
const OPT_INFO: u32 = 6;
const OPT_GO: u32 = 7;
const REP_ACK: u32 = 1;
const REP_INFO: u32 = 3;
const REP_ERR_UNSUP: u32 = 0x8000_0001;
const REP_ERR_UNKNOWN: u32 = 0x8000_0006;
const INFO_EXPORT: u16 = 0;
const TX_HAS_FLAGS: u16 = 1;
const TX_SEND_FLUSH: u16 = 1 << 2;
const TX_SEND_TRIM: u16 = 1 << 5;
const CMD_READ: u16 = 0;
const CMD_WRITE: u16 = 1;
const CMD_DISC: u16 = 2;
const CMD_FLUSH: u16 = 3;
const CMD_TRIM: u16 = 4;
const EIO: u32 = 5;
const EINVAL: u32 = 22;
/// The most bytes one read or write may have: 32 MiB, the limit of NBD's reference server.
const MAX_REQUEST: u32 = 32 << 20;
/// A request that takes longer than this gets a line in the engine's log.
const SLOW: std::time::Duration = std::time::Duration::from_secs(2);
/// The longest data of a handshake option that is read.
const MAX_OPTION: u32 = 4096;
/// How many options are read before one must have opened the disk. A client needs only a few.
const MAX_OPTIONS: usize = 32;

/// A disk that is read and written in sectors of [`SECTOR`] bytes.
pub trait BlockDevice {
    /// Returns the number of sectors.
    fn sectors(&self) -> u64;
    /// Reads sector `n`.
    fn read_sector(&mut self, n: u64, out: &mut [u8]) -> Result<(), StorageError>;
    /// Writes sector `n`.
    fn write_sector(&mut self, n: u64, data: &[u8]) -> Result<(), StorageError>;
    /// Reads whole sectors from `n` on.
    fn read_sectors(&mut self, n: u64, out: &mut [u8]) -> Result<(), StorageError>;
    /// Writes whole sectors from `n` on.
    fn write_sectors(&mut self, n: u64, data: &[u8]) -> Result<(), StorageError>;
    /// Makes everything written so far durable, when the guest asks for a flush.
    fn flush(&mut self) -> Result<(), StorageError>;
    /// Forgets whole sectors that the guest no longer needs. A disk may keep them.
    fn discard(&mut self, _n: u64, _count: u64) -> Result<(), StorageError> {
        Ok(())
    }
}

impl<D: Read + Write + Seek + crate::Durable> BlockDevice for Volume<D> {
    fn sectors(&self) -> u64 {
        Volume::sectors(self)
    }
    fn read_sector(&mut self, n: u64, out: &mut [u8]) -> Result<(), StorageError> {
        Volume::read_sector(self, n, out)
    }
    fn write_sector(&mut self, n: u64, data: &[u8]) -> Result<(), StorageError> {
        Volume::write_sector(self, n, data)
    }
    fn read_sectors(&mut self, n: u64, out: &mut [u8]) -> Result<(), StorageError> {
        Volume::read_sectors(self, n, out)
    }
    fn write_sectors(&mut self, n: u64, data: &[u8]) -> Result<(), StorageError> {
        Volume::write_sectors(self, n, data)
    }
    fn flush(&mut self) -> Result<(), StorageError> {
        self.sync()
    }
}

impl<B: Read + Seek, T: Read + Write + Seek + crate::Durable> BlockDevice for Layered<B, T> {
    fn sectors(&self) -> u64 {
        Layered::sectors(self)
    }
    fn read_sector(&mut self, n: u64, out: &mut [u8]) -> Result<(), StorageError> {
        Layered::read_sector(self, n, out)
    }
    fn write_sector(&mut self, n: u64, data: &[u8]) -> Result<(), StorageError> {
        Layered::write_sector(self, n, data)
    }
    fn read_sectors(&mut self, n: u64, out: &mut [u8]) -> Result<(), StorageError> {
        Layered::read_sectors(self, n, out)
    }
    fn write_sectors(&mut self, n: u64, data: &[u8]) -> Result<(), StorageError> {
        Layered::write_sectors(self, n, data)
    }
    fn flush(&mut self) -> Result<(), StorageError> {
        Layered::sync(self)
    }
    fn discard(&mut self, n: u64, count: u64) -> Result<(), StorageError> {
        Layered::discard(self, n, count)
    }
}

/// Serves one client until it disconnects, if it asks for the disk by the name `export`. Returns
/// the number of requests handled.
///
/// Any other name, and any break of the protocol, ends the connection with an error.
pub fn serve_export<S: Read + Write, D: BlockDevice>(
    stream: &mut S,
    disk: &mut D,
    export: &str,
) -> Result<u64, StorageError> {
    let size = disk.sectors() * SECTOR as u64;
    handshake(stream, size, export)?;
    let mut handled = 0u64;
    let mut header = [0u8; 28];
    loop {
        if read_full(stream, &mut header).is_err() {
            return Ok(handled); // The client has gone.
        }
        let magic = u32::from_be_bytes(header[0..4].try_into().unwrap());
        let kind = u16::from_be_bytes(header[6..8].try_into().unwrap());
        let handle = &header[8..16];
        let offset = u64::from_be_bytes(header[16..24].try_into().unwrap());
        let length = u32::from_be_bytes(header[24..28].try_into().unwrap());
        if magic != REQUEST_MAGIC {
            return Err(StorageError::Protocol("bad request magic"));
        }
        handled += 1;
        let began = std::time::Instant::now();
        let in_bounds = length <= MAX_REQUEST
            && offset
                .checked_add(length as u64)
                .is_some_and(|end| end <= size);
        match kind {
            CMD_DISC => return Ok(handled),
            // A flush is answered only once everything written is durable.
            CMD_FLUSH => {
                let err = match disk.flush() {
                    Ok(()) => 0,
                    Err(e) => {
                        eprintln!("sealedoff-nbd: a flush failed: {e}");
                        EIO
                    }
                };
                reply(stream, handle, err, &[])?
            }
            CMD_READ if in_bounds => {
                let mut data = vec![0u8; length as usize];
                let err = match read_range(disk, offset, &mut data) {
                    Ok(()) => 0,
                    Err(e) => {
                        eprintln!("sealedoff-nbd: read of {length} bytes at {offset} failed: {e}");
                        EIO
                    }
                };
                reply(stream, handle, err, if err == 0 { &data } else { &[] })?;
            }
            CMD_WRITE if in_bounds => {
                let mut data = vec![0u8; length as usize];
                read_full(stream, &mut data)?;
                let err = match write_range(disk, offset, &data) {
                    Ok(()) => 0,
                    Err(e) => {
                        // The guest only sees EIO; the reason goes to the engine's log.
                        eprintln!("sealedoff-nbd: write of {length} bytes at {offset} failed: {e}");
                        EIO
                    }
                };
                reply(stream, handle, err, &[])?;
            }
            CMD_WRITE if length <= MAX_REQUEST => {
                // The range is outside the disk. The data must still be read, so that the next
                // header is found.
                let mut sink = vec![0u8; length as usize];
                read_full(stream, &mut sink)?;
                reply(stream, handle, EINVAL, &[])?;
            }
            // A trim has no data, so it may be longer than a read or a write. Only the whole sectors in
            // it are forgotten.
            CMD_TRIM if offset.checked_add(length as u64).is_some_and(|e| e <= size) => {
                let first = offset.div_ceil(SECTOR as u64);
                let end = (offset + length as u64) / SECTOR as u64;
                let err = match disk.discard(first, end.saturating_sub(first)) {
                    Ok(()) => 0,
                    Err(e) => {
                        eprintln!("sealedoff-nbd: a trim failed: {e}");
                        EIO
                    }
                };
                reply(stream, handle, err, &[])?;
            }
            CMD_READ | CMD_TRIM => reply(stream, handle, EINVAL, &[])?,
            _ => return Err(StorageError::Protocol("unsupported or oversized request")),
        }
        let took = began.elapsed();
        if took > SLOW {
            let what = match kind {
                CMD_READ => "read",
                CMD_WRITE => "write",
                CMD_TRIM => "trim",
                _ => "flush",
            };
            eprintln!("sealedoff-nbd: a {what} took {:.1} s", took.as_secs_f64());
        }
    }
}

/// Returns the name in an option of the handshake: all of its data for EXPORT_NAME, and a name with
/// its length in front for GO and INFO.
fn asked_name(option: u32, data: &[u8]) -> Option<&[u8]> {
    if option == OPT_EXPORT_NAME {
        return Some(data);
    }
    let len = u32::from_be_bytes(data.get(..4)?.try_into().ok()?) as usize;
    data.get(4..4usize.checked_add(len)?)
}

/// Goes through the handshake until the client has opened the disk. Fails if it asks for another
/// name, breaks the protocol, or sends too many options.
fn handshake<S: Read + Write>(s: &mut S, size: u64, export: &str) -> Result<(), StorageError> {
    // The greeting, and the client's flags.
    let mut hello = Vec::with_capacity(18);
    hello.extend_from_slice(&NBDMAGIC.to_be_bytes());
    hello.extend_from_slice(&IHAVEOPT.to_be_bytes());
    hello.extend_from_slice(&(FLAG_FIXED_NEWSTYLE | FLAG_NO_ZEROES).to_be_bytes());
    s.write_all(&hello)?;
    let mut client_flags = [0u8; 4];
    read_full(s, &mut client_flags)?;
    let no_zeroes = u32::from_be_bytes(client_flags) & FLAG_NO_ZEROES as u32 != 0;
    let tx_flags = TX_HAS_FLAGS | TX_SEND_FLUSH | TX_SEND_TRIM;
    for _ in 0..MAX_OPTIONS {
        let mut opt = [0u8; 16];
        read_full(s, &mut opt)?;
        if u64::from_be_bytes(opt[0..8].try_into().unwrap()) != IHAVEOPT {
            return Err(StorageError::Protocol("bad option magic"));
        }
        let option = u32::from_be_bytes(opt[8..12].try_into().unwrap());
        let len = u32::from_be_bytes(opt[12..16].try_into().unwrap());
        if len > MAX_OPTION {
            return Err(StorageError::Protocol("option too long"));
        }
        let mut data = vec![0u8; len as usize];
        read_full(s, &mut data)?;
        // The names are compared in constant time, so that the time a refusal takes says nothing
        // about the right one.
        let named = |n: &[u8]| bool::from(n.ct_eq(export.as_bytes()));
        if matches!(option, OPT_EXPORT_NAME | OPT_GO | OPT_INFO)
            && !asked_name(option, &data).is_some_and(named)
        {
            if option != OPT_EXPORT_NAME {
                option_reply(s, option, REP_ERR_UNKNOWN, &[])?;
            }
            return Err(StorageError::Protocol("not this disk's export name"));
        }
        match option {
            OPT_EXPORT_NAME => {
                // The older way to end the handshake: size, flags, and 124 zero bytes unless the
                // client asked for none.
                let mut out = Vec::with_capacity(134);
                out.extend_from_slice(&size.to_be_bytes());
                out.extend_from_slice(&tx_flags.to_be_bytes());
                if !no_zeroes {
                    out.extend_from_slice(&[0u8; 124]);
                }
                s.write_all(&out)?;
                return Ok(());
            }
            OPT_GO | OPT_INFO => {
                let mut info = Vec::with_capacity(12);
                info.extend_from_slice(&INFO_EXPORT.to_be_bytes());
                info.extend_from_slice(&size.to_be_bytes());
                info.extend_from_slice(&tx_flags.to_be_bytes());
                option_reply(s, option, REP_INFO, &info)?;
                option_reply(s, option, REP_ACK, &[])?;
                if option == OPT_GO {
                    return Ok(());
                }
            }
            OPT_ABORT => {
                option_reply(s, option, REP_ACK, &[])?;
                return Err(StorageError::Protocol("client aborted"));
            }
            _ => option_reply(s, option, REP_ERR_UNSUP, &[])?,
        }
    }
    Err(StorageError::Protocol("too many options"))
}

/// Sends an answer to an option of the handshake.
fn option_reply<S: Write>(
    s: &mut S,
    option: u32,
    kind: u32,
    data: &[u8],
) -> Result<(), StorageError> {
    let mut out = Vec::with_capacity(20 + data.len());
    out.extend_from_slice(&OPT_REPLY_MAGIC.to_be_bytes());
    out.extend_from_slice(&option.to_be_bytes());
    out.extend_from_slice(&kind.to_be_bytes());
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(data);
    s.write_all(&out)?;
    Ok(())
}

/// Sends the answer to a request: an error number (0 for success), and the data of a read.
fn reply<S: Write>(s: &mut S, handle: &[u8], error: u32, data: &[u8]) -> Result<(), StorageError> {
    let mut out = Vec::with_capacity(16 + data.len());
    out.extend_from_slice(&SIMPLE_REPLY_MAGIC.to_be_bytes());
    out.extend_from_slice(&error.to_be_bytes());
    out.extend_from_slice(handle);
    out.extend_from_slice(data);
    s.write_all(&out)?;
    Ok(())
}

fn read_full<S: Read>(s: &mut S, buf: &mut [u8]) -> Result<(), StorageError> {
    s.read_exact(buf).map_err(StorageError::Io)
}

/// Splits a range of `len` bytes at `at`: returns the bytes before the first sector's edge, and the
/// bytes in whole sectors after it.
fn split(at: u64, len: usize) -> (usize, usize) {
    let head = ((SECTOR - (at % SECTOR as u64) as usize) % SECTOR).min(len);
    (head, (len - head) / SECTOR * SECTOR)
}

/// Reads any range of bytes. Whole sectors are read in one go; at the edges a sector is read and
/// only a part of it used.
fn read_range<D: BlockDevice>(
    disk: &mut D,
    offset: u64,
    out: &mut [u8],
) -> Result<(), StorageError> {
    let (head, whole) = split(offset, out.len());
    let (first, rest) = out.split_at_mut(head);
    let (middle, last) = rest.split_at_mut(whole);
    let mut at = offset;
    for (part, aligned) in [(first, false), (middle, true), (last, false)] {
        if part.is_empty() {
            continue;
        }
        let (n, within) = (at / SECTOR as u64, (at % SECTOR as u64) as usize);
        if aligned {
            disk.read_sectors(n, part)?;
        } else {
            let mut sector = [0u8; SECTOR];
            disk.read_sector(n, &mut sector)?;
            part.copy_from_slice(&sector[within..within + part.len()]);
        }
        at += part.len() as u64;
    }
    Ok(())
}

/// Writes any range of bytes. Whole sectors are written in one go; at the edges a sector is read,
/// changed and written back.
fn write_range<D: BlockDevice>(disk: &mut D, offset: u64, data: &[u8]) -> Result<(), StorageError> {
    let (head, whole) = split(offset, data.len());
    let (first, rest) = data.split_at(head);
    let (middle, last) = rest.split_at(whole);
    let mut at = offset;
    for (part, aligned) in [(first, false), (middle, true), (last, false)] {
        if part.is_empty() {
            continue;
        }
        let (n, within) = (at / SECTOR as u64, (at % SECTOR as u64) as usize);
        if aligned {
            disk.write_sectors(n, part)?;
        } else {
            let mut sector = [0u8; SECTOR];
            disk.read_sector(n, &mut sector)?;
            sector[within..within + part.len()].copy_from_slice(part);
            disk.write_sector(n, &sector)?;
        }
        at += part.len() as u64;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BaseImage, Layered, Volume, VolumeKey};
    use sha2::{Digest, Sha256};
    use std::io::Cursor;

    /// Ranges at any place and of any length, over base and written sectors alike, read and leave
    /// exactly what a plain array would, also after the disk is opened again.
    #[test]
    fn ranges_match_a_plain_array_whatever_their_edges() {
        const LEN: usize = 300 * SECTOR;
        let base: Vec<u8> = (0..LEN).map(|i| (i / 7 % 251) as u8).collect();
        let sha: [u8; 32] = Sha256::digest(&base).into();
        let key = VolumeKey::from_bytes(&[9; 64]);
        let open = || BaseImage::open(Cursor::new(base.clone()), &sha).unwrap();
        let mut disk = Layered::create(open(), Cursor::new(Vec::new()), &key).unwrap();
        let mut want = base.clone();
        let mut seed = 1u64;
        let mut next = |below: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize % below
        };
        for round in 0..400 {
            let at = next(LEN);
            let len = match round % 3 {
                0 => next(3 * SECTOR),
                1 => next(40) * SECTOR,
                _ => next(LEN),
            }
            .min(LEN - at);
            let at = if round % 2 == 0 {
                at
            } else {
                at / SECTOR * SECTOR
            };
            if round % 5 < 2 {
                let data: Vec<u8> = (0..len).map(|i| (i + round) as u8).collect();
                write_range(&mut disk, at as u64, &data).unwrap();
                want[at..at + len].copy_from_slice(&data);
            } else {
                let mut got = vec![0u8; len];
                read_range(&mut disk, at as u64, &mut got).unwrap();
                assert!(got == want[at..at + len], "round {round}: {len} at {at}");
            }
        }
        let (_, top) = disk.into_parts();
        let mut again = Layered::open(open(), top, &key).unwrap();
        let mut got = vec![0u8; LEN];
        read_range(&mut again, 0, &mut got).unwrap();
        assert!(got == want);
        // Reading one sector at a time gives the same.
        let mut one = [0u8; SECTOR];
        for n in 0..300 {
            again.read_sector(n as u64, &mut one).unwrap();
            assert!(one == want[n * SECTOR..(n + 1) * SECTOR]);
        }
    }

    #[test]
    fn a_range_past_the_end_is_refused_and_writes_nothing() {
        let key = VolumeKey::from_bytes(&[9; 64]);
        let mut v = Volume::create(Cursor::new(Vec::new()), &key, 4).unwrap();
        let two = [1u8; 2 * SECTOR];
        assert!(v.write_sectors(3, &two).is_err());
        assert!(v.write_sectors(u64::MAX, &two).is_err());
        assert!(v.read_sectors(0, &mut [0u8; 100]).is_err());
        let mut last = [9u8; SECTOR];
        v.read_sector(3, &mut last).unwrap();
        assert_eq!(last, [0u8; SECTOR]);
    }
}
