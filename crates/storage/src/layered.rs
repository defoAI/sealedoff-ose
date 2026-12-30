// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! A Space's disk as two layers (SP-3): a shared base image, and the Space's own encrypted layer on
//! top.
//!
//! All Spaces of a template boot from the same base image, which is never written to. What a Space
//! writes goes to its own layer. A Space that forgets starts again by throwing that layer away *and
//! its key*: the old data is not erased block by block, it can no longer be decrypted.
//!
//! How it works:
//! 1. [`BaseImage::open`] checks the whole image against its hash. On the way it makes a
//!    [`ChunkTable`] with a hash for each 64 KiB.
//! 2. [`Layered`] keeps a bitmap of the sectors that the Space has written. A read takes those from
//!    the top layer and all others from the base.
//! 3. Each chunk of the base is checked against the table when it is read. So a file that was
//!    changed under a running Space gives an error, never false data.
//! 4. A disk can be larger than its base ([`Layered::grow`]). The base never changes, because every
//!    Space's unwritten sectors are read from it. What lies past it has a bitmap and data of its own,
//!    behind those of the first part, which do not move. There, a sector that was never written reads
//!    as zeros:
//!
//!    `header | bitmap of the base's part | its data | bitmap of the rest | its data`
//!
//!    The rest is laid out once, as large as the disk may ever get. How much of it is in use is in the
//!    header, and only ever rises: a file system must not find its disk smaller than it left it.
//! 5. What the Space no longer needs it can give back ([`Layered::discard`]). Those sectors read as if
//!    they had never been written, and the Mac gets their room.
//!
//! Where it fits:
//! - The engine puts a Space's disks together from these (`start.rs`, `create.rs`), and copies a
//!   layer with [`Layered::copy_written`] when a template gets a Space's files.
//! - The top layer is a [`Volume`] (`lib.rs`); `nbd.rs` serves the result to the VM.

use crate::{StorageError, Volume, VolumeKey, SECTOR};
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, VecDeque};
use std::io::{Read, Seek, SeekFrom, Write};

/// Bytes in a chunk of a base image, each of which has its own hash.
pub const CHUNK: usize = 64 * 1024;

/// How many checked chunks a base keeps in memory: 4 MiB in all.
const CACHED: usize = 64;

/// The SHA-256 of each [`CHUNK`] of a base image. For an image of 8 GB the table takes 4 MB.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChunkTable {
    /// The size of the image in bytes.
    pub len: u64,
    pub hashes: Vec<[u8; 32]>,
}

impl ChunkTable {
    /// Returns a builder that makes the table from the image's bytes, given in order.
    pub fn builder() -> ChunkBuilder {
        ChunkBuilder {
            table: ChunkTable {
                len: 0,
                hashes: Vec::new(),
            },
            part: Vec::with_capacity(CHUNK),
        }
    }

    /// Encodes the table for a file: the image's size, then the hashes.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = Vec::with_capacity(8 + self.hashes.len() * 32);
        v.extend_from_slice(&self.len.to_le_bytes());
        for h in &self.hashes {
            v.extend_from_slice(h);
        }
        v
    }

    /// Decodes what [`Self::to_bytes`] wrote. Returns `None` if the number of hashes does not fit
    /// the image's size.
    pub fn from_bytes(b: &[u8]) -> Option<ChunkTable> {
        let len = u64::from_le_bytes(b.get(..8)?.try_into().ok()?);
        let rest = &b[8..];
        if !rest.len().is_multiple_of(32) {
            return None;
        }
        let hashes: Vec<[u8; 32]> = rest
            .chunks(32)
            .map(|c| c.try_into().expect("32 bytes"))
            .collect();
        (hashes.len() as u64 == len.div_ceil(CHUNK as u64)).then_some(ChunkTable { len, hashes })
    }

    /// Returns the hash of the table itself, which the engine keeps in a sealed record.
    pub fn digest(&self) -> [u8; 32] {
        Sha256::digest(self.to_bytes()).into()
    }
}

