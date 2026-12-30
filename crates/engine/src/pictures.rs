// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Takes out of a picture's file where and when it was taken.
//!
//! A photo carries more than what it shows: the place (GPS), the time, the camera and its serial
//! number, sometimes a small second copy of itself from before a crop. [`clean`] takes these notes
//! out before a picture reaches the Space it is sent to. The pixels stay exactly as they were,
//! because no picture is decoded or encoded again.
//!
//! The bytes may come from a Space, so they are read as an attacker's: every length and offset is
//! checked, nothing is allocated beyond the picture's own size, and a picture that is not exactly
//! what its kind should be is refused ([`Unclean::Damaged`]) rather than cleaned in part.
//!
//! How it works:
//! 1. [`format()`] tells the kind of picture from the file's first bytes.
//! 2. A JPEG, PNG or WebP is copied part by part, and the parts that hold notes are left out. Which
//!    way up the picture is, is read from its Exif and written back as an Exif with nothing else in
//!    it.
//! 3. In a HEIC, HEIF or AVIF, parts are found by their place in the file. So nothing is moved: the
//!    notes are filled with zeros where they lie.
//!
//! What goes: Exif (place, dates, make, model, serial numbers, lens, software, maker notes, small
//! copies), XMP, IPTC and Photoshop notes, comments, text, and everything after the picture's end.
//!
//! What stays:
//! - The pixels, which way up the picture is, and the colour profile, which can say for which
//!   device it was made, and when.
//! - In a HEIC, HEIF or AVIF: a small copy or a depth map kept as an item of its own, the names of
//!   items, and notes in any form other than Exif, XMP, descriptions and the boxes for notes.
//! - A film, a RAW file, a TIFF or any other kind is not cleaned at all ([`Unclean::Unknown`]).
//! - What the picture shows: a street sign in it still says where it is.
//!
//! Where it fits:
//! - The Mac host session cleans pictures on their way between Spaces
//!   (`crates/desktop-macos/src/sends/clean.rs`), and asks [`may_carry`] which files to mention to
//!   the user.

/// A kind of picture that [`clean`] can take the place and time out of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Jpeg,
    Png,
    Webp,
    /// HEIC, HEIF and AVIF still pictures.
    Heif,
}

/// The largest picture that [`clean`] takes, in bytes. The whole file is held in memory.
pub const MAX: u64 = 256 << 20;

/// Why a picture was not cleaned.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unclean {
    /// The file is of a kind that can't be cleaned (a video, a RAW file, a TIFF …).
    Unknown,
    /// The file is larger than [`MAX`].
    TooLarge,
    /// The file is not what its kind should be, and nothing is guessed.
    Damaged,
}

/// The brands by which an ISO file says that it is a still picture (in its `ftyp` box).
const BRANDS: [&[u8; 4]; 11] = [
    b"heic", b"heix", b"hevc", b"heim", b"heis", b"hevm", b"hevs", b"mif1", b"msf1", b"avif",
    b"avis",
];

/// The endings of files that usually carry where and when they were taken.
const CARRIERS: [&str; 52] = [
    "jpg", "jpeg", "jpe", "jfif", "png", "apng", "webp", "heic", "heif", "hif", "avif", "tif",
    "tiff", "gif", "bmp", "jxl", "jp2", "j2k", "psd", "dng", "cr2", "cr3", "crw", "nef", "nrw",
    "arw", "srf", "sr2", "raf", "orf", "rw2", "pef", "raw", "x3f", "erf", "3fr", "iiq", "mov",
    "mp4", "m4v", "avi", "mkv", "webm", "3gp", "3g2", "mts", "m2ts", "mpg", "mpeg", "wmv", "insv",
    "lrv",
];

/// The most items, boxes or pieces of items read from one HEIF file, so that a made-up file can't
/// use up the memory.
const MOST_ITEMS: usize = 1 << 16;

/// Returns the kind of picture that `head`, a file's first bytes, says it is, and `None` for a kind
/// that can't be cleaned. The file's name is never asked.
pub fn format(head: &[u8]) -> Option<Format> {
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some(Format::Jpeg);
    }
    if head.starts_with(&PNG) {
        return Some(Format::Png);
    }
    if head.len() >= 12 && &head[..4] == b"RIFF" && &head[8..12] == b"WEBP" {
        return Some(Format::Webp);
    }
    // An ISO file says in its first box what it is, and with what else it is compatible.
    if head.len() >= 12 && &head[4..8] == b"ftyp" {
        let known = |brand: &[u8]| BRANDS.iter().any(|b| b.as_slice() == brand);
        if known(&head[8..12]) {
            return Some(Format::Heif);
        }
        // The further brands the file lists as compatible, as many as `head` holds.
        let size = usize::try_from(be32(head, 0)?).ok()?;
        let end = size.min(head.len());
        let mut at = 16usize;
        while at.checked_add(4)? <= end {
            if known(&head[at..at + 4]) {
                return Some(Format::Heif);
            }
            at += 4;
        }
    }
    None
}

/// Checks by the ending of its name whether a file is a picture or a video that usually carries
/// where and when it was taken. Capitals make no difference.
pub fn may_carry(name: &str) -> bool {
    match name.rsplit_once('.') {
        Some((_, ending)) => CARRIERS.iter().any(|c| ending.eq_ignore_ascii_case(c)),
        None => false,
    }
}

/// Returns the same picture without where and when it was taken.
///
/// Fails if the file is too large, of a kind that can't be cleaned, or damaged. It is then not
/// cleaned at all.
pub fn clean(bytes: &[u8]) -> Result<Vec<u8>, Unclean> {
    if u64::try_from(bytes.len()).map_or(true, |len| len > MAX) {
        return Err(Unclean::TooLarge);
    }
    match format(bytes).ok_or(Unclean::Unknown)? {
        Format::Jpeg => jpeg(bytes).ok_or(Unclean::Damaged),
        Format::Png => png(bytes).ok_or(Unclean::Damaged),
        Format::Webp => webp(bytes).ok_or(Unclean::Damaged),
        Format::Heif => heif(bytes),
    }
}

// Numbers in a file. Each function returns `None` past the end of the file.

fn be16(b: &[u8], at: usize) -> Option<u16> {
    let s = b.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes([s[0], s[1]]))
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn be64(b: &[u8], at: usize) -> Option<u64> {
    let s = b.get(at..at.checked_add(8)?)?;
    let mut v = [0u8; 8];
    v.copy_from_slice(s);
    Some(u64::from_be_bytes(v))
}

