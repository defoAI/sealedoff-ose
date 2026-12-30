// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Reads the files in a gzipped tar archive, up to a fixed size.
//!
//! Where it fits:
//! - `apps.rs` reads the repository's index with it, and `icons.rs` the archives of app icons.

use std::io::{Error, Read, Result};

/// How much of an archive is read, counted unpacked. A larger one is cut off there, which ends in
/// an error unless the cut falls between two files. Real ones are far smaller: Alpine's largest is
/// a few MB when packed.
const MOST: u64 = 256 << 20;

/// Calls `take` with the name and the contents of each plain file in `gz`, until `take` returns
/// false.
///
/// Several archives back to back, which is how apk signs them, are read as one. Fails when the
/// archive is damaged or cut short.
pub fn read(gz: impl Read, mut take: impl FnMut(&str, &[u8]) -> bool) -> Result<()> {
    let mut tar = Vec::new();
    flate2::read::MultiGzDecoder::new(gz)
        .take(MOST)
        .read_to_end(&mut tar)?;
    let mut at = 0;
    while at + 512 <= tar.len() {
        let header = &tar[at..at + 512];
        if header.iter().all(|b| *b == 0) {
            // An empty block ends an archive. The next archive may follow it.
            at += 512;
            continue;
        }
        let name_end = header[..100].iter().position(|b| *b == 0).unwrap_or(100);
        let name = String::from_utf8_lossy(&header[..name_end]);
        let size = String::from_utf8_lossy(&header[124..136]);
        let size = usize::from_str_radix(size.trim_matches(['\0', ' ']), 8)
            .map_err(|_| Error::other("bad tar size"))?;
        let body = at + 512;
        let end = body
            .checked_add(size)
            .filter(|end| *end <= tar.len())
            .ok_or_else(|| Error::other("truncated tar"))?;
        // The type '0' or NUL is a regular file.
        if matches!(header[156], b'0' | 0) && !take(&name, &tar[body..end]) {
            return Ok(());
        }
        at = body + size.div_ceil(512) * 512;
    }
    Ok(())
}
