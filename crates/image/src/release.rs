// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Writes, signs and checks the release note: the small file from which SealedOff learns that there
//! is a newer version of itself, and exactly which download that is.
//!
//! The note is signed with a key of its own, which is not in any build and not on any server. So
//! whoever holds the website, the download server or the build can't offer SealedOff anything.
//!
//! How it works:
//! 1. [`sign`] puts the note's text and a signature over exactly that text into one file.
//! 2. [`read`] checks the signature before anything in the text is looked at, and then that each
//!    field has the form it must have.
//! 3. [`Note::offers`] says whether the note is good now: it has not ended, it is not older than one
//!    that was seen before, and its version is higher than the one that runs.
//!
//! Where it fits:
//! - The maintainer signs with `sealedoff-image release-note` (`bin/sealedoff-image.rs`).
//! - The engine reads it in `crates/host/src/newer.rs`, and gets the download in `renew.rs`.

use crate::ImageError;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

/// The most bytes that a note's file may have.
pub const MOST: usize = 4096;
/// The largest download that a note may name.
pub const MOST_DOWNLOAD: u64 = 2 << 30;
/// Stands before the text when it is signed, so that no other signature of the key fits a note.
const MARK: &[u8] = b"SealedOff release note 1\n";
/// The longest that a note may be good for, in seconds: 90 days. So a note that was signed with a
/// stolen key can't keep later news away for ever.
pub const LONGEST: u64 = 90 * 24 * 60 * 60;
/// How far ahead of this Mac's clock a note may have been signed, in seconds.
const CLOCKS_DIFFER: u64 = 24 * 60 * 60;

/// The version of a release: three numbers.
pub type Version = [u32; 3];

/// What a release note says. A field that is not known here is passed over, so that a later note can
/// say more and is still understood by the versions before it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Note {
    /// The version, as three numbers with dots.
    pub version: String,
    /// The size of the disk image in bytes.
    pub size: u64,
    /// The SHA-256 of the disk image, in lower-case hex.
    pub sha256: String,
    /// The oldest macOS that this version runs on, such as "27.0".
    pub macos: String,
    /// Whether the terms changed in a way that the user is asked about again. Such a version is
    /// never installed without the user asking for it.
    pub terms: bool,
    /// When the note was signed, in seconds since 1970. A later note always replaces an earlier one.
    pub issued: u64,
    /// When the note ends. After that it offers nothing.
    pub ends: u64,
}

/// The file: the note's text, and the signature over it in base64.
#[derive(Serialize, Deserialize)]
struct File {
    note: String,
    signature: String,
}

/// Why a note offers nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Not {
    /// This version is the newest one.
    Newer,
    /// The note has ended, was signed in the future, or is older than one seen before. So it is not
    /// known whether there is a newer version.
    Current,
}

/// Reads a version written as three numbers with dots, and nothing else.
pub fn version(text: &str) -> Option<Version> {
    numbers(text)?.try_into().ok()
}

/// Reads numbers of up to four digits with dots between them.
fn numbers(text: &str) -> Option<Vec<u32>> {
    let number = |p: &str| {
        let plain = (1..=4).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_digit());
        plain.then(|| p.parse().ok()).flatten()
    };
    text.split('.').map(number).collect()
}

/// Returns whether macOS `has` is at least `needs`. False if either can't be read.
pub fn macos_is_enough(has: &str, needs: &str) -> bool {
    let three = |t: &str| {
        let mut n = numbers(t).filter(|n| n.len() <= 3)?;
        n.resize(3, 0);
        Some(n)
    };
    matches!((three(has), three(needs)), (Some(h), Some(n)) if h >= n)
}

/// Returns the bytes that the signature is over.
fn signed_bytes(text: &str) -> Vec<u8> {
    [MARK, text.as_bytes()].concat()
}

/// Signs `note`, and returns the bytes of its file. Fails if [`read`] would refuse it.
pub fn sign(note: &Note, key: &SigningKey) -> Result<Vec<u8>, ImageError> {
    let damaged = |e: serde_json::Error| ImageError::Damaged(e.to_string());
    let note = serde_json::to_string(note).map_err(damaged)?;
    let signature = data_encoding::BASE64.encode(&key.sign(&signed_bytes(&note)).to_bytes());
    let mut file = serde_json::to_vec(&File { note, signature }).map_err(damaged)?;
    file.push(b'\n');
    read(&file, &[key.verifying_key()])?;
    Ok(file)
}

/// Reads a note's file. `trusted` are the keys that may have signed it, of which one has to.
///
/// [`ImageError::Damaged`] is a file that is no note at all, such as the page of a hotel's network.
/// [`ImageError::BadSignature`] is one that claims to be a note and is not ours.
pub fn read(file: &[u8], trusted: &[VerifyingKey]) -> Result<Note, ImageError> {
    let damaged = |why: &str| ImageError::Damaged(why.into());
    if file.len() > MOST {
        return Err(damaged("too long for a release note"));
    }
    let file: File =
        serde_json::from_slice(file).map_err(|_| damaged("this is no release note"))?;
    let sig = data_encoding::BASE64
        .decode(file.signature.as_bytes())
        .ok()
        .and_then(|s| Signature::from_slice(&s).ok())
        .ok_or(ImageError::BadSignature)?;
    let bytes = signed_bytes(&file.note);
    if !trusted
        .iter()
        .any(|k| k.verify_strict(&bytes, &sig).is_ok())
    {
        return Err(ImageError::BadSignature);
    }
    let note: Note = serde_json::from_str(&file.note)
        .map_err(|_| damaged("the release note has another form"))?;
    let hash = note.sha256.len() == 64
        && note
            .sha256
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    let fits = version(&note.version).is_some()
        && macos_is_enough(&note.macos, "0")
        && hash
        && (1..=MOST_DOWNLOAD).contains(&note.size)
        && note.issued < note.ends
        && note.ends - note.issued <= LONGEST;
    fits.then_some(note)
        .ok_or_else(|| damaged("the release note says something impossible"))
}

