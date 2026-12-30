// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Locks a Space file with a password: makes a key from the password, and seals everything after
//! the head.
//!
//! A locked file can be copied and attacked anywhere, so trying a password must be expensive. The
//! password is stretched with Argon2id, at one of a few named costs. The lowest is what a Space's
//! own password has too.
//!
//! How it works:
//! 1. [`Keys::derive`] stretches the password with the file's salt. HKDF-SHA256 makes two values
//!    from the result: a check, and the key of the body.
//! 2. The check is stored in the head. With it a wrong password can be told from a damaged file.
//! 3. [`Sealer`] seals the body with AES-256-GCM in pieces of 64 KiB, and [`Opener`] opens it.
//!
//! Each piece is bound to the head, to its position, and to whether it is the last. So pieces can't
//! be swapped, removed from the end, or taken from another Space file. Each Space file has a new
//! salt, and so a key of its own.
//!
//! Where it fits:
//! - `container.rs` uses it for the body of a locked file. The engine also seals with a
//!   [`Keys::random`] what it stores for a moment while it saves a Space.

use crate::code::{Code, Refusal, Where};
use aes_gcm::aead::{AeadInPlace, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce, Tag};
use hkdf::Hkdf;
use sha2::Sha256;
use std::io::{self, Read, Write};
use unicode_normalization::UnicodeNormalization;
use zeroize::Zeroizing;

/// How many bytes of the body one piece holds.
pub const PIECE: usize = 64 << 10;
/// The size of a piece's authentication tag, in bytes.
const TAG: usize = 16;
/// The size of the salt, in bytes.
pub(crate) const SALT: usize = 16;
/// The size of the check, in bytes.
pub(crate) const CHECK: usize = 32;
/// How much longer a text can become through NFKC, as a factor in bytes of UTF-8: the 3 bytes of
/// the ligature U+FDFA become 33. A buffer of that size never has to move, and moving would leave a
/// copy of the password in memory.
const MOST_GROWTH: usize = 11;

/// How expensive it is to try a password.
///
/// A Space file names one of these costs and never gives numbers of its own, so no file can keep a
/// Mac busy for an hour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cost {
    /// 256 MiB of memory and 4 passes, as for a Space's own password.
    Standard,
    /// 1 GiB of memory and 4 passes.
    Strong,
}

impl Cost {
    /// Returns the cost that this byte in a head stands for, or `None` if there is no such cost.
    pub fn from_byte(b: u8) -> Option<Cost> {
        match b {
            1 => Some(Cost::Standard),
            2 => Some(Cost::Strong),
            _ => None,
        }
    }

    /// Returns the byte that stands for this cost in a head.
    pub fn byte(self) -> u8 {
        match self {
            Cost::Standard => 1,
            Cost::Strong => 2,
        }
    }

    /// Returns the name as a tool prints it.
    pub fn name(self) -> &'static str {
        match self {
            Cost::Standard => "standard",
            Cost::Strong => "strong",
        }
    }

    /// Returns the memory in KiB and the number of passes.
    pub fn numbers(self) -> (u32, u32) {
        match self {
            Cost::Standard => (256 << 10, 4),
            Cost::Strong => (1 << 20, 4),
        }
    }
}

/// Brings a password into one form, so that it does not matter how its characters were composed or
/// which kind of space was typed.
///
/// `sealedoff-keyring` does the same with the master password. The rule is written twice because
/// this crate is under Apache-2.0 and takes nothing from the others; a test in that crate checks
/// that the two agree.
pub fn spelled(typed: &str) -> Zeroizing<String> {
    let mut one = Zeroizing::new(String::with_capacity(typed.len() * MOST_GROWTH));
    one.extend(
        typed
            .chars()
            .map(|c| match c {
                '\u{A0}'
                | '\u{1680}'
                | '\u{2000}'..='\u{200A}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}' => ' ',
                c => c,
            })
            .nfkc(),
    );
    one
}

/// The two values that a password and a salt give: the check for the head, and the key of the body.
///
/// This is public for SealedOff alone; other programs use [`crate::Session`] and [`crate::source`].
///
/// Never seal twice with the same `Keys`. Each [`Sealer`] numbers its pieces from zero, so a second
/// one would use the same nonces again. That reveals what both have sealed, and lets an attacker
/// forge pieces. Whatever is sealed again needs a new salt, or [`Keys::random`].
pub struct Keys {
    pub(crate) check: [u8; CHECK],
    key: Zeroizing<[u8; 32]>,
}