/// Makes a [`ChunkTable`] while the image is read.
pub struct ChunkBuilder {
    table: ChunkTable,
    /// The bytes of the chunk that is not complete yet.
    part: Vec<u8>,
}

impl ChunkBuilder {
    /// Adds the next bytes of the image.
    pub fn update(&mut self, mut data: &[u8]) {
        self.table.len += data.len() as u64;
        while !data.is_empty() {
            let take = (CHUNK - self.part.len()).min(data.len());
            self.part.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.part.len() == CHUNK {
                self.table.hashes.push(Sha256::digest(&self.part).into());
                self.part.clear();
            }
        }
    }

    /// Hashes the last chunk, which may be shorter, and returns the table.
    pub fn finish(mut self) -> ChunkTable {
        if !self.part.is_empty() {
            self.table.hashes.push(Sha256::digest(&self.part).into());
        }
        self.table
    }
}

/// Adds `data` to the hash of the whole image and to its chunk table, on two cores: each is a
/// SHA-256 of every byte, and an image has gigabytes.
pub fn hash_with_chunks(whole: &mut Sha256, chunks: &mut ChunkBuilder, data: &[u8]) {
    std::thread::scope(|s| {
        s.spawn(|| whole.update(data));
        chunks.update(data);
    });
}

/// The shared base image. It is in plain text, since it holds no user data, and it is only read. No
/// sector is served before the image has matched the SHA-256 in its signed manifest.
pub struct BaseImage<B> {
    sectors: u64,
    /// `None` for a base of zeros, which has nothing on disk to read or check (under a Mac Space's
    /// disk).
    image: Option<Image<B>>,
}

/// The file behind a base image, and the table its chunks are checked against.
struct Image<B> {
    device: B,
    table: std::sync::Arc<ChunkTable>,
    /// The chunks that were read and checked last, with the latest at the back. Reads that
    /// alternate between a few files hash each chunk once, not each time.
    cached: VecDeque<(u64, Vec<u8>)>,
}

impl<B: Read + Seek> BaseImage<B> {
    /// Opens a base whose whole hash was checked before (in this run, or as a sealed record says),
    /// with the chunk table made then.
    pub fn open_with_table(
        mut device: B,
        table: std::sync::Arc<ChunkTable>,
    ) -> Result<Self, StorageError> {
        let len = device.seek(SeekFrom::End(0))?;
        if !len.is_multiple_of(SECTOR as u64) {
            return Err(StorageError::SectorSize);
        }
        if len != table.len {
            return Err(StorageError::BaseMismatch);
        }
        Ok(Self::of(device, table))
    }

    /// Opens a base image and checks all of it against `expected_sha256`, making its chunk table on
    /// the way.
    pub fn open(mut device: B, expected_sha256: &[u8; 32]) -> Result<Self, StorageError> {
        device.seek(SeekFrom::Start(0))?;
        let mut hasher = Sha256::new();
        let mut chunks = ChunkTable::builder();
        let mut buf = vec![0u8; 4 << 20];
        loop {
            let n = device.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hash_with_chunks(&mut hasher, &mut chunks, &buf[..n]);
        }
        if hasher.finalize().as_slice() != expected_sha256 {
            return Err(StorageError::BaseMismatch);
        }
        let table = chunks.finish();
        if !table.len.is_multiple_of(SECTOR as u64) {
            return Err(StorageError::SectorSize);
        }
        Ok(Self::of(device, std::sync::Arc::new(table)))
    }

    /// Puts a checked device and its table together.
    fn of(device: B, table: std::sync::Arc<ChunkTable>) -> Self {
        Self {
            sectors: table.len / SECTOR as u64,
            image: Some(Image {
                device,
                table,
                cached: VecDeque::new(),
            }),
        }
    }