fn le32(b: &[u8], at: usize) -> Option<u32> {
    let s = b.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

// Which way up a picture is: read from its Exif, and written back alone.

/// Returns which way up a picture is, 2 to 8, from its Exif (a TIFF header and its first
/// directory).
///
/// Returns `None` when the picture is upright (1), when the Exif does not say, and when the Exif
/// can't be read. The Exif is taken out in every case, and no guess is written in its place.
fn orientation(tiff: &[u8]) -> Option<u16> {
    // The first bytes say in which order the bytes of each number are.
    let little = match tiff.get(..4)? {
        [b'I', b'I', 0x2A, 0] => true,
        [b'M', b'M', 0, 0x2A] => false,
        _ => return None,
    };
    let u16_at = |at: usize| -> Option<u16> {
        let s = tiff.get(at..at.checked_add(2)?)?;
        Some(if little {
            u16::from_le_bytes([s[0], s[1]])
        } else {
            u16::from_be_bytes([s[0], s[1]])
        })
    };
    let u32_at = |at: usize| -> Option<u32> {
        let s = tiff.get(at..at.checked_add(4)?)?;
        Some(if little {
            u32::from_le_bytes([s[0], s[1], s[2], s[3]])
        } else {
            u32::from_be_bytes([s[0], s[1], s[2], s[3]])
        })
    };
    // Look through the directory's entries, 12 bytes each, for the one named Orientation.
    let ifd = usize::try_from(u32_at(4)?).ok()?;
    let count = usize::from(u16_at(ifd)?);
    for i in 0..count {
        let entry = ifd.checked_add(2)?.checked_add(i.checked_mul(12)?)?;
        if u16_at(entry)? != 0x0112 {
            continue;
        }
        // The entry must hold exactly one value of the type SHORT, which then lies in the entry
        // itself.
        if u16_at(entry.checked_add(2)?)? != 3 || u32_at(entry.checked_add(4)?)? != 1 {
            return None;
        }
        let value = u16_at(entry.checked_add(8)?)?;
        return (2..=8).contains(&value).then_some(value);
    }
    None
}

/// Returns an Exif that says only which way up the picture is: a TIFF header and one directory
/// entry.
fn exif_of(orientation: u16) -> [u8; 26] {
    let o = orientation.to_be_bytes();
    [
        b'M', b'M', 0, 0x2A, 0, 0, 0, 8, // big-endian TIFF, the directory at 8
        0, 1, // one entry
        0x01, 0x12, 0, 3, 0, 0, 0, 1, o[0], o[1], 0, 0, // Orientation, one SHORT
        0, 0, 0, 0, // no further directory
    ]
}

// JPEG: a list of segments, each with a marker and a length, and the coded picture after a scan.

/// Returns a JPEG's segments up to its end, without the ones that hold notes.
fn jpeg(b: &[u8]) -> Option<Vec<u8>> {
    if !b.starts_with(&[0xFF, 0xD8]) {
        return None;
    }
    let mut out = Vec::with_capacity(b.len());
    out.extend_from_slice(&[0xFF, 0xD8]);
    // Where the new Exif goes: after the start and the JFIF header that follows it.
    let mut exif_at = out.len();
    let mut leading = true;
    // The first Exif decides which way up; `None` until one is seen.
    let mut turned: Option<Option<u16>> = None;
    let (mut frame, mut scan) = (false, false);
    let mut pos = 2usize;
    loop {
        if *b.get(pos)? != 0xFF {
            return None;
        }
        // Any number of 0xFF may come before a marker.
        while *b.get(pos.checked_add(1)?)? == 0xFF {
            pos += 1;
        }
        let marker = b[pos + 1];
        let body = pos.checked_add(2)?;
        // The end of the picture. Whatever follows it in the file is left out.
        if marker == 0xD9 {
            if !(frame && scan) {
                return None;
            }
            out.extend_from_slice(&[0xFF, 0xD9]);
            break;
        }
        // Every other marker has a length and its data.
        let known = matches!(marker, 0xC0..=0xC7 | 0xC9..=0xCF | 0xDA..=0xDD | 0xE0..=0xEF | 0xFE);
        if !known {
            return None;
        }
        let len = usize::from(be16(b, body)?);
        if len < 2 {
            return None;
        }
        let end = body.checked_add(len)?;
        let payload = b.get(body + 2..end)?;
        // Copies a segment to the cleaned picture.
        let keep = |out: &mut Vec<u8>, payload: &[u8]| -> Option<()> {
            let len = u16::try_from(payload.len().checked_add(2)?).ok()?;
            out.extend_from_slice(&[0xFF, marker]);
            out.extend_from_slice(&len.to_be_bytes());
            out.extend_from_slice(payload);
            Some(())
        };
        let mut header = false;
        match marker {
            // The JFIF header: its version and density stay, but not a small copy of the picture
            // inside it.
            0xE0 if payload.starts_with(b"JFIF\0") => {
                keep(&mut out, payload.get(..12)?)?;
                out.extend_from_slice(&[0, 0]);
                let at = out.len() - 16;
                out[at..at + 2].copy_from_slice(&16u16.to_be_bytes());
                header = leading;
            }
            // Exif is left out; only which way up the picture is, is read from it.
            0xE1 if payload.starts_with(b"Exif\0\0") => {
                if turned.is_none() {
                    turned = Some(orientation(&payload[6..]));
                }
            }
            // The colour profile and Adobe's note of how the colours are stored are needed to draw
            // the picture.
            0xE2 if payload.starts_with(b"ICC_PROFILE\0") => keep(&mut out, payload)?,
            0xEE if payload.starts_with(b"Adobe") => keep(&mut out, payload)?,
            // Every other application segment and comment goes.
            0xE0..=0xEF | 0xFE => {}
            // A frame header (0xC4 is a Huffman table, 0xCC arithmetic conditioning).
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF => {
                frame = true;
                keep(&mut out, payload)?;
            }
            // A scan, which must come after a frame header.
            0xDA => {
                if !frame {
                    return None;
                }
                scan = true;
                keep(&mut out, payload)?;
                // The coded picture runs to the next marker. In it, 0xFF is still data when 0x00, a
                // restart marker or another 0xFF follows.
                let mut at = end;
                loop {
                    let found = at.checked_add(b.get(at..)?.iter().position(|&x| x == 0xFF)?)?;
                    match *b.get(found + 1)? {
                        0x00 | 0xD0..=0xD7 => at = found + 2,
                        0xFF => at = found + 1,
                        _ => {
                            // The scan is over: copy it, and go on with the marker that was found.
                            out.extend_from_slice(&b[end..found]);
                            pos = found;
                            break;
                        }
                    }
                }
                leading = false;
                continue;
            }
            _ => keep(&mut out, payload)?,
        }
        // Remember the place after the JFIF header, as long as nothing else has come.
        if header {
            exif_at = out.len();
        } else if !matches!(marker, 0xE0..=0xEF | 0xFE) {
            leading = false;
        }
        pos = end;
    }
    // The picture is not upright, so the cleaned file says that in an Exif of its own.
    if let Some(Some(o)) = turned {
        let mut exif = vec![0xFF, 0xE1, 0, 34];
        exif.extend_from_slice(b"Exif\0\0");
        exif.extend_from_slice(&exif_of(o));
        out.splice(exif_at..exif_at, exif);
    }
    Some(out)
}

// PNG: a list of chunks, each with a length, a name and a checksum.

/// The eight bytes every PNG starts with.
const PNG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// The chunks a PNG is drawn from. Every other chunk that a PNG marks as optional is left out.
const PNG_KEPT: [&[u8; 4]; 22] = [
    b"IHDR", b"PLTE", b"IDAT", b"IEND", b"tRNS", b"gAMA", b"cHRM", b"sRGB", b"iCCP", b"sBIT",
    b"bKGD", b"pHYs", b"hIST", b"sPLT", b"cICP", b"mDCv", b"mDCV", b"cLLi", b"cLLI", b"acTL",
    b"fcTL", b"fdAT",
];

/// The table for the CRC-32 that PNG uses, worked out while compiling.
const CRC: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 == 1 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[n] = c;
        n += 1;
    }
    table
};

/// Returns the CRC-32 of a PNG chunk's type and data.
fn crc(bytes: &[u8]) -> u32 {
    !bytes
        .iter()
        .fold(!0u32, |c, &x| CRC[usize::from((c as u8) ^ x)] ^ (c >> 8))
}

/// Returns a PNG's chunks up to its end, without the ones that hold notes.
fn png(b: &[u8]) -> Option<Vec<u8>> {
    if !b.starts_with(&PNG) {
        return None;
    }
    let mut out = Vec::with_capacity(b.len());
    out.extend_from_slice(&PNG);
    let mut exif_at = None;
    let mut turned: Option<Option<u16>> = None;
    let mut pos = PNG.len();
    let mut first = true;
    loop {
        // Read one chunk, and check its name and its checksum.
        let len = usize::try_from(be32(b, pos)?).ok()?;
        if len > 0x7FFF_FFFF {
            return None;
        }
        let kind = b.get(pos + 4..pos.checked_add(8)?)?;
        if !kind.iter().all(u8::is_ascii_alphabetic) {
            return None;
        }
        let data_end = pos.checked_add(8)?.checked_add(len)?;
        let end = data_end.checked_add(4)?;
        let data = b.get(pos + 8..data_end)?;
        if be32(b, data_end)? != crc(&b[pos + 4..data_end]) {
            return None;
        }
        // The first chunk is the header, and no other is.
        if first != (kind == b"IHDR") || (first && len != 13) {
            return None;
        }
        first = false;
        // The end, which must come after some of the picture. Whatever follows it in the file is
        // left out.
        if kind == b"IEND" {
            if len != 0 || exif_at.is_none() {
                return None;
            }
            out.extend_from_slice(&b[pos..end]);
            break;
        }
        // A new Exif goes before the picture's first data.
        if kind == b"IDAT" && exif_at.is_none() {
            exif_at = Some(out.len());
        }
        if PNG_KEPT.iter().any(|k| k.as_slice() == kind) {
            out.extend_from_slice(&b[pos..end]);
        } else if kind[0].is_ascii_uppercase() {
            // The file marks this chunk as one the picture cannot be drawn without, and it is
            // unknown here.
            return None;
        } else if kind == b"eXIf" && turned.is_none() {
            turned = Some(orientation(data));
        }
        pos = end;
    }
    // The picture is not upright, so the cleaned file says that in an Exif of its own.
    if let (Some(Some(o)), Some(at)) = (turned, exif_at) {
        let mut chunk = vec![0, 0, 0, 26];
        chunk.extend_from_slice(b"eXIf");
        chunk.extend_from_slice(&exif_of(o));
        let sum = crc(&chunk[4..]);
        chunk.extend_from_slice(&sum.to_be_bytes());
        out.splice(at..at, chunk);
    }
    Some(out)
}

// WebP: a RIFF file, a list of named chunks that are padded to an even length.

/// Reads the RIFF chunk at `pos`: returns its name, its data, and where the next one starts. The
/// byte that pads an odd length may be missing at the very end.
fn riff_chunk(b: &[u8], pos: usize, end: usize) -> Option<(&[u8], &[u8], usize)> {
    let size = usize::try_from(le32(b, pos.checked_add(4)?)?).ok()?;
    let start = pos.checked_add(8)?;
    let data_end = start.checked_add(size)?;
    if data_end > end {
        return None;
    }
    let next = data_end.checked_add(size & 1)?.min(end);
    Some((&b[pos..pos + 4], b.get(start..data_end)?, next))
}

/// Appends a RIFF chunk to `out`, padded to an even length.
fn riff_put(out: &mut Vec<u8>, name: &[u8], data: &[u8]) -> Option<()> {
    out.extend_from_slice(name);
    out.extend_from_slice(&u32::try_from(data.len()).ok()?.to_le_bytes());
    out.extend_from_slice(data);
    if data.len() % 2 == 1 {
        out.push(0);
    }
    Some(())
}