impl Note {
    /// Checks whether the note offers a version higher than `here` at the time `now`. `seen` is when
    /// the newest note that was seen before had been signed.
    pub fn offers(&self, here: Version, seen: u64, now: u64) -> Result<(), Not> {
        if self.issued < seen || self.issued > now + CLOCKS_DIFFER || self.ends <= now {
            return Err(Not::Current);
        }
        match version(&self.version) {
            Some(there) if there > here => Ok(()),
            _ => Err(Not::Newer),
        }
    }

    /// Returns the name of the disk image, which is made from the version alone.
    pub fn file_name(&self) -> String {
        format!("SealedOff_{}_aarch64.dmg", self.version)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u8) -> SigningKey {
        SigningKey::from_bytes(&[n; 32])
    }

    fn note() -> Note {
        Note {
            version: "0.8.1".into(),
            size: 92_013_044,
            sha256: "ab".repeat(32),
            macos: "27.0".into(),
            terms: false,
            issued: 1_000_000,
            ends: 8_000_000,
        }
    }

    #[test]
    fn a_signed_note_is_read_back_and_the_spare_key_counts_too() {
        let file = sign(&note(), &key(1)).unwrap();
        let keys = [key(2).verifying_key(), key(1).verifying_key()];
        assert_eq!(read(&file, &keys).unwrap(), note());
        assert_eq!(note().file_name(), "SealedOff_0.8.1_aarch64.dmg");
    }

    /// Whoever holds the server can send anything but has no key.
    #[test]
    fn a_note_that_is_not_ours_is_refused() {
        let ours = [key(1).verifying_key()];
        let file = sign(&note(), &key(1)).unwrap();
        let bad = |f: &[u8]| matches!(read(f, &ours), Err(ImageError::BadSignature));
        assert!(bad(&sign(&note(), &key(2)).unwrap()), "another key");
        let text = String::from_utf8(file.clone()).unwrap();
        assert!(bad(text.replace("0.8.1", "0.9.1").as_bytes()), "changed");
        assert!(matches!(read(&file, &[]), Err(ImageError::BadSignature)));
        // A signature by the right key over the bare text, without the mark, is for something else.
        let bare = serde_json::to_string(&note()).unwrap();
        let signature = data_encoding::BASE64.encode(&key(1).sign(bare.as_bytes()).to_bytes());
        let file = serde_json::to_vec(&File {
            note: bare,
            signature,
        });
        assert!(bad(&file.unwrap()), "signed for something else");
    }

    #[test]
    fn what_is_no_note_is_told_from_a_false_one() {
        let ours = [key(1).verifying_key()];
        for no in [&b""[..], b"<html>", b"{}", &[b' '; MOST + 1]] {
            assert!(matches!(read(no, &ours), Err(ImageError::Damaged(_))));
        }
    }

    /// Even a note with the right signature may say only what makes sense.
    #[test]
    fn a_note_that_says_something_impossible_can_not_even_be_signed() {
        let with = |f: fn(&mut Note)| {
            let mut n = note();
            f(&mut n);
            sign(&n, &key(1)).is_err()
        };
        assert!(!with(|_| ()));
        assert!(with(|n| n.version = "0.8.1/../x".into()));
        assert!(with(|n| n.version = "0.8".into()));
        assert!(with(|n| n.sha256 = "AB".repeat(32)));
        assert!(with(|n| n.sha256 = "ab".into()));
        assert!(with(|n| n.size = 0));
        assert!(with(|n| n.size = MOST_DOWNLOAD + 1));
        assert!(with(|n| n.macos = "new".into()));
        assert!(with(|n| n.ends = n.issued));
        assert!(with(|n| n.ends = n.issued + LONGEST + 1));
    }

    #[test]
    fn only_forwards_and_never_by_old_news() {
        let n = note();
        assert_eq!(n.offers([0, 8, 0], 0, 2_000_000), Ok(()));
        assert_eq!(n.offers([0, 8, 0], 1_000_000, 2_000_000), Ok(()), "again");
        assert_eq!(n.offers([0, 8, 1], 0, 2_000_000), Err(Not::Newer), "same");
        assert_eq!(n.offers([0, 10, 0], 0, 2_000_000), Err(Not::Newer), "older");
        let old = Err(Not::Current);
        assert_eq!(n.offers([0, 8, 0], 1_000_001, 2_000_000), old, "put back");
        assert_eq!(n.offers([0, 8, 0], 0, 8_000_000), old, "ended");
        assert_eq!(n.offers([0, 8, 0], 0, 900_000), old, "from the future");
    }

    #[test]
    fn versions_are_compared_by_their_numbers() {
        assert!(version("0.10.0") > version("0.9.9"));
        for bad in [
            "",
            "1.2",
            "1.2.3.4",
            "1.2.x",
            "1..3",
            "-1.2.3",
            "1.2.3 ",
            "12345.0.0",
        ] {
            assert_eq!(version(bad), None, "{bad:?}");
        }
        assert!(macos_is_enough("27.3.0", "27.0"));
        assert!(macos_is_enough("28", "27.3"));
        assert!(!macos_is_enough("27.0", "27.1"));
        assert!(!macos_is_enough("", "27.0"));
    }
}
