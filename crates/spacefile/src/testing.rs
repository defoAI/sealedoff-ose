// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Helpers with which the tests and the bad Space files are made.
//!
//! Where it fits:
//! - Used by the tests in this crate and by `breaks.rs`. They write packed streams by hand, so that
//!   they can also write wrong ones.

use flate2::write::DeflateEncoder;
use std::io::Write;

/// A source of numbers that look random and are the same in every run (xorshift).
pub(crate) struct Noise(pub u64);

impl Noise {
    /// Returns the next number.
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// Deflates `stream` as in a packed part.
pub(crate) fn deflated(stream: &[u8]) -> Vec<u8> {
    let mut e = DeflateEncoder::new(Vec::new(), flate2::Compression::new(6));
    e.write_all(stream).expect("memory");
    e.finish().expect("memory")
}

/// Makes one packed entry, valid or not. `data` is `None` for a folder.
pub(crate) fn entry(what: u8, mode: u16, path: &[u8], data: Option<&[u8]>) -> Vec<u8> {
    let mut v = vec![what];
    v.extend_from_slice(&mode.to_le_bytes());
    v.extend_from_slice(&0i64.to_le_bytes());
    v.extend_from_slice(&(path.len() as u16).to_le_bytes());
    v.extend_from_slice(path);
    if let Some(d) = data {
        v.extend_from_slice(&(d.len() as u64).to_le_bytes());
        v.extend_from_slice(d);
    }
    v
}

/// Puts entries together to a whole stream, with its beginning and its end.
pub(crate) fn stream(entries: &[Vec<u8>]) -> Vec<u8> {
    let mut s = b"SOFA1\n".to_vec();
    for e in entries {
        s.extend_from_slice(e);
    }
    s.push(0);
    s
}

/// Changes `signature` into its second form, S + L, where L is the order of the curve's group. A
/// lax check accepts it, but a strict one does not.
pub(crate) fn second_form(signature: &mut [u8; 64]) {
    /// The order of the group, little-endian.
    const L: [u8; 32] = [
        0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9, 0xde,
        0x14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10,
    ];
    let mut carry = 0u16;
    for (s, l) in signature[32..].iter_mut().zip(L) {
        let sum = *s as u16 + l as u16 + carry;
        *s = sum as u8;
        carry = sum >> 8;
    }
}