/// Checks whether a chunk holds the picture itself, coded with loss or without.
fn is_image(name: &[u8]) -> bool {
    name == b"VP8 " || name == b"VP8L"
}

/// Returns a WebP's chunks, without the ones that hold notes.
fn webp(b: &[u8]) -> Option<Vec<u8>> {
    if b.len() < 12 || &b[..4] != b"RIFF" || &b[8..12] != b"WEBP" {
        return None;
    }
    let end = usize::try_from(le32(b, 4)?).ok()?.checked_add(8)?;
    if end > b.len() {
        return None;
    }
    let mut out = Vec::with_capacity(end);
    out.extend_from_slice(&b[..12]);
    let (name, data, mut pos) = riff_chunk(b, 12, end)?;
    if is_image(name) {
        // The simple kind of WebP: one chunk, which is the picture.
        riff_put(&mut out, name, data)?;
    } else if name == b"VP8X" && data.len() == 10 {
        // The extended kind: a header with flags, then any number of chunks.
        let flags_at = out.len() + 8;
        riff_put(&mut out, name, data)?;
        // The header no longer announces Exif or XMP. Exif is announced again below if any is
        // written.
        out[flags_at] &= !0x0C;
        let mut turned: Option<Option<u16>> = None;
        let mut pictures = false;
        while pos < end {
            let (name, data, next) = riff_chunk(b, pos, end)?;
            pos = next;
            if name == b"EXIF" {
                if turned.is_none() {
                    let tiff = data.strip_prefix(b"Exif\0\0").unwrap_or(data);
                    turned = Some(orientation(tiff));
                }
            } else if name == b"ANMF" {
                // A frame of an animation: its place and timing, then chunks of its own.
                let mut frame = data.get(..16)?.to_vec();
                let mut at = 16usize;
                let mut drawn = false;
                while at < data.len() {
                    let (name, part, next) = riff_chunk(data, at, data.len())?;
                    at = next;
                    if is_image(name) || name == b"ALPH" {
                        drawn |= is_image(name);
                        riff_put(&mut frame, name, part)?;
                    }
                }
                if !drawn {
                    return None;
                }
                pictures = true;
                riff_put(&mut out, b"ANMF", &frame)?;
            } else if is_image(name) || name == b"ICCP" || name == b"ANIM" || name == b"ALPH" {
                pictures |= is_image(name);
                riff_put(&mut out, name, data)?;
            }
        }
        // There must have been a picture. If it is not upright, an Exif at the end says so.
        if !pictures {
            return None;
        }
        if let Some(Some(o)) = turned {
            out[flags_at] |= 0x08;
            riff_put(&mut out, b"EXIF", &exif_of(o))?;
        }
    } else {
        return None;
    }
    // The file's size stands in its header, and is now smaller.
    let size = u32::try_from(out.len().checked_sub(8)?).ok()?;
    out[4..8].copy_from_slice(&size.to_le_bytes());
    Some(out)
}

// HEIC, HEIF and AVIF: an ISO file of nested boxes. The `meta` box lists the items (picture, Exif,
// XMP) and says where in the file each one's data lies.

/// A box of an ISO file: its kind, where its contents start and where it ends.
struct IsoBox {
    /// Its four letters.
    kind: [u8; 4],
    /// Where its contents start.
    body: usize,
    /// Where the box ends, and the next one starts.
    end: usize,
}

/// Returns the boxes that fill `pos..end` exactly, or `None` if they do not.
fn boxes(b: &[u8], mut pos: usize, end: usize) -> Option<Vec<IsoBox>> {
    let mut found = Vec::new();
    while pos < end {
        // A box starts with its size and its kind.
        let mut kind = [0u8; 4];
        kind.copy_from_slice(b.get(pos.checked_add(4)?..pos.checked_add(8)?)?);
        // A size of 0 means up to the end, and 1 that a longer size follows.
        let (header, size) = match be32(b, pos)? {
            0 => (8, end - pos),
            1 => (16, usize::try_from(be64(b, pos.checked_add(8)?)?).ok()?),
            n => (8, usize::try_from(n).ok()?),
        };
        let box_end = pos.checked_add(size)?;
        // A `uuid` box has sixteen bytes more of a header, which are its name.
        let header = if &kind == b"uuid" {
            header + 16
        } else {
            header
        };
        // A box must hold its own header and end inside its parent.
        if size < header || box_end > end || found.len() >= MOST_ITEMS {
            return None;
        }
        found.push(IsoBox {
            kind,
            body: pos + header,
            end: box_end,
        });
        pos = box_end;
    }
    Some(found)
}

/// Reads the fields of a box one after the other, never past the box's end.
struct Fields<'a> {
    /// The whole file.
    b: &'a [u8],
    /// Where the next field starts.
    pos: usize,
    /// Where the box ends.
    end: usize,
}

impl Fields<'_> {
    /// Reads an unsigned number of 0 to 8 bytes.
    fn number(&mut self, size: usize) -> Option<u64> {
        let end = self.pos.checked_add(size)?;
        if end > self.end || size > 8 {
            return None;
        }
        let value = self.b[self.pos..end]
            .iter()
            .fold(0u64, |v, &x| (v << 8) | u64::from(x));
        self.pos = end;
        Some(value)
    }

    /// Reads the next `len` bytes.
    fn bytes(&mut self, len: usize) -> Option<&[u8]> {
        let end = self.pos.checked_add(len)?;
        if end > self.end {
            return None;
        }
        let s = &self.b[self.pos..end];
        self.pos = end;
        Some(s)
    }

    /// Reads text up to its zero byte.
    fn text(&mut self) -> Option<&[u8]> {
        let rest = &self.b[self.pos..self.end];
        let len = rest.iter().position(|&x| x == 0)?;
        self.pos += len + 1;
        Some(&rest[..len])
    }
}

/// One piece of an item's data, as the `iloc` box lists it.
struct Piece {
    /// The number of the item the piece belongs to.
    item: u32,
    /// What `offset` is counted from. 0: the file's start; 1: the start of the `idat` box.
    method: u8,
    /// Whether the data is in another file.
    elsewhere: bool,
    /// Where the piece starts, and below how long it is; a length of zero means "to the end".
    offset: u64,
    len: u64,
}

/// Returns the numbers of the items that are notes, from the list of items `iinf`: Exif, and XMP
/// (an item of the type `mime` that holds RDF).
fn notes(b: &[u8], iinf: &IsoBox) -> Option<Vec<u32>> {
    let mut f = Fields {
        b,
        pos: iinf.body,
        end: iinf.end,
    };
    // The list starts with its version and the number of entries.
    let version = f.number(1)?;
    f.number(3)?;
    let count = f.number(if version == 0 { 2 } else { 4 })?;
    let entries = boxes(b, f.pos, iinf.end)?;
    if u64::try_from(entries.len()).ok()? != count {
        return None;
    }
    let mut ids = Vec::with_capacity(entries.len());
    let mut found = Vec::new();
    for entry in &entries {
        if &entry.kind != b"infe" {
            return None;
        }
        let mut f = Fields {
            b,
            pos: entry.body,
            end: entry.end,
        };
        // Each entry gives the item's number, whose size depends on the version, then the item's
        // kind.
        let id = match f.number(1)? {
            2 => f.number(3).and_then(|_| f.number(2))?,
            3 => f.number(3).and_then(|_| f.number(4))?,
            _ => return None,
        };
        let id = u32::try_from(id).ok()?;
        f.number(2)?;
        let kind = f.bytes(4)?;
        let note = if kind == b"Exif" {
            true
        } else if kind == b"mime" {
            f.text()?;
            f.text()?.eq_ignore_ascii_case(b"application/rdf+xml")
        } else {
            false
        };
        ids.push(id);
        if note {
            found.push(id);
        }
    }
    // Two items share a number, so it cannot be told which of them is the note.
    ids.sort_unstable();
    if ids.windows(2).any(|w| w[0] == w[1]) {
        return None;
    }
    Some(found)
}

/// Returns where the data of every item lies, from the list of places `iloc`.
fn pieces(b: &[u8], iloc: &IsoBox) -> Option<Vec<Piece>> {
    let mut f = Fields {
        b,
        pos: iloc.body,
        end: iloc.end,
    };
    // The list starts with its version; how the rest is written depends on it.
    let version = f.number(1)?;
    if version > 2 {
        return None;
    }
    f.number(3)?;
    // The header says how many bytes each kind of number takes in this file.
    let sizes = f.number(2)?;
    let size = |shift: u32| -> Option<usize> {
        let n = usize::try_from((sizes >> shift) & 0xF).ok()?;
        matches!(n, 0 | 4 | 8).then_some(n)
    };
    let (offset_size, length_size, base_size) = (size(12)?, size(8)?, size(4)?);
    let index_size = if version == 0 { 0 } else { size(0)? };
    let items = f.number(if version < 2 { 2 } else { 4 })?;
    let mut found = Vec::new();
    for _ in 0..items {
        // Each item has a start of its own, and any number of pieces counted from there.
        let item = u32::try_from(f.number(if version < 2 { 2 } else { 4 })?).ok()?;
        // From version 1 on, an item says from where its data is counted.
        let method = if version == 0 {
            0
        } else {
            (f.number(2)? & 0xF) as u8
        };
        let elsewhere = f.number(2)? != 0;
        let base = f.number(base_size)?;
        let extents = f.number(2)?;
        // Its pieces, each with a place and a length.
        for _ in 0..extents {
            f.number(index_size)?;
            let offset = base.checked_add(f.number(offset_size)?)?;
            let len = f.number(length_size)?;
            if found.len() >= MOST_ITEMS {
                return None;
            }
            found.push(Piece {
                item,
                method,
                elsewhere,
                offset,
                len,
            });
        }
    }
    Some(found)
}