    /// Makes a base of `sectors` zero sectors that exists only in memory. Under a [`Layered`] top
    /// it is a disk that reads as zero where it was never written, as a Mac Space needs.
    pub fn zeros(sectors: u64) -> Self {
        Self {
            sectors,
            image: None,
        }
    }

    /// Returns the number of sectors.
    pub fn sectors(&self) -> u64 {
        self.sectors
    }

    /// Returns the table that every read is checked against; an empty one for a base of zeros.
    pub fn table(&self) -> std::sync::Arc<ChunkTable> {
        self.image
            .as_ref()
            .map_or_else(Default::default, |i| i.table.clone())
    }

    /// Reads whole sectors from `n` on. Each chunk they lie in is checked first.
    fn read(&mut self, n: u64, out: &mut [u8]) -> Result<(), StorageError> {
        let Some(image) = &mut self.image else {
            out.fill(0);
            return Ok(());
        };
        let mut at = n * SECTOR as u64;
        let mut out = out;
        while !out.is_empty() {
            let chunk = image.chunk(at / CHUNK as u64)?;
            let off = (at % CHUNK as u64) as usize;
            let take = (chunk.len() - off).min(out.len());
            let (now, rest) = out.split_at_mut(take);
            now.copy_from_slice(&chunk[off..off + take]);
            at += take as u64;
            out = rest;
        }
        Ok(())
    }
}

impl<B: Read + Seek> Image<B> {
    /// Returns chunk `c`, from the cache or read and checked now.
    fn chunk(&mut self, c: u64) -> Result<&[u8], StorageError> {
        if let Some(i) = self.cached.iter().position(|(i, _)| *i == c) {
            let hit = self.cached.remove(i).expect("found");
            self.cached.push_back(hit);
        } else {
            // Use the memory of the oldest chunk again.
            let mut chunk = if self.cached.len() >= CACHED {
                self.cached.pop_front().expect("full").1
            } else {
                Vec::new()
            };
            let start = c * CHUNK as u64;
            let left = self.table.len.checked_sub(start);
            let len = (CHUNK as u64).min(left.ok_or(StorageError::BaseMismatch)?) as usize;
            chunk.resize(len, 0);
            self.device.seek(SeekFrom::Start(start))?;
            self.device.read_exact(&mut chunk)?;
            let want = self
                .table
                .hashes
                .get(c as usize)
                .ok_or(StorageError::BaseMismatch)?;
            // The file was changed since it was checked: its bytes are never served.
            if Sha256::digest(&chunk).as_slice() != want {
                return Err(StorageError::BaseMismatch);
            }
            self.cached.push_back((c, chunk));
        }
        Ok(&self.cached.back().expect("just put there").1)
    }
}

/// How many sectors one sector of the bitmap covers, with a bit for each.
const BITS: u64 = (SECTOR * 8) as u64;

/// The most sectors a disk may have: 1 TiB. Nothing protects the header against changes, and the bitmap
/// of what it names has to fit in memory.
const MOST: u64 = (1 << 40) / SECTOR as u64;

/// One part of a disk: the sectors of the base, or those past it.
struct Part {
    /// The disk's sectors in it: the first, and how many.
    first: u64,
    count: u64,
    /// Where its bitmap begins in the top volume. Its data follows the bitmap.
    at: u64,
    /// One bit for each sector: whether it was written to the top layer.
    bitmap: Vec<u8>,
    /// The bitmap's sectors whose last write failed, so that the disk holds an older version of them,
    /// or a torn one. Each is written again with the next write to the sectors it covers, and before a
    /// flush is answered.
    unsaved: BTreeSet<u64>,
}

impl Part {
    /// Makes a part in which nothing was written.
    fn new(first: u64, count: u64, at: u64) -> Self {
        Part {
            first,
            count,
            at,
            bitmap: vec![0; count.div_ceil(BITS) as usize * SECTOR],
            unsaved: BTreeSet::new(),
        }
    }