impl Keys {
    /// Stretches `password`. This is slow on purpose. It takes 256 MiB or 1 GiB of memory while it
    /// runs, and a process that can't get that much is ended.
    pub fn derive(password: &str, salt: &[u8; SALT], cost: Cost) -> Keys {
        let (memory, passes) = cost.numbers();
        let params =
            argon2::Params::new(memory, passes, 1, Some(32)).expect("named costs are valid");
        let a = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
        let mut stretched = Zeroizing::new([0u8; 32]);
        a.hash_password_into(spelled(password).as_bytes(), salt, &mut *stretched)
            .expect("32 bytes out, 16 of salt");
        Self::from_stretched(&stretched, salt)
    }

    /// Makes the two values from a password that is already stretched. The tests with known answers
    /// begin here.
    pub(crate) fn from_stretched(stretched: &[u8; 32], salt: &[u8; SALT]) -> Keys {
        let h = Hkdf::<Sha256>::new(Some(salt), stretched);
        let mut check = [0u8; CHECK];
        let mut key = Zeroizing::new([0u8; 32]);
        h.expand(b"SealedOff Space file v1: check", &mut check)
            .expect("32 bytes");
        h.expand(b"SealedOff Space file v1: body", &mut *key)
            .expect("32 bytes");
        Keys { check, key }
    }

    /// Makes a random key that belongs to no password, for what SealedOff stores for a moment on
    /// its way into a Space file.
    pub fn random() -> io::Result<Keys> {
        let mut key = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut *key).map_err(|e| io::Error::other(e.to_string()))?;
        Ok(Keys {
            check: [0; CHECK],
            key,
        })
    }

    fn cipher(&self) -> Aes256Gcm {
        Aes256Gcm::new_from_slice(&*self.key).expect("32 bytes")
    }
}

/// Returns whether two checks are equal. The time it takes does not show where they differ.
pub(crate) fn same(a: &[u8; CHECK], b: &[u8; CHECK]) -> bool {
    a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

/// Returns the nonce of the piece at position `at`.
fn nonce(at: u64) -> [u8; 12] {
    let mut n = [0u8; 12];
    n[..4].copy_from_slice(b"SOSF");
    n[4..].copy_from_slice(&at.to_be_bytes());
    n
}

/// Returns what a piece is bound to: the head, its position, and whether it is the last.
fn bound(head: &[u8], at: u64, last: bool) -> Vec<u8> {
    let mut b = Vec::with_capacity(head.len() + 9);
    b.extend_from_slice(head);
    b.extend_from_slice(&at.to_be_bytes());
    b.push(last as u8);
    b
}

/// A writer that seals what is written to it, piece by piece.
///
/// [`Sealer::finish`] writes the last piece; without it the file counts as cut off. This is public
/// for SealedOff alone. Use only one for each [`Keys`].
pub struct Sealer<W: Write> {
    out: W,
    /// The cipher with the key of the body.
    cipher: Aes256Gcm,
    /// The head of the file, to which every piece is bound.
    head: Vec<u8>,
    /// The position of the next piece.
    at: u64,
    /// The bytes that wait to be sealed.
    piece: Zeroizing<Vec<u8>>,
}

impl<W: Write> Sealer<W> {
    /// Makes a sealer that writes to `out`. `head` is every byte of the file before the body.
    pub fn new(out: W, keys: &Keys, head: &[u8]) -> Self {
        Sealer {
            out,
            cipher: keys.cipher(),
            head: head.to_vec(),
            at: 0,
            piece: Zeroizing::new(Vec::with_capacity(PIECE + TAG)),
        }
    }

    /// Seals the waiting bytes as one piece and writes it.
    fn seal(&mut self, last: bool) -> io::Result<()> {
        let tag = self
            .cipher
            .encrypt_in_place_detached(
                Nonce::from_slice(&nonce(self.at)),
                &bound(&self.head, self.at, last),
                &mut self.piece,
            )
            .map_err(|_| io::Error::other("seal"))?;
        self.out.write_all(&self.piece)?;
        self.out.write_all(&tag)?;
        self.piece.clear();
        self.at += 1;
        Ok(())
    }

    /// Seals the last piece, which may be empty, and returns the writer.
    pub fn finish(mut self) -> io::Result<W> {
        self.seal(true)?;
        self.out.flush()?;
        Ok(self.out)
    }
}

impl<W: Write> Write for Sealer<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut rest = buf;
        while !rest.is_empty() {
            // A full piece is sealed only when more bytes follow, because `finish` has to seal the
            // last one.
            if self.piece.len() == PIECE {
                self.seal(false)?;
            }
            let n = (PIECE - self.piece.len()).min(rest.len());
            self.piece.extend_from_slice(&rest[..n]);
            rest = &rest[n..];
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The reason why a sealed body could not be read, in a form that an `io::Error` can carry.
#[derive(Debug)]
pub(crate) struct Broken(pub Code);

impl std::fmt::Display for Broken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0.as_str())
    }
}

