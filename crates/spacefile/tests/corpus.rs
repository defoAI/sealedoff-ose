// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Checks the kept set: Space files of this format, good and bad, whose bytes never change.
//!
//! A later SealedOff must still add every good one, and refuse every bad one with the same code.
//!
//! `tests/corpus/v1/good/` holds each good Space file, and `bad/` each bad one that is small. A
//! large one, such as a locked file of several pieces, is only kept as a hash. `expected.json` says
//! what each must give. `src/breaks.rs` makes the set from its fixture:
//!
//! ```text
//! SEALEDOFF_CORPUS_WRITE=1 cargo test -p sealedoff-spacefile --features breaks --test corpus
//! ```
//!
//! This writes files that are missing, and never changes one that exists.
//!
//! Where it fits:
//! - Run by `scripts/ci.sh`. It tests the whole reader and the unpacker, from `container.rs` to
//!   `archive.rs`.
#![cfg(feature = "breaks")]

use sealedoff_spacefile::archive::{unpack_into, Unpack};
use sealedoff_spacefile::breaks::{self, Stage, PASSWORD};
use sealedoff_spacefile::container::Session;
use sealedoff_spacefile::{open, sha256_hex, Code, PartKind};
use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::PathBuf;

/// A bad Space file larger than this is kept only as a hash.
const KEPT_WHOLE: usize = 16 << 10;

/// What `expected.json` says about one file.
#[derive(serde::Serialize, serde::Deserialize, PartialEq, Eq, Debug, Clone)]
struct Expected {
    /// `ok`, or the code with which the file is refused.
    gives: String,
    /// At which point that is known: `read` (on the Mac) or `unpack` (in a VM).
    at: String,
    /// Whether the test password locks it.
    locked: bool,
    size: usize,
    sha256: String,
}

/// Returns the folder of the kept set of this format.
fn dir(format: u16) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("tests/corpus/v{format}"))
}

/// Unpacks every packed part of a Space file. Returns the code of the first refusal, if there is
/// one.
fn unpacked(bytes: &[u8], password: Option<&str>) -> Result<(), Code> {
    let mut parts: Vec<(PartKind, Vec<u8>)> = Vec::new();
    let session = Session::begin(&mut Cursor::new(bytes), password).map_err(|r| r.code)?;
    let opened = session
        .read(&mut Cursor::new(bytes), |kind, b| {
            match parts.last_mut() {
                Some((k, v)) if *k == kind => v.extend_from_slice(b),
                _ => parts.push((kind, b.to_vec())),
            }
            Ok(())
        })
        .map_err(|r| r.code)?;
    for (kind, part) in parts {
        let into = tempfile::tempdir().unwrap();
        let promised = opened.card.part(kind).unwrap();
        unpack_into(
            &part[..],
            promised,
            into.path(),
            Unpack {
                owner: None,
                over: false,
            },
        )
        .map_err(|r| r.code)?;
    }
    Ok(())
}

/// Returns what a Space file gives now, and at which point, in the words of [`Expected`].
fn gives(bytes: &[u8], locked: bool) -> (String, &'static str) {
    let password = locked.then_some(PASSWORD);
    match open(&mut Cursor::new(bytes), password) {
        Err(r) => (r.code.as_str().into(), "read"),
        Ok(_) => match unpacked(bytes, password) {
            Err(code) => (code.as_str().into(), "unpack"),
            Ok(()) => ("ok".into(), "read"),
        },
    }
}

#[test]
fn the_kept_set_is_what_the_generator_makes_and_gives_what_it_gave() {
    let card = breaks::fixture();
    made_as_kept(1, breaks::good(&card), breaks::all(&card));
    made_as_kept(2, breaks::good_2(&card), breaks::all_2(&card));
}

fn made_as_kept(format: u16, good: Vec<(&str, Vec<u8>, bool)>, all_bad: Vec<breaks::Bad>) {
    let dir = || dir(format);
    let write = std::env::var_os("SEALEDOFF_CORPUS_WRITE").is_some();
    let mut made: Vec<(String, Vec<u8>, Expected)> = Vec::new();
    for (name, bytes, locked) in good {
        let e = Expected {
            gives: "ok".into(),
            at: "read".into(),
            locked,
            size: bytes.len(),
            sha256: sha256_hex(&bytes),
        };
        made.push((format!("good/{name}.sealedoff"), bytes, e));
    }
    for bad in all_bad {
        let e = Expected {
            gives: bad.code.as_str().into(),
            at: match bad.stage {
                Stage::Read => "read",
                Stage::Unpack => "unpack",
            }
            .into(),
            locked: bad.locked,
            size: bad.bytes.len(),
            sha256: sha256_hex(&bad.bytes),
        };
        made.push((format!("bad/{}.sealedoff", bad.name), bad.bytes, e));
    }
    let expected_path = dir().join("expected.json");
    let kept: BTreeMap<String, Expected> = std::fs::read(&expected_path)
        .ok()
        .map(|b| serde_json::from_slice(&b).expect("expected.json"))
        .unwrap_or_default();
    let mut all = kept.clone();
    for (name, bytes, expected) in &made {
        // Compare with what the code gives for these bytes now.
        let (now, at) = gives(bytes, expected.locked);
        assert_eq!(
            (now.as_str(), at),
            (expected.gives.as_str(), expected.at.as_str()),
            "{name}"
        );
        let whole = name.starts_with("good/") || bytes.len() <= KEPT_WHOLE;
        let path = dir().join(name);
        match kept.get(name) {
            Some(was) => {
                assert_eq!(was, expected, "{name}: the generator no longer makes the kept bytes");
                if whole {
                    assert_eq!(&std::fs::read(&path).unwrap_or_default(), bytes, "{name}: the kept file changed");
                }
            }
            None if write => {
                if whole {
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    assert!(!path.exists(), "{name} is there but not in expected.json");
                    std::fs::write(&path, bytes).unwrap();
                }
                all.insert(name.clone(), expected.clone());
            }
            None => panic!("{name} is not in the kept set: run with SEALEDOFF_CORPUS_WRITE=1 and commit what it writes"),
        }
    }
    // The generator still makes everything that is kept.
    for name in kept.keys() {
        assert!(
            made.iter().any(|(n, _, _)| n == name),
            "{name} is kept but no longer made"
        );
    }
    if write && all != kept {
        std::fs::create_dir_all(dir()).unwrap();
        std::fs::write(&expected_path, serde_json::to_vec_pretty(&all).unwrap()).unwrap();
    }
}

/// Reads the files on disk as a later SealedOff would, without the generator.
#[test]
fn every_kept_file_still_gives_what_it_gave() {
    for (format, least) in [(1, 100), (2, 15)] {
        kept_gives(format, least);
    }
}

fn kept_gives(format: u16, least: usize) {
    let dir = || dir(format);
    let bytes = std::fs::read(dir().join("expected.json")).expect("the kept set's expected.json");
    let kept: BTreeMap<String, Expected> = serde_json::from_slice(&bytes).unwrap();
    let mut read = 0;
    for (name, expected) in &kept {
        let Ok(bytes) = std::fs::read(dir().join(name)) else {
            assert!(expected.size > KEPT_WHOLE, "{name} is missing");
            continue;
        };
        assert_eq!(sha256_hex(&bytes), expected.sha256, "{name}");
        let (now, at) = gives(&bytes, expected.locked);
        assert_eq!(
            (now.as_str(), at),
            (expected.gives.as_str(), expected.at.as_str()),
            "{name}"
        );
        read += 1;
    }
    assert!(read >= least, "{read} kept files of format {format} read");
}