    /// Returns where in the top volume its data begins.
    fn data(&self) -> u64 {
        self.at + self.count.div_ceil(BITS)
    }

    /// Returns the first sector of the top volume after it.
    fn end(&self) -> u64 {
        self.data() + self.count
    }

    /// Returns whether its sector `i` was written.
    fn written(&self, i: u64) -> bool {
        self.bitmap[(i / 8) as usize] & (1 << (i % 8)) != 0
    }

    /// Reads its bitmap.
    fn load<T: Read + Write + Seek>(mut self, top: &mut Volume<T>) -> Result<Self, StorageError> {
        for (i, chunk) in self.bitmap.chunks_mut(SECTOR).enumerate() {
            top.read_sector(self.at + i as u64, chunk)?;
        }
        Ok(self)
    }

    /// Writes sector `i` of its bitmap. It stays in `unsaved` until that has succeeded.
    fn save<T: Read + Write + Seek>(
        &mut self,
        top: &mut Volume<T>,
        i: u64,
    ) -> Result<(), StorageError> {
        let part = &self.bitmap[i as usize * SECTOR..(i as usize + 1) * SECTOR];
        top.write_sector(self.at + i, part)?;
        self.unsaved.remove(&i);
        Ok(())
    }

    /// Writes whole sectors from its sector `n` on.
    ///
    /// The data is written first and then the bitmap. So a write that fails, or a process that ends
    /// between the two, never marks a sector whose data is not there. A power cut before a flush can
    /// still do that, since the disk may store the two in either order.
    fn write<T: Read + Write + Seek>(
        &mut self,
        top: &mut Volume<T>,
        n: u64,
        data: &[u8],
    ) -> Result<(), StorageError> {
        let count = (data.len() / SECTOR) as u64;
        top.write_sectors(self.data() + n, data)?;
        // Mark the sectors as written, and save each part of the bitmap that changed.
        for i in n / BITS..=(n + count - 1) / BITS {
            for s in n.max(i * BITS)..(n + count).min((i + 1) * BITS) {
                if !self.written(s) {
                    self.bitmap[(s / 8) as usize] |= 1 << (s % 8);
                    self.unsaved.insert(i);
                }
            }
            if self.unsaved.contains(&i) {
                self.save(top, i)?;
            }
        }
        Ok(())
    }
}

/// A base image with an encrypted top layer. The first sectors of the top volume hold the bitmap of
/// written sectors, which is encrypted too; the rest correspond to the base sector for sector. What
/// lies past the base follows in the same way.
pub struct Layered<B, T> {
    base: BaseImage<B>,
    top: Volume<T>,
    /// The part over the base, and the one past it if the disk has grown.
    parts: Vec<Part>,
    /// How many sectors the disk has now.
    sectors: u64,
    /// Gives a range of the top layer's file back to the file system it is on, if that can.
    give_back: Option<fn(&T, u64, u64)>,
}

impl<B: Read + Seek, T: Read + Write + Seek + crate::Durable> Layered<B, T> {
    /// Makes everything written so far durable: the Space's sectors, and the record of which they
    /// are.
    pub fn sync(&mut self) -> Result<(), StorageError> {
        for part in &mut self.parts {
            while let Some(i) = part.unsaved.first().copied() {
                part.save(&mut self.top, i)?;
            }
        }
        self.top.sync()
    }