impl std::error::Error for Broken {}

fn broken(code: Code) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, Broken(code))
}

/// Turns an I/O error into the refusal it stands for: a broken seal, a file that was cut off, or
/// otherwise a file that could not be read to its end.
pub(crate) fn refusal_of(e: &io::Error, part: Where) -> Refusal {
    let code = match e.get_ref().and_then(|i| i.downcast_ref::<Broken>()) {
        Some(b) => b.0,
        None if e.kind() == io::ErrorKind::UnexpectedEof => Code::CutOff,
        None => Code::ReaderEnded,
    };
    Refusal::new(code, part, "")
}

/// A reader that opens what a [`Sealer`] sealed. It returns nothing from a piece before the whole
/// piece was checked.
pub struct Opener<R: Read> {
    from: R,
    cipher: Aes256Gcm,
    head: Vec<u8>,
    at: u64,
    /// The piece that is being read, already opened.
    piece: Zeroizing<Vec<u8>>,
    /// How many bytes of it were returned.
    given: usize,
    /// The sealed piece after it, which is read ahead: that is how the last piece is recognised.
    next: Vec<u8>,
    /// Whether the open piece is the last.
    done: bool,
    /// Whether the first piece has been read ahead.
    primed: bool,
}

impl<R: Read> Opener<R> {
    /// Makes a reader for the sealed body in `from`. `head` must be what [`Sealer::new`] was given.
    pub fn new(from: R, keys: &Keys, head: &[u8]) -> Self {
        Opener {
            from,
            cipher: keys.cipher(),
            head: head.to_vec(),
            at: 0,
            piece: Zeroizing::new(Vec::new()),
            given: 0,
            next: Vec::new(),
            done: false,
            primed: false,
        }
    }

    /// Reads one sealed piece. It has fewer bytes only at the end of the file.
    fn read_sealed(&mut self) -> io::Result<Vec<u8>> {
        let mut buf = vec![0u8; PIECE + TAG];
        let mut n = 0;
        while n < buf.len() {
            match self.from.read(&mut buf[n..]) {
                Ok(0) => break,
                Ok(k) => n += k,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        buf.truncate(n);
        Ok(buf)
    }

    /// Opens the next piece and reads the one after it ahead.
    fn open_next(&mut self) -> io::Result<()> {
        if !self.primed {
            self.next = self.read_sealed()?;
            self.primed = true;
        }
        let mut sealed = std::mem::take(&mut self.next);
        self.next = if sealed.len() == PIECE + TAG {
            self.read_sealed()?
        } else {
            Vec::new()
        };
        let last = self.next.is_empty();
        if sealed.len() < TAG {
            // There are too few bytes even for a tag, so the file was cut off.
            return Err(broken(Code::CutOff));
        }
        let tag = sealed.split_off(sealed.len() - TAG);
        let mut piece = Zeroizing::new(sealed);
        self.cipher
            .decrypt_in_place_detached(
                Nonce::from_slice(&nonce(self.at)),
                &bound(&self.head, self.at, last),
                &mut piece,
                Tag::from_slice(&tag),
            )
            // A full piece at the end of the file that does not open as the last one: the file was
            // cut off between two pieces.
            .map_err(|_| {
                broken(if last && piece.len() == PIECE {
                    Code::CutOff
                } else {
                    Code::SealBroken
                })
            })?;
        self.piece = piece;
        self.given = 0;
        self.at += 1;
        self.done = last;
        Ok(())
    }
}

impl<R: Read> Read for Opener<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        while self.given == self.piece.len() {
            if self.done {
                return Ok(0);
            }
            self.open_next()?;
        }
        let n = (self.piece.len() - self.given).min(buf.len());
        buf[..n].copy_from_slice(&self.piece[self.given..self.given + n]);
        self.given += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hex;

    fn keys() -> Keys {
        Keys::from_stretched(&[7; 32], &[9; SALT])
    }

    fn sealed(body: &[u8], head: &[u8]) -> Vec<u8> {
        let mut s = Sealer::new(Vec::new(), &keys(), head);
        s.write_all(body).unwrap();
        s.finish().unwrap()
    }

    fn opened(sealed: &[u8], head: &[u8]) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        Opener::new(sealed, &keys(), head).read_to_end(&mut out)?;
        Ok(out)
    }