/// Fills a box's contents with zeros. Its size and its kind stay.
fn zero(out: &mut [u8], b: &IsoBox) {
    out[b.body..b.end].fill(0);
}

/// Returns a HEIC, HEIF or AVIF with its notes filled with zeros where they lie: no size and no
/// offset in the file changes.
fn heif(b: &[u8]) -> Result<Vec<u8>, Unclean> {
    let top = boxes(b, 0, b.len()).ok_or(Unclean::Damaged)?;
    if top.first().map(|x| &x.kind) != Some(b"ftyp") {
        return Err(Unclean::Damaged);
    }
    // A film keeps its dates in other places, which are not handled here.
    if top.iter().any(|x| &x.kind == b"moov") {
        return Err(Unclean::Unknown);
    }
    heif_still(b, &top).ok_or(Unclean::Damaged)
}

/// Returns a still picture with its notes filled with zeros, or `None` if anything about its boxes
/// is not as it should be. `top` are the file's outermost boxes.
fn heif_still(b: &[u8], top: &[IsoBox]) -> Option<Vec<u8>> {
    let mut out = b.to_vec();
    // Finds the one box of a kind; two of them are an error.
    let only = |all: &[IsoBox], kind: &[u8; 4]| -> Option<Option<usize>> {
        let mut found = all.iter().enumerate().filter(|(_, x)| &x.kind == kind);
        let first = found.next().map(|(i, _)| i);
        found.next().is_none().then_some(first)
    };
    // Outside `meta`, only the picture's data and unused room are expected.
    for x in top {
        match &x.kind {
            b"ftyp" | b"meta" | b"mdat" => {}
            // Unused room, and boxes that may hold notes of any kind, are emptied.
            b"free" | b"skip" | b"wide" | b"uuid" | b"udta" => zero(&mut out, x),
            _ => return None,
        }
    }
    // In `meta`, every kind of box is known. Those that hold only notes are emptied.
    let meta = &top[only(top, b"meta")??];
    if be32(b, meta.body)? >> 24 != 0 {
        return None;
    }
    let inside = boxes(b, meta.body.checked_add(4)?, meta.end)?;
    for x in &inside {
        match &x.kind {
            b"hdlr" | b"pitm" | b"iloc" | b"iinf" | b"iref" | b"idat" | b"dinf" | b"grpl"
            | b"ipro" => {}
            b"iprp" => {
                // A description that somebody wrote for an item is a note as well.
                for props in boxes(b, x.body, x.end)? {
                    if &props.kind != b"ipco" {
                        continue;
                    }
                    for prop in boxes(b, props.body, props.end)? {
                        if &prop.kind == b"udes" {
                            zero(&mut out, &prop);
                        }
                    }
                }
            }
            b"free" | b"skip" | b"uuid" | b"udta" => zero(&mut out, x),
            _ => return None,
        }
    }
    // Find out which items are notes, and where their data lies.
    let mut notes = notes(b, &inside[only(&inside, b"iinf")??])?;
    notes.sort_unstable();
    let pieces = pieces(b, &inside[only(&inside, b"iloc")??])?;
    let idat = only(&inside, b"idat")?.map(|i| &inside[i]);
    let len = u64::try_from(b.len()).ok()?;
    // Every note must have a place in the file, or it could not be emptied.
    let mut placed: Vec<u32> = pieces.iter().map(|p| p.item).collect();
    placed.sort_unstable();
    if notes.iter().any(|id| placed.binary_search(id).is_err()) {
        return None;
    }

    // Where every piece lies in the file. A piece of a note must be complete, of a known kind and
    // within the file's data.
    let mut places: Vec<(u64, u64, bool)> = Vec::with_capacity(pieces.len());
    for p in &pieces {
        let note = notes.binary_search(&p.item).is_ok();
        let (from, until) = match (p.elsewhere, p.method, idat) {
            (false, 0, _) => (0, len),
            (false, 1, Some(idat)) => (
                u64::try_from(idat.body).ok()?,
                u64::try_from(idat.end).ok()?,
            ),
            // The piece is in another file, or made from other items, so this file holds no bytes
            // of it.
            _ if note => return None,
            _ => continue,
        };
        let start = from.checked_add(p.offset)?;
        // A length of zero means "to the end".
        let end = match p.len {
            0 if note => return None,
            0 => until,
            n => start.checked_add(n)?,
        };
        if start > end || end > until {
            return None;
        }
        if note && p.method == 0 {
            let within =
                |x: &IsoBox| &x.kind == b"mdat" && x.body as u64 <= start && end <= x.end as u64;
            if !top.iter().any(within) {
                return None;
            }
        }
        if start < end {
            places.push((start, end, note));
        }
    }
    // A note that shares bytes with anything that is not a note cannot be emptied.
    places.sort_unstable();
    // Sorted by their start, two pieces overlap if one starts before an earlier one ends.
    let (mut notes_end, mut others_end) = (0u64, 0u64);
    // Everything has been checked; empty the notes.
    for &(start, end, note) in &places {
        if note {
            if start < others_end {
                return None;
            }
            notes_end = notes_end.max(end);
        } else {
            if start < notes_end {
                return None;
            }
            others_end = others_end.max(end);
        }
    }
    for &(start, end, note) in &places {
        if note {
            out[usize::try_from(start).ok()?..usize::try_from(end).ok()?].fill(0);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    // The fixtures in tests/pictures/ were made on 2026-12-21 (macOS 27.3, sips-316, ExifTool
    // 13.55, libjpeg-turbo 3.2.0's jpegtran, cwebp 1.6.0) with exactly these commands:
    //
    //   python3 -I -c '
    //   import zlib,struct
    //   w,h=32,24
    //   raw=b"".join(b"\0"+bytes(v for x in range(w) for v in (x*8, y*10, (x*y)%256)) for y in range(h))
    //   def ch(t,d): return struct.pack(">I",len(d))+t+d+struct.pack(">I",zlib.crc32(t+d))
    //   open("base.png","wb").write(b"\x89PNG\r\n\x1a\n"+ch(b"IHDR",struct.pack(">IIBBBBB",w,h,8,2,0,0,0))+ch(b"IDAT",zlib.compress(raw,9))+ch(b"IEND",b""))
    //   '
    //   sips -s format jpeg -s formatOptions 80 base.png --out plain.jpg
    //   sips -z 6 8 -s format jpeg plain.jpg --out thumb.jpg
    //   cp plain.jpg meta.jpg
    //   exiftool -overwrite_original -GPSLatitude=48.137154 -GPSLatitudeRef=N \
    //     -GPSLongitude=11.576124 -GPSLongitudeRef=E "-DateTimeOriginal=2019:07:04 11:22:33" \
    //     -Make=DefoOptics -Model=SealdCam-X1 -SerialNumber=SN-PLANTED-4242 -Orientation#=6 \
    //     -Comment=planted-comment-7731 -XMP-dc:Description=planted-xmp-5521 \
    //     -IPTC:Keywords=planted-iptc-9917 "-ThumbnailImage<=thumb.jpg" meta.jpg
    //   jpegtran -progressive -copy all -outfile progressive.jpg meta.jpg
    //   (cat meta.jpg; printf 'planted-trailer-3308 after the end') > trailing.jpg
    //   cp base.png meta.png
    //   exiftool -overwrite_original -GPSLatitude=48.137154 -GPSLatitudeRef=N \
    //     -GPSLongitude=11.576124 -GPSLongitudeRef=E "-DateTimeOriginal=2019:07:04 11:22:33" \
    //     -Make=DefoOptics -Model=SealdCam-X1 -Orientation#=6 -PNG:Comment=planted-comment-7731 \
    //     "-PNG:ModifyDate=2019:07:04 11:22:33" -XMP-dc:Description=planted-xmp-5521 meta.png
    //   cwebp -quiet -q 80 base.png -o meta.webp
    //   exiftool -overwrite_original -GPSLatitude=48.137154 -GPSLatitudeRef=N \
    //     -GPSLongitude=11.576124 -GPSLongitudeRef=E "-DateTimeOriginal=2019:07:04 11:22:33" \
    //     -Make=DefoOptics -Model=SealdCam-X1 -Orientation#=6 \
    //     -XMP-dc:Description=planted-xmp-5521 meta.webp
    //   cwebp -quiet -lossless base.png -o simple.webp
    //   sips -s format heic meta.jpg --out meta.heic
    //
    // (sips carried the JPEG's Exif and its place into the HEIC, and wrote the IPTC keyword and
    // the date into an XMP item of its own.)
    use super::*;
    use sha2::{Digest, Sha256};

    const META_JPG: &[u8] = include_bytes!("../tests/pictures/meta.jpg");
    const PROGRESSIVE_JPG: &[u8] = include_bytes!("../tests/pictures/progressive.jpg");
    const TRAILING_JPG: &[u8] = include_bytes!("../tests/pictures/trailing.jpg");
    const META_PNG: &[u8] = include_bytes!("../tests/pictures/meta.png");
    const META_WEBP: &[u8] = include_bytes!("../tests/pictures/meta.webp");
    const SIMPLE_WEBP: &[u8] = include_bytes!("../tests/pictures/simple.webp");
    const META_HEIC: &[u8] = include_bytes!("../tests/pictures/meta.heic");

    const FIXTURES: [(&str, &[u8]); 7] = [
        ("meta.jpg", META_JPG),
        ("progressive.jpg", PROGRESSIVE_JPG),
        ("trailing.jpg", TRAILING_JPG),
        ("meta.png", META_PNG),
        ("meta.webp", META_WEBP),
        ("simple.webp", SIMPLE_WEBP),
        ("meta.heic", META_HEIC),
    ];

    const MAKER: &[u8] = b"DefoOptics";
    const MODEL: &[u8] = b"SealdCam-X1";
    /// The place as Exif holds it: 48° 8' 13.7544" and 11° 34' 34.0464" as rationals.
    const LATITUDE: &[u8] = &[0, 0, 0, 48, 0, 0, 0, 1, 0, 0, 0, 8, 0, 0, 0, 1];
    const LONGITUDE: &[u8] = &[0, 0, 0, 11, 0, 0, 0, 1, 0, 0, 0, 34, 0, 0, 0, 1];
    /// How a small JPEG starts: the copy of the picture that the Exif of the fixtures holds.
    const SMALL_COPY: &[u8] = &[
        0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, b'J', b'F', b'I', b'F', 0, 1, 1, 0, 0, 0x48,
    ];

    /// What was planted in the fixtures: none of it may be in a cleaned picture.
    const PLANTED: [&[u8]; 16] = [
        MAKER,
        MODEL,
        b"SN-PLANTED-4242",
        b"2019:07:04",
        b"2019-07-04",
        b"11:22:33",
        b"planted-",
        b"xmpmeta",
        b"rdf:RDF",
        b"http://ns.adobe.com",
        b"Photoshop",
        b"8BIM",
        b"GPS",
        LATITUDE,
        LONGITUDE,
        SMALL_COPY,
    ];

    fn has(hay: &[u8], needle: &[u8]) -> bool {
        hay.windows(needle.len()).any(|w| w == needle)
    }

    fn sha256(bytes: &[u8]) -> String {
        crate::hex(&Sha256::digest(bytes))
    }

    /// Checks the fixtures themselves, so that the tests below prove something.
    #[test]
    fn the_fixtures_carry_what_was_planted() {
        // The fixtures must hold what was planted, or the check below would pass on anything.
        for (name, bytes) in FIXTURES {
            if name == "simple.webp" {
                continue;
            }
            for planted in [MAKER, MODEL] {
                assert!(has(bytes, planted), "{name}");
            }
            assert!(has(bytes, b"2019:07:04 11:22:33"), "{name}");
            assert!(has(bytes, LATITUDE) && has(bytes, LONGITUDE), "{name}");
        }
        assert!(has(META_JPG, b"planted-comment-7731"));
        assert!(has(META_JPG, b"planted-xmp-5521"));
        assert!(has(META_JPG, b"planted-iptc-9917"));
        assert!(has(&META_JPG[4..], SMALL_COPY));
        assert!(has(TRAILING_JPG, b"planted-trailer-3308"));
        assert!(has(META_PNG, b"planted-comment-7731"));
        assert!(has(META_PNG, b"planted-xmp-5521"));
        assert!(has(META_WEBP, b"planted-xmp-5521"));
        assert!(has(META_HEIC, b"planted-iptc-9917"));
    }

    #[test]
    fn nothing_planted_is_left() {
        for (name, bytes) in FIXTURES {
            let cleaned = clean(bytes).unwrap_or_else(|e| panic!("{name}: {e:?}"));
            for planted in PLANTED {
                // The last pattern is how any JPEG starts, so the search begins after the picture's
                // own start.
                assert!(
                    !has(&cleaned[4..], planted),
                    "{name} still holds {:?}",
                    String::from_utf8_lossy(planted)
                );
            }
            assert_eq!(format(&cleaned), format(bytes), "{name}");
            assert!(cleaned.len() <= bytes.len(), "{name}");
        }
    }

    #[test]
    fn cleaning_twice_is_cleaning_once() {
        for (name, bytes) in FIXTURES {
            let once = clean(bytes).unwrap();
            assert_eq!(clean(&once).unwrap(), once, "{name}");
        }
    }

    /// Returns a JPEG's segments before its first scan: (marker, payload).
    fn segments(jpeg: &[u8]) -> Vec<(u8, &[u8])> {
        let mut found = Vec::new();
        let mut pos = 2;
        loop {
            assert_eq!(jpeg[pos], 0xFF);
            let marker = jpeg[pos + 1];
            let len = usize::from(u16::from_be_bytes([jpeg[pos + 2], jpeg[pos + 3]]));
            found.push((marker, &jpeg[pos + 4..pos + 2 + len]));
            if marker == 0xDA {
                return found;
            }
            pos += 2 + len;
        }
    }

    #[test]
    fn a_jpeg_keeps_which_way_up_and_nothing_else_of_its_exif() {
        for bytes in [META_JPG, PROGRESSIVE_JPG, TRAILING_JPG] {
            let cleaned = clean(bytes).unwrap();
            let segments = segments(&cleaned);
            // The cleaned file has its JFIF header, the new Exif, and then only what the picture is
            // drawn from.
            assert_eq!(segments[0].0, 0xE0);
            assert_eq!(segments[0].1, b"JFIF\0\x01\x01\0\0\x48\0\x48\0\0");
            assert_eq!(segments[1].0, 0xE1);
            assert_eq!(
                segments[1].1,
                b"Exif\0\0MM\0\x2A\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0"
            );
            assert_eq!(orientation(&segments[1].1[6..]), Some(6));
            for (marker, _) in &segments[2..] {
                assert!(
                    matches!(marker, 0xDB | 0xC0 | 0xC2 | 0xC4 | 0xDD | 0xDA),
                    "{marker:02x}"
                );
            }
            assert!(cleaned.ends_with(&[0xFF, 0xD9]));
        }
        // Bytes after the picture's end make no difference.
        assert_eq!(clean(TRAILING_JPG).unwrap(), clean(META_JPG).unwrap());
    }

    #[test]
    fn a_jpeg_keeps_its_coded_picture_byte_for_byte() {
        for bytes in [META_JPG, PROGRESSIVE_JPG] {
            let cleaned = clean(bytes).unwrap();
            let tables = |jpeg: &[u8]| -> usize {
                // Everything from the first quantisation table to the end.
                jpeg.windows(2).position(|w| w == [0xFF, 0xDB]).unwrap()
            };
            // The equality below also shows that no 0xFF 0xDB comes earlier, in the fixtures' Exif.
            let (a, b) = (&cleaned[tables(&cleaned)..], bytes);
            assert!(b.ends_with(a), "the picture's own segments changed");
        }
    }

    #[test]
    fn upright_or_unreadable_exif_leaves_no_exif() {
        let upright = [
            b'I', b'I', 0x2A, 0, 8, 0, 0, 0, 1, 0, 0x12, 0x01, 3, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0,
            0, 0,
        ];
        assert_eq!(orientation(&upright), None);
        let mut turned = upright;
        turned[18] = 8;
        assert_eq!(orientation(&turned), Some(8));
        turned[18] = 9;
        assert_eq!(orientation(&turned), None);
        assert_eq!(orientation(&exif_of(3)), Some(3));
        assert_eq!(orientation(b"MM\0\x2A\xFF\xFF\xFF\xFF"), None);
        assert_eq!(orientation(b""), None);

        // A JPEG whose Exif says upright comes out with no Exif at all.
        let mut jpeg = clean(META_JPG).unwrap();
        let at = jpeg.windows(2).position(|w| w == [0x01, 0x12]).unwrap();
        jpeg[at + 9] = 1;
        let cleaned = clean(&jpeg).unwrap();
        assert!(!has(&cleaned, b"Exif"));
        assert_eq!(cleaned.len(), jpeg.len() - 36);
    }

    /// Returns a PNG's chunks: (type, data).
    fn chunks(png: &[u8]) -> Vec<(&[u8], &[u8])> {
        let mut found = Vec::new();
        let mut pos = 8;
        while pos < png.len() {
            let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
            found.push((&png[pos + 4..pos + 8], &png[pos + 8..pos + 8 + len]));
            pos += 12 + len;
        }
        found
    }

    #[test]
    fn a_png_keeps_its_picture_and_which_way_up() {
        let before = chunks(META_PNG);
        let kinds: Vec<&[u8]> = before.iter().map(|c| c.0).collect();
        for kind in [&b"tEXt"[..], b"tIME", b"eXIf", b"iTXt"] {
            assert!(kinds.contains(&kind), "{}", String::from_utf8_lossy(kind));
        }
        let cleaned = clean(META_PNG).unwrap();
        let after = chunks(&cleaned);
        let kinds: Vec<&[u8]> = after.iter().map(|c| c.0).collect();
        assert_eq!(kinds, [&b"IHDR"[..], b"eXIf", b"IDAT", b"IEND"]);
        assert_eq!(after[1].1, exif_of(6));
        let picture = |all: &[(&[u8], &[u8])]| -> Vec<Vec<u8>> {
            all.iter()
                .filter(|c| c.0 == b"IHDR" || c.0 == b"IDAT")
                .map(|c| c.1.to_vec())
                .collect()
        };
        assert_eq!(picture(&after), picture(&before));
        // The expected value is what Python gives: zlib.crc32(b"IEND") == 0xAE426082.
        assert_eq!(crc(b"IEND"), 0xAE42_6082);
        assert_eq!(crc(b"123456789"), 0xCBF4_3926);

        // Bytes after the end are left out.
        let mut longer = META_PNG.to_vec();
        longer.extend_from_slice(b"planted-trailer-3308");
        assert_eq!(clean(&longer).unwrap(), cleaned);
    }

    #[test]
    fn a_png_chunk_it_cannot_be_drawn_without_is_not_guessed_at() {
        let mut png = PNG.to_vec();
        let all = chunks(META_PNG);
        let mut put = |kind: &[u8], data: &[u8]| {
            let mut chunk = u32::try_from(data.len()).unwrap().to_be_bytes().to_vec();
            chunk.extend_from_slice(kind);
            chunk.extend_from_slice(data);
            let sum = crc(&chunk[4..]);
            chunk.extend_from_slice(&sum.to_be_bytes());
            png.extend_from_slice(&chunk);
        };
        put(b"IHDR", all[0].1);
        put(b"NEWc", b"what is this");
        for (kind, data) in &all[1..] {
            put(kind, data);
        }
        assert_eq!(clean(&png), Err(Unclean::Damaged));
    }

    /// Returns a WebP's chunks: (name, data).
    fn riff(webp: &[u8]) -> Vec<(&[u8], &[u8])> {
        let mut found = Vec::new();
        let mut pos = 12;
        while pos < webp.len() {
            let len = u32::from_le_bytes(webp[pos + 4..pos + 8].try_into().unwrap()) as usize;
            found.push((&webp[pos..pos + 4], &webp[pos + 8..pos + 8 + len]));
            pos += 8 + len + (len & 1);
        }
        found
    }

    #[test]
    fn a_webp_keeps_its_picture_and_which_way_up() {
        let before = riff(META_WEBP);
        let names: Vec<&[u8]> = before.iter().map(|c| c.0).collect();
        assert_eq!(names, [&b"VP8X"[..], b"VP8 ", b"EXIF", b"XMP "]);
        assert_eq!(before[0].1[0], 0x0C);

        let cleaned = clean(META_WEBP).unwrap();
        let after = riff(&cleaned);
        let names: Vec<&[u8]> = after.iter().map(|c| c.0).collect();
        assert_eq!(names, [&b"VP8X"[..], b"VP8 ", b"EXIF"]);
        // The header still announces Exif but no XMP, and the size of the canvas is as it was.
        assert_eq!(after[0].1[0], 0x08);
        assert_eq!(after[0].1[1..], before[0].1[1..]);
        assert_eq!(after[1].1, before[1].1);
        assert_eq!(after[2].1, exif_of(6));
        let size = u32::from_le_bytes(cleaned[4..8].try_into().unwrap()) as usize;
        assert_eq!(size + 8, cleaned.len());
        assert_eq!(cleaned.len() % 2, 0);

        // A simple WebP comes out unchanged. Bytes after its end are left out, and its size is
        // corrected.
        assert_eq!(clean(SIMPLE_WEBP).unwrap(), SIMPLE_WEBP);
        let mut longer = SIMPLE_WEBP.to_vec();
        longer.extend_from_slice(b"planted-trailer-3308");
        assert_eq!(clean(&longer).unwrap(), SIMPLE_WEBP);
        let mut inside = SIMPLE_WEBP.to_vec();
        riff_put(&mut inside, b"XMP ", b"planted-xmp-5521").unwrap();
        let size = u32::try_from(inside.len() - 8).unwrap();
        inside[4..8].copy_from_slice(&size.to_le_bytes());
        assert_eq!(clean(&inside).unwrap(), SIMPLE_WEBP);
    }

    #[test]
    fn an_animated_webp_loses_the_notes_inside_its_frames() {
        // An animated WebP, built by hand around the picture of the lossless fixture.
        let picture = riff(SIMPLE_WEBP)[0].1;
        let mut frame = vec![0u8; 16];
        riff_put(&mut frame, b"VP8L", picture).unwrap();
        let clean_frame = frame.clone();
        riff_put(&mut frame, b"XMP ", b"planted-xmp-5521").unwrap();
        let build = |frame: &[u8], notes: bool| {
            let mut webp = b"RIFF\0\0\0\0WEBP".to_vec();
            let flags = if notes { 0x02 | 0x04 } else { 0x02 };
            riff_put(&mut webp, b"VP8X", &[flags, 0, 0, 0, 31, 0, 0, 23, 0, 0]).unwrap();
            riff_put(&mut webp, b"ANIM", &[0; 6]).unwrap();
            riff_put(&mut webp, b"ANMF", frame).unwrap();
            if notes {
                riff_put(&mut webp, b"XMP ", b"planted-xmp-5521").unwrap();
                riff_put(&mut webp, b"what", b"planted-unknown").unwrap();
            }
            let size = u32::try_from(webp.len() - 8).unwrap();
            webp[4..8].copy_from_slice(&size.to_le_bytes());
            webp
        };
        assert_eq!(
            clean(&build(&frame, true)).unwrap(),
            build(&clean_frame, false)
        );
        // A frame with no picture in it is not a frame.
        assert_eq!(clean(&build(&[0; 16], false)), Err(Unclean::Damaged));
    }

    #[test]
    fn a_heic_is_as_long_as_it_was_and_differs_only_in_its_notes() {
        let cleaned = clean(META_HEIC).unwrap();
        assert_eq!(cleaned.len(), META_HEIC.len());
        let changed: Vec<usize> = (0..cleaned.len())
            .filter(|&i| cleaned[i] != META_HEIC[i])
            .collect();
        assert!(!changed.is_empty());
        // Every byte that changed is zero now, and lies in the file's data, after `meta`.
        assert!(changed.iter().all(|&i| cleaned[i] == 0));
        let top = boxes(META_HEIC, 0, META_HEIC.len()).unwrap();
        let mdat = top.iter().find(|x| &x.kind == b"mdat").unwrap();
        assert!(changed.iter().all(|&i| mdat.body <= i && i < mdat.end));
        // A HEIC says which way up it is in its `irot` box, which has not changed.
        let irot = META_HEIC.windows(4).position(|w| w == b"irot").unwrap();
        assert_eq!(cleaned[irot..irot + 5], META_HEIC[irot..irot + 5]);
        assert_eq!(cleaned[irot + 4] & 3, 3);
    }

    /// Returns a small ISO file: `ftyp`, `meta` with the given `iinf` entries and `iloc`, then
    /// `mdat`.
    fn iso(brand: &[u8; 4], infes: &[Vec<u8>], iloc: &[u8], mdat: &[u8]) -> Vec<u8> {
        fn boxed(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
            let mut b = u32::try_from(body.len() + 8)
                .unwrap()
                .to_be_bytes()
                .to_vec();
            b.extend_from_slice(kind);
            b.extend_from_slice(body);
            b
        }
        let mut iinf = vec![0, 0, 0, 0];
        iinf.extend_from_slice(&u16::try_from(infes.len()).unwrap().to_be_bytes());
        for infe in infes {
            iinf.extend_from_slice(&boxed(b"infe", infe));
        }
        let mut meta = vec![0, 0, 0, 0];
        meta.extend_from_slice(&boxed(b"hdlr", &[0; 25]));
        meta.extend_from_slice(&boxed(b"iinf", &iinf));
        meta.extend_from_slice(&boxed(b"iloc", iloc));
        let mut ftyp = brand.to_vec();
        ftyp.extend_from_slice(&[0, 0, 0, 0]);
        ftyp.extend_from_slice(b"mif1");
        let mut file = boxed(b"ftyp", &ftyp);
        file.extend_from_slice(&boxed(b"meta", &meta));
        file.extend_from_slice(&boxed(b"mdat", mdat));
        file
    }

    /// Returns an `infe` (version 2): the item's number and kind.
    fn infe(id: u16, kind: &[u8; 4], more: &[u8]) -> Vec<u8> {
        let mut b = vec![2, 0, 0, 0];
        b.extend_from_slice(&id.to_be_bytes());
        b.extend_from_slice(&[0, 0]);
        b.extend_from_slice(kind);
        b.push(0);
        b.extend_from_slice(more);
        b
    }

    /// Returns an `iloc` (version 1, four-byte offsets and lengths): (item, method, offset,
    /// length).
    fn iloc(items: &[(u16, u16, u32, u32)]) -> Vec<u8> {
        let mut b = vec![1, 0, 0, 0, 0x44, 0x00];
        b.extend_from_slice(&u16::try_from(items.len()).unwrap().to_be_bytes());
        for &(id, method, offset, len) in items {
            b.extend_from_slice(&id.to_be_bytes());
            b.extend_from_slice(&method.to_be_bytes());
            b.extend_from_slice(&[0, 0, 0, 1]);
            b.extend_from_slice(&offset.to_be_bytes());
            b.extend_from_slice(&len.to_be_bytes());
        }
        b
    }

    /// A small AVIF, built box by box, loses its Exif, its XMP and nothing else. Files whose notes
    /// can't be told apart or found are refused.
    #[test]
    fn a_heif_built_by_hand_loses_exactly_its_notes() {
        let infes = [
            infe(1, b"av01", b""),
            infe(2, b"Exif", b""),
            infe(3, b"mime", b"application/rdf+xml\0"),
            infe(4, b"mime", b"image/jpeg\0"),
        ];
        let data = b"PICTUREpicture--EXIFexif--XMPxmp--JPEGjpeg";
        // Offsets are counted from the file's start: find where `mdat` holds its data.
        let probe = iso(b"avif", &infes, &iloc(&[(1, 0, 0, 0); 4]), data);
        let base = u32::try_from(probe.len() - data.len()).unwrap();
        let at = |text: &[u8]| {
            base + u32::try_from(data.windows(text.len()).position(|w| w == text).unwrap()).unwrap()
        };
        let places = [
            (1, 0, at(b"PICTURE"), 14),
            (2, 0, at(b"EXIF"), 8),
            (3, 0, at(b"XMP"), 6),
            (4, 0, at(b"JPEG"), 8),
        ];
        let file = iso(b"avif", &infes, &iloc(&places), data);
        assert_eq!(format(&file), Some(Format::Heif));
        let cleaned = clean(&file).unwrap();
        assert_eq!(cleaned.len(), file.len());
        assert!(cleaned.ends_with(b"PICTUREpicture--\0\0\0\0\0\0\0\0--\0\0\0\0\0\0--JPEGjpeg"));
        assert_eq!(cleaned[..base as usize], file[..base as usize]);

        // A note that overlaps the picture, lies outside the file's data, or has no known place.
        let mut over = places;
        over[1] = (2, 0, at(b"picture"), 8);
        assert_eq!(
            clean(&iso(b"avif", &infes, &iloc(&over), data)),
            Err(Unclean::Damaged)
        );
        let mut outside = places;
        outside[1] = (2, 0, 4, 8);
        assert_eq!(
            clean(&iso(b"avif", &infes, &iloc(&outside), data)),
            Err(Unclean::Damaged)
        );
        let mut beyond = places;
        beyond[2] = (3, 0, at(b"JPEG"), 9);
        assert_eq!(
            clean(&iso(b"avif", &infes, &iloc(&beyond), data)),
            Err(Unclean::Damaged)
        );
        let mut made = places;
        made[1] = (2, 2, 0, 8);
        assert_eq!(
            clean(&iso(b"avif", &infes, &iloc(&made), data)),
            Err(Unclean::Damaged)
        );
        let mut no_idat = places;
        no_idat[1] = (2, 1, 0, 8);
        assert_eq!(
            clean(&iso(b"avif", &infes, &iloc(&no_idat), data)),
            Err(Unclean::Damaged)
        );
        assert_eq!(
            clean(&iso(b"avif", &infes, &iloc(&places[..1]), data)),
            Err(Unclean::Damaged)
        );
        // Two items with the same number.
        let twice = [infe(1, b"av01", b""), infe(1, b"Exif", b"")];
        assert_eq!(
            clean(&iso(b"avif", &twice, &iloc(&places[..1]), data)),
            Err(Unclean::Damaged)
        );

        // A box for notes after the data is emptied but keeps its size and name; a film is refused.
        let mut noted = file.clone();
        noted.extend_from_slice(&[0, 0, 0, 20]);
        noted.extend_from_slice(b"udtaplanted-udta");
        let cleaned = clean(&noted).unwrap();
        assert!(cleaned.ends_with(b"\0\0\0\x14udta\0\0\0\0\0\0\0\0\0\0\0\0"));
        let mut film = file.clone();
        film.extend_from_slice(&[0, 0, 0, 8]);
        film.extend_from_slice(b"moov");
        assert_eq!(clean(&film), Err(Unclean::Unknown));
        // A file with no `meta` box at all.
        let bare = &file[..20];
        assert_eq!(format(bare), Some(Format::Heif));
        assert_eq!(clean(bare), Err(Unclean::Damaged));
    }

    #[test]
    fn the_kind_is_told_by_the_first_bytes() {
        assert_eq!(format(META_JPG), Some(Format::Jpeg));
        assert_eq!(format(META_PNG), Some(Format::Png));
        assert_eq!(format(META_WEBP), Some(Format::Webp));
        assert_eq!(format(META_HEIC), Some(Format::Heif));
        assert_eq!(format(&META_HEIC[..12]), Some(Format::Heif));
        // Recognised by one of its compatible brands.
        assert_eq!(
            format(b"\0\0\0\x18ftypXXXX\0\0\0\0isomavif"),
            Some(Format::Heif)
        );
        assert_eq!(format(b"\0\0\0\x14ftypXXXX\0\0\0\0isomavif"), None);
        // A film, a TIFF, a GIF, a text and an empty file are no known pictures.
        assert_eq!(format(b"\0\0\0\x14ftypqt  \0\0\0\0qt  "), None);
        assert_eq!(format(b"\0\0\0\x18ftypisom\0\0\0\0isommp42"), None);
        assert_eq!(format(b"II*\0\x08\0\0\0"), None);
        assert_eq!(format(b"GIF89a"), None);
        assert_eq!(format(b"RIFF\0\0\0\0WAVEfmt "), None);
        assert_eq!(format(b""), None);
        assert_eq!(clean(b"where and when it was taken"), Err(Unclean::Unknown));
        assert_eq!(clean(b"II*\0\x08\0\0\0"), Err(Unclean::Unknown));
        assert_eq!(clean(b""), Err(Unclean::Unknown));
    }

    /// Pictures, RAW files and films may carry a place, whatever the capitals in the ending. Other
    /// files, and names without an ending, may not.
    #[test]
    fn a_name_tells_what_may_carry_a_place() {
        for name in [
            "a.jpg",
            "A.JPG",
            "b.jpeg",
            "c.jpe",
            "d.png",
            "e.webp",
            "f.HEIC",
            "g.heif",
            "h.avif",
            "i.tif",
            "j.tiff",
            "k.gif",
            "l.bmp",
            "m.dng",
            "n.cr2",
            "o.cr3",
            "p.nef",
            "q.arw",
            "r.raf",
            "s.orf",
            "t.rw2",
            "u.mov",
            "v.MP4",
            "w.m4v",
            "x.avi",
            "y.mkv",
            "z.webm",
            "0.3gp",
            "holiday.2019.jpg",
        ] {
            assert!(may_carry(name), "{name}");
        }
        for name in [
            "notes.txt",
            "jpg",
            "a.jpg.txt",
            "",
            ".",
            "a.",
            "table.csv",
            "a.pdf",
        ] {
            assert!(!may_carry(name), "{name}");
        }
    }

    #[test]
    fn a_cut_or_altered_picture_is_damaged() {
        for (name, bytes) in FIXTURES {
            // For the file with bytes after its end, "cut short" means before the picture's real
            // end.
            let end = if name == "trailing.jpg" {
                META_JPG.len()
            } else {
                bytes.len()
            };
            for cut in [end - 1, end / 2, 20] {
                assert_eq!(
                    clean(&bytes[..cut]),
                    Err(Unclean::Damaged),
                    "{name} cut at {cut}"
                );
            }
        }
        // A JPEG segment longer than the file, and a marker that is not one.
        let mut jpeg = META_JPG.to_vec();
        jpeg[4..6].copy_from_slice(&[0xFF, 0xFF]);
        assert_eq!(clean(&jpeg), Err(Unclean::Damaged));
        let mut jpeg = META_JPG.to_vec();
        jpeg[3] = 0x01;
        assert_eq!(clean(&jpeg), Err(Unclean::Damaged));
        assert_eq!(clean(&[0xFF, 0xD8, 0xFF, 0xD9]), Err(Unclean::Damaged));
        // A PNG chunk with a wrong checksum, in the picture and in a note.
        for at in [20, 60, META_PNG.len() - 30] {
            let mut png = META_PNG.to_vec();
            png[at] ^= 0x01;
            assert_eq!(clean(&png), Err(Unclean::Damaged), "byte {at}");
        }
        // A WebP that claims to be longer than it is, or whose header is not a WebP's.
        let mut webp = META_WEBP.to_vec();
        webp[4] = webp[4].wrapping_add(2);
        assert_eq!(clean(&webp), Err(Unclean::Damaged));
        let mut webp = META_WEBP.to_vec();
        webp[16] = 9;
        assert_eq!(clean(&webp), Err(Unclean::Damaged));
        // A HEIC whose list of places has an unknown version, whose items have an unknown version,
        // or that has no `meta` box.
        let mut heic = META_HEIC.to_vec();
        let iloc = heic.windows(4).position(|w| w == b"iloc").unwrap();
        heic[iloc + 4] = 3;
        assert_eq!(clean(&heic), Err(Unclean::Damaged));
        let mut heic = META_HEIC.to_vec();
        let infe = heic.windows(4).position(|w| w == b"infe").unwrap();
        heic[infe + 4] = 1;
        assert_eq!(clean(&heic), Err(Unclean::Damaged));
        let mut heic = META_HEIC.to_vec();
        heic[40..44].copy_from_slice(b"what");
        assert_eq!(clean(&heic), Err(Unclean::Damaged));
    }

    /// Thousands of random changes to every fixture: each result is a refusal or a picture without
    /// the planted notes, never a crash.
    #[test]
    fn altered_bytes_never_panic_and_never_half_clean() {
        // A simple LCG (Knuth's MMIX constants), the same alterations every run.
        let mut state = 0x1508_2026_u64;
        let mut next = move || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 33) as usize
        };
        let (mut cleaned, mut refused) = (0u32, 0u32);
        for round in 0..3000 {
            for (name, bytes) in FIXTURES {
                let mut altered = bytes.to_vec();
                match round % 4 {
                    // Change a few bytes, anywhere or in the first 600, where the structure is.
                    0 | 1 => {
                        for _ in 0..=next() % 3 {
                            let span = if round % 4 == 0 {
                                altered.len()
                            } else {
                                altered.len().min(600)
                            };
                            let at = next() % span;
                            altered[at] = next() as u8;
                        }
                    }
                    // Cut the file short.
                    2 => altered.truncate(next() % altered.len()),
                    // A run of 0xFF or zeros, as long as a length field.
                    _ => {
                        let at = next() % (altered.len() - 4);
                        let fill = if next() % 2 == 0 { 0xFF } else { 0 };
                        altered[at..at + 4].fill(fill);
                    }
                }
                match clean(&altered) {
                    Ok(once) => {
                        cleaned += 1;
                        assert!(once.len() <= altered.len() + 36, "{name} round {round}");
                        assert_eq!(clean(&once).as_ref(), Ok(&once), "{name} round {round}");
                    }
                    Err(_) => refused += 1,
                }
            }
        }
        // Both must happen: a change in the pixels passes, and one in the structure does not.
        assert!(
            cleaned > 1000 && refused > 1000,
            "{cleaned} cleaned, {refused} refused"
        );
    }

    #[test]
    fn too_large_is_said_before_anything_is_read() {
        // 256 MB that is asked for as zeros and never touched, so it takes no memory: `clean`
        // returns as soon as it sees the length.
        let len = usize::try_from(MAX).unwrap() + 1;
        let big = vec![0u8; len];
        assert_eq!(clean(&big), Err(Unclean::TooLarge));
        assert_eq!(clean(&big[..len - 1]), Err(Unclean::Unknown));
    }

    /// Writes each cleaned fixture to `$PICTURES_OUT`, for the independent checks below:
    /// `PICTURES_OUT=/tmp/out cargo test -p sealedoff-engine pictures -- --ignored --nocapture`
    /// With `$PICTURES_IN`, every file of that folder instead (other pictures, by hand).
    #[test]
    #[ignore = "writes files, for the checks by hand below"]
    fn write_the_cleaned_fixtures() {
        let dir = std::env::var("PICTURES_OUT").expect("PICTURES_OUT");
        let Ok(from) = std::env::var("PICTURES_IN") else {
            for (name, bytes) in FIXTURES {
                std::fs::write(format!("{dir}/{name}"), clean(bytes).unwrap()).unwrap();
            }
            return;
        };
        for entry in std::fs::read_dir(from).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let bytes = std::fs::read(&path).unwrap();
            match clean(&bytes) {
                Ok(cleaned) => {
                    println!("{name}: {} -> {} bytes", bytes.len(), cleaned.len());
                    std::fs::write(format!("{dir}/{name}"), cleaned).unwrap();
                }
                Err(why) => println!("{name}: {why:?}"),
            }
        }
    }

    // Known answers from independent tools, 2026-12-21, on the files the test above wrote.
    //
    // What is left, by ExifTool 13.55: `exiftool -a -G1 -s <file>` (its own [ExifTool] and
    // [System] lines, which are about the tool and the file on disk, left out):
    //
    //   meta.jpg, trailing.jpg, progressive.jpg:
    //     [File] FileType, FileTypeExtension, MIMEType, ExifByteOrder, ImageWidth, ImageHeight,
    //       EncodingProcess (Baseline DCT / Progressive DCT), BitsPerSample, ColorComponents,
    //       YCbCrSubSampling
    //     [JFIF] JFIFVersion, ResolutionUnit, XResolution, YResolution
    //     [IFD0] Orientation: Rotate 90 CW
    //     [Composite] ImageSize, Megapixels
    //   meta.png:
    //     [File] FileType, FileTypeExtension, MIMEType, ExifByteOrder
    //     [PNG] ImageWidth, ImageHeight, BitDepth, ColorType, Compression, Filter, Interlace
    //     [IFD0] Orientation: Rotate 90 CW
    //     [Composite] ImageSize, Megapixels
    //   meta.webp:
    //     [File] FileType (Extended WEBP), FileTypeExtension, MIMEType, ExifByteOrder
    //     [RIFF] WebP_Flags: EXIF; ImageWidth, ImageHeight, VP8Version, HorizontalScale,
    //       VerticalScale
    //     [IFD0] Orientation: Rotate 90 CW
    //     [Composite] ImageSize, Megapixels
    //   simple.webp:
    //     [File] FileType (WEBP (lossless)), FileTypeExtension, MIMEType
    //     [RIFF] ImageWidth, ImageHeight, AlphaIsUsed
    //     [Composite] ImageSize, Megapixels
    //   meta.heic:
    //     [File] FileType, FileTypeExtension, MIMEType, ImageWidth, ImageHeight
    //     [QuickTime] MajorBrand, MinorVersion, CompatibleBrands, HandlerType, ColorProfiles,
    //       ColorPrimaries, TransferCharacteristics, MatrixCoefficients, VideoFullRangeFlag,
    //       MaxContentLightLevel, MaxPicAverageLightLevel, ImageSpatialExtent,
    //       Rotation: Rotate 90 CW, ImagePixelDepth, and the HEVC configuration (from
    //       HEVCConfigurationVersion to TemporalIDNested), MediaDataSize, MediaDataOffset
    //     [Meta] PrimaryItemReference
    //     [Composite] ImageSize, Megapixels
    //
    // No [GPS], [ExifIFD], [IFD1], [IPTC], [Photoshop] or [XMP-*] line, no Make, Model, Comment
    // or date in any of them. `exiftool -validate -warning` says "Invalid XMP" of the HEIC (its
    // XMP item is zeros now) and misses YCbCrPositioning in the JPEGs' one-entry Exif.
    //
    // The pixels, each fixture against its cleaned file: `sips -s format bmp <file> --out
    // <file>.bmp` (sips-316) gave the same 2358 bytes for both, turned to 24 x 32 where the
    // fixture is turned (all but simple.webp); so did `djpeg -bmp` for the JPEGs, `dwebp -ppm`
    // for the WebPs and `magick <file> rgb:-` for the PNG and the HEIC.
    const KNOWN: [(&str, &str); 7] = [
        (
            "meta.jpg",
            "ad03d6f65766e5fc27fafef2e2abf25f61df010fdb27cd713a5e38e2b7c450ca",
        ),
        (
            "progressive.jpg",
            "d6e18dd155e4e9350a52811f9201073d0c7c68606b8f1b72a4ad625fda66eae9",
        ),
        (
            "trailing.jpg",
            "ad03d6f65766e5fc27fafef2e2abf25f61df010fdb27cd713a5e38e2b7c450ca",
        ),
        (
            "meta.png",
            "9ca93ffa3b1db006821ae6c8056ae824febd4850a881b2cffdfe5181db1d0095",
        ),
        (
            "meta.webp",
            "b533beb41f37e544749b256bd1e7d4693205c6574a83f627cb631ddc9bc93908",
        ),
        (
            "simple.webp",
            "c6b4cfc023c09c21dbf90f276121be1bc859b356a96dd287a50ea9b61a9e1f7c",
        ),
        (
            "meta.heic",
            "fd79a589ef65d84962cd99bf7280d7f18084852d8c266308a1aab34baa890ce3",
        ),
    ];

    #[test]
    fn the_cleaned_fixtures_are_the_ones_the_tools_saw() {
        for ((name, bytes), (known, hash)) in FIXTURES.into_iter().zip(KNOWN) {
            assert_eq!(name, known);
            assert_eq!(sha256(&clean(bytes).unwrap()), hash, "{name}");
        }
    }
}