    /// Makes the disk `sectors` sectors large, if it is smaller. It is laid out for `room` sectors the
    /// first time, and never gets larger than that. Nothing that is there moves or changes, and what is
    /// new reads as zeros. Returns whether it grew.
    ///
    /// It can be stopped at any point: the disk then opens with its old size, and grows the next time.
    pub fn grow(&mut self, sectors: u64, room: u64) -> Result<bool, StorageError> {
        if sectors <= self.sectors {
            return Ok(false);
        }
        if room > MOST {
            return Err(StorageError::OutOfRange(room, MOST));
        }
        let first = &self.parts[0];
        let more = match self.parts.get(1) {
            Some(more) => more.count,
            None => room.max(sectors) - first.count,
        };
        let sectors = sectors.min(first.count + more);
        if sectors <= self.sectors {
            return Ok(false);
        }
        if self.parts.len() > 1 {
            self.top.resize_disk(sectors)?;
        } else {
            let more = Part::new(first.count, more, first.end());
            self.top
                .extend(more.end(), more.data() - more.at, sectors)?;
            self.parts.push(more);
        }
        self.sectors = sectors;
        Ok(true)
    }
}

impl<B: Read + Seek, T: Read + Write + Seek> Layered<B, T> {
    /// Makes a new, empty top layer over `base`.
    pub fn create(base: BaseImage<B>, top: T, key: &VolumeKey) -> Result<Self, StorageError> {
        let part = Part::new(0, base.sectors, 0);
        // Only the bitmap is written, so a new Space takes kilobytes and not the size of its disk.
        let mut top = Volume::create(top, key, part.end())?;
        let zero = [0u8; SECTOR];
        for i in 0..part.data() {
            top.write_sector(i, &zero)?;
        }
        Ok(Self {
            sectors: base.sectors,
            base,
            top,
            parts: vec![part],
            give_back: None,
        })
    }

    /// Opens an existing top layer, when a Space that keeps its files starts again.
    pub fn open(base: BaseImage<B>, top: T, key: &VolumeKey) -> Result<Self, StorageError> {
        let mut top = Volume::open(top, key)?;
        let first = Part::new(0, base.sectors, 0);
        let Some(disk) = top.disk() else {
            if top.sectors() != first.end() {
                return Err(StorageError::BaseMismatch);
            }
            let parts = vec![first.load(&mut top)?];
            return Ok(Self {
                sectors: base.sectors,
                base,
                top,
                parts,
                give_back: None,
            });
        };
        // The rest of the volume is a bitmap and the sectors it covers. The disk must fit in there.
        let rest = top.sectors().saturating_sub(first.end());
        let count = rest - rest.div_ceil(BITS + 1);
        if disk <= base.sectors || disk > base.sectors + count || base.sectors + count > MOST {
            return Err(StorageError::BaseMismatch);
        }
        let more = Part::new(base.sectors, count, first.end());
        if more.end() != top.sectors() {
            return Err(StorageError::BaseMismatch);
        }
        let parts = vec![first.load(&mut top)?, more.load(&mut top)?];
        Ok(Self {
            sectors: disk,
            base,
            top,
            parts,
            give_back: None,
        })
    }

    /// Sets what gives a range of the top layer's file back: its offset and length in bytes.
    pub fn gives_back_with(&mut self, how: fn(&T, u64, u64)) {
        self.give_back = Some(how);
    }

    /// Returns the number of sectors of the disk: those of the base, and those past it.
    pub fn sectors(&self) -> u64 {
        self.sectors
    }

    /// Returns the part that sector `n` is in: its place in `parts`, and the sector's number there.
    fn part(&self, n: u64) -> (usize, u64) {
        match n.checked_sub(self.base.sectors) {
            Some(past) => (1, past),
            None => (0, n),
        }
    }

    /// Reads sector `n`: from the top layer if it was written there, otherwise from the base.
    pub fn read_sector(&mut self, n: u64, out: &mut [u8]) -> Result<(), StorageError> {
        if n >= self.sectors() {
            return Err(StorageError::OutOfRange(n, self.sectors()));
        }
        if out.len() != SECTOR {
            return Err(StorageError::SectorSize);
        }
        self.read_sectors(n, out)
    }

    /// Writes sector `n` to the top layer.
    pub fn write_sector(&mut self, n: u64, data: &[u8]) -> Result<(), StorageError> {
        if data.len() != SECTOR {
            return Err(StorageError::SectorSize);
        }
        self.write_sectors(n, data)
    }