    fn code(e: io::Error) -> Code {
        refusal_of(&e, Where::File).code
    }

    #[test]
    fn what_is_sealed_opens_at_every_length() {
        for n in [0, 1, PIECE - 1, PIECE, PIECE + 1, 2 * PIECE, 2 * PIECE + 5] {
            let body: Vec<u8> = (0..n).map(|i| (i * 31 % 251) as u8).collect();
            let s = sealed(&body, b"head");
            assert_eq!(
                s.len(),
                n + TAG * (n / PIECE + 1).max(1) - if n > 0 && n % PIECE == 0 { TAG } else { 0 }
            );
            assert_eq!(opened(&s, b"head").unwrap(), body, "{n}");
        }
    }

    #[test]
    fn a_piece_changed_moved_dropped_or_from_another_file_is_refused() {
        let body: Vec<u8> = (0..3 * PIECE + 100).map(|i| i as u8).collect();
        let s = sealed(&body, b"head");
        let step = PIECE + TAG;
        // A single bit is changed, at different places.
        for at in [0, step - 1, step, 2 * step + 7, s.len() - 1] {
            let mut bad = s.clone();
            bad[at] ^= 1;
            assert_eq!(
                code(opened(&bad, b"head").unwrap_err()),
                Code::SealBroken,
                "{at}"
            );
        }
        // Two pieces are swapped.
        let mut swapped = s.clone();
        let (a, b) = swapped.split_at_mut(step);
        a.swap_with_slice(&mut b[..step]);
        assert_eq!(
            code(opened(&swapped, b"head").unwrap_err()),
            Code::SealBroken
        );
        // Cut off between two pieces: the remaining pieces are whole, but the file is not.
        assert_eq!(code(opened(&s[..step], b"head").unwrap_err()), Code::CutOff);
        assert_eq!(
            code(opened(&s[..3 * step], b"head").unwrap_err()),
            Code::CutOff
        );
        // Cut off inside a piece, and with almost nothing left.
        assert_eq!(
            code(opened(&s[..step + 40], b"head").unwrap_err()),
            Code::SealBroken
        );
        assert_eq!(code(opened(&s[..5], b"head").unwrap_err()), Code::CutOff);
        assert_eq!(code(opened(&[], b"head").unwrap_err()), Code::CutOff);
        // The last piece twice.
        let mut more = s.clone();
        more.extend_from_slice(&s[3 * step..]);
        assert_eq!(code(opened(&more, b"head").unwrap_err()), Code::SealBroken);
        // A different head, as in another Space file sealed under the same key.
        assert_eq!(code(opened(&s, b"haed").unwrap_err()), Code::SealBroken);
    }

    #[test]
    fn nothing_of_a_piece_is_given_before_it_is_checked() {
        let body = vec![5u8; PIECE + 10];
        let mut bad = sealed(&body, b"h");
        let n = bad.len();
        bad[n - 1] ^= 1;
        let mut o = Opener::new(&bad[..], &keys(), b"h");
        let mut first = vec![0u8; PIECE];
        o.read_exact(&mut first).unwrap();
        let mut rest = Vec::new();
        assert!(o.read_to_end(&mut rest).is_err());
        assert!(rest.is_empty());
    }