    /// Returns how many sectors from `n` on lie in the same part and the same layer (at most `most`),
    /// and whether that is the top one.
    fn run(&self, n: u64, most: u64) -> (u64, bool) {
        let (p, i) = self.part(n);
        let part = &self.parts[p];
        let top = part.written(i);
        let end = part.count.min(i.saturating_add(most));
        let same = (i + 1..end).take_while(|i| part.written(*i) == top);
        (1 + same.count() as u64, top)
    }

    /// Checks that `len` bytes from sector `n` on are whole sectors inside the disk, and returns
    /// how many sectors they are.
    fn check(&self, n: u64, len: usize) -> Result<u64, StorageError> {
        if !len.is_multiple_of(SECTOR) {
            return Err(StorageError::SectorSize);
        }
        let count = (len / SECTOR) as u64;
        let sectors = self.sectors();
        if n.checked_add(count).is_none_or(|end| end > sectors) {
            return Err(StorageError::OutOfRange(n, sectors));
        }
        Ok(count)
    }

    /// Reads whole sectors from `n` on. Each run that lies in one layer is read in one go.
    pub fn read_sectors(&mut self, n: u64, out: &mut [u8]) -> Result<(), StorageError> {
        let count = self.check(n, out.len())?;
        let mut done = 0;
        while done < count {
            let at = n + done;
            let (run, top) = self.run(at, count - done);
            let to = &mut out[done as usize * SECTOR..(done + run) as usize * SECTOR];
            let (p, i) = self.part(at);
            match (top, p) {
                (true, _) => self.top.read_sectors(self.parts[p].data() + i, to)?,
                (false, 0) => self.base.read(at, to)?,
                // Past the base, what was never written is zeros.
                (false, _) => to.fill(0),
            }
            done += run;
        }
        Ok(())
    }

    /// Writes whole sectors from `n` on to the top layer.
    ///
    /// Past the base, zeros are not stored where nothing was written yet, since those sectors read as
    /// zeros already. A file system that grows writes about 900 MB of them.
    pub fn write_sectors(&mut self, n: u64, data: &[u8]) -> Result<(), StorageError> {
        self.store(n, data, false)
    }

    /// Writes whole sectors from `n` on. With `all`, every one of them counts as written afterwards, also
    /// one of zeros past the base.
    fn store(&mut self, n: u64, data: &[u8], all: bool) -> Result<(), StorageError> {
        self.check(n, data.len())?;
        let base = self.base.sectors;
        let below = base.saturating_sub(n).min((data.len() / SECTOR) as u64);
        let (first, past) = data.split_at(below as usize * SECTOR);
        if !first.is_empty() {
            self.parts[0].write(&mut self.top, n, first)?;
        }
        if past.is_empty() {
            return Ok(());
        }
        let part = &mut self.parts[1];
        let from = n + below - base;
        let nothing = |part: &Part, i: usize, sector: &[u8]| {
            !all && !part.written(from + i as u64) && sector.iter().all(|b| *b == 0)
        };
        let sectors: Vec<&[u8]> = past.chunks(SECTOR).collect();
        let mut i = 0;
        while i < sectors.len() {
            if nothing(part, i, sectors[i]) {
                i += 1;
                continue;
            }
            let run = (i..sectors.len())
                .take_while(|j| !nothing(part, *j, sectors[*j]))
                .count();
            let bytes = &past[i * SECTOR..(i + run) * SECTOR];
            part.write(&mut self.top, from + i as u64, bytes)?;
            i += run;
        }
        Ok(())
    }

    /// Forgets the `count` sectors from `n` on, which the Space no longer needs, and gives their room
    /// back. They then read as if they had never been written.
    ///
    /// The bitmap is saved first. A power cut between the two leaves room that is not given back, or
    /// sectors that read as noise, and the Space has said that it doesn't care what is in them.
    pub fn discard(&mut self, n: u64, count: u64) -> Result<(), StorageError> {
        let end = n.checked_add(count).filter(|end| *end <= self.sectors);
        let end = end.ok_or(StorageError::OutOfRange(n, self.sectors))?;
        let mut at = n;
        while let Some((from, run)) = self.next_written(at, end.saturating_sub(at)) {
            if from >= end {
                break;
            }
            let run = run.min(end - from);
            let (p, i) = self.part(from);
            let part = &mut self.parts[p];
            for s in i..i + run {
                part.bitmap[(s / 8) as usize] &= !(1 << (s % 8));
            }
            for b in i / BITS..=(i + run - 1) / BITS {
                part.unsaved.insert(b);
                part.save(&mut self.top, b)?;
            }
            if let Some(give) = self.give_back {
                self.top.give_back(part.data() + i, run, give);
            }
            at = from + run;
        }
        Ok(())
    }

    /// Returns the first run of written sectors at or after `from`: where it starts, and how many
    /// sectors it has, at most `most`. `None` when nothing more is written.
    pub fn next_written(&self, from: u64, most: u64) -> Option<(u64, u64)> {
        if most == 0 {
            return None;
        }
        for part in &self.parts {
            let mut i = from.saturating_sub(part.first);
            while i < part.count && !part.written(i) {
                // Skip eight sectors at a time where none was written, as in most of a home.
                i += if i.is_multiple_of(8) && part.bitmap[(i / 8) as usize] == 0 {
                    8
                } else {
                    1
                };
            }
            if i < part.count {
                let more = (i + 1..part.count.min(i + most)).take_while(|i| part.written(*i));
                return Some((part.first + i, 1 + more.count() as u64));
            }
        }
        None
    }

    /// Copies everything written here to `to`, a new layer over the same base under another key, which
    /// is at least as large.
    ///
    /// Returns the SHA-256 of what was copied: for each run the number of its first sector
    /// (little-endian) and then its bytes. So the same data gives the same digest under any key.
    /// `moved` is called with the number of sectors copied so far; if it returns false, the copy
    /// stops and `None` is returned.
    pub fn copy_written<B2: Read + Seek, T2: Read + Write + Seek>(
        &mut self,
        to: &mut Layered<B2, T2>,
        mut moved: impl FnMut(u64) -> bool,
    ) -> Result<Option<[u8; 32]>, StorageError> {
        if to.base.sectors != self.base.sectors
            || to.sectors() < self.sectors()
            || to.written_sectors() != 0
        {
            return Err(StorageError::BaseMismatch);
        }
        /// The most sectors copied at once: 1 MiB.
        const RUN: u64 = (1 << 20) / SECTOR as u64;
        let mut sha = Sha256::new();
        let mut buf = vec![0u8; RUN as usize * SECTOR];
        let (mut at, mut done) = (0, 0);
        while let Some((n, count)) = self.next_written(at, RUN) {
            if !moved(done) {
                return Ok(None);
            }
            let part = &mut buf[..count as usize * SECTOR];
            self.read_sectors(n, part)?;
            sha.update(n.to_le_bytes());
            sha.update(&*part);
            // Zeros too: the copy must have the same sectors, or a copy of it had another digest.
            to.store(n, part, true)?;
            at = n + count;
            done += count;
        }
        Ok(moved(done).then(|| sha.finalize().into()))
    }

    /// Returns how many sectors the Space has written.
    pub fn written_sectors(&self) -> u64 {
        let all = self.parts.iter().flat_map(|p| &p.bitmap);
        all.map(|b| b.count_ones() as u64).sum()
    }

    /// Takes the disk apart into its base and the device of the top layer.
    pub fn into_parts(self) -> (BaseImage<B>, T) {
        (self.base, self.top.into_inner())
    }
}