    #[test]
    fn the_check_and_the_key_are_two_values_and_follow_the_salt() {
        let a = Keys::from_stretched(&[7; 32], &[9; SALT]);
        let b = Keys::from_stretched(&[7; 32], &[8; SALT]);
        let c = Keys::from_stretched(&[6; 32], &[9; SALT]);
        assert_ne!(a.check, *a.key);
        assert_ne!(a.check, b.check);
        assert_ne!(a.check, c.check);
        assert_ne!(*a.key, *b.key);
        assert!(same(&a.check, &keys().check) && !same(&a.check, &b.check));
    }

    /// Known answers from another implementation (version 44 of Python's `cryptography`):
    ///
    /// ```python
    /// from cryptography.hazmat.primitives.kdf.hkdf import HKDF
    /// from cryptography.hazmat.primitives import hashes
    /// from cryptography.hazmat.primitives.ciphers.aead import AESGCM
    /// ikm, salt = bytes(range(32)), bytes(range(100, 116))
    /// hk = lambda info: HKDF(hashes.SHA256(), 32, salt, info).derive(ikm)
    /// check, key = hk(b"SealedOff Space file v1: check"), hk(b"SealedOff Space file v1: body")
    /// head = b"head"; aad = head + (0).to_bytes(8, "big") + b"\x01"
    /// sealed = AESGCM(key).encrypt(b"SOSF" + (0).to_bytes(8, "big"), b"a Space file's body", aad)
    /// print(check.hex(), key.hex(), sealed.hex())
    /// ```
    #[test]
    fn known_answers_from_python_cryptography() {
        let stretched: [u8; 32] = std::array::from_fn(|i| i as u8);
        let salt: [u8; SALT] = std::array::from_fn(|i| 100 + i as u8);
        let k = Keys::from_stretched(&stretched, &salt);
        assert_eq!(hex(&k.check), KAT_CHECK);
        assert_eq!(hex(&*k.key), KAT_KEY);
        let mut s = Sealer::new(Vec::new(), &k, b"head");
        s.write_all(b"a Space file's body").unwrap();
        assert_eq!(hex(&s.finish().unwrap()), KAT_SEALED);
    }

    /// The answers of that program, in hex.
    const KAT_CHECK: &str = include_str!("../tests/kat/check.hex");
    const KAT_KEY: &str = include_str!("../tests/kat/key.hex");
    const KAT_SEALED: &str = include_str!("../tests/kat/sealed.hex");

    /// The result of Argon2id for a password, from Python's `argon2-cffi` (`argon2.low_level`):
    ///
    /// ```python
    /// from argon2.low_level import hash_secret_raw, Type
    /// print(hash_secret_raw(b"correct horse", bytes(range(16)), time_cost=4,
    ///       memory_cost=262144, parallelism=1, hash_len=32, type=Type.ID, version=19).hex())
    /// ```
    #[test]
    fn a_password_is_stretched_as_argon2id_says() {
        let salt: [u8; SALT] = std::array::from_fn(|i| i as u8);
        let k = Keys::derive("correct horse", &salt, Cost::Standard);
        let stretched = hex_to(include_str!("../tests/kat/argon2id.hex"));
        let want = Keys::from_stretched(&stretched, &salt);
        assert_eq!(k.check, want.check);
        // The password stays the same when it is typed with another kind of space or with composed
        // characters.
        let other = Keys::derive("correct\u{00A0}horse", &salt, Cost::Standard);
        assert_eq!(other.check, want.check);
        assert_ne!(
            Keys::derive("correct horsf", &salt, Cost::Standard).check,
            want.check
        );
    }

    fn hex_to(s: &str) -> [u8; 32] {
        let s = s.trim();
        std::array::from_fn(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
    }

    #[test]
    fn costs_are_a_short_named_list_never_below_a_spaces_own_password() {
        for b in 0..=255u8 {
            match Cost::from_byte(b) {
                Some(c) => {
                    assert_eq!(c.byte(), b);
                    let (memory, passes) = c.numbers();
                    assert!(memory >= 256 << 10 && passes >= 4);
                }
                None => assert!(b == 0 || b > 2),
            }
        }
    }
}
