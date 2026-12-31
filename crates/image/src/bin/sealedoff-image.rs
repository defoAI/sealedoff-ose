// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Builds and signs guest images from the command line.
//!
//! Where it fits:
//! - Run by the scripts that build images (`scripts/build-space-image.sh`,
//!   `scripts/build-agent-image.sh`) and by `scripts/guest-tests.sh`.
//! - It only reads its arguments; the work is done in `../lib.rs`.

#![forbid(unsafe_code)]

use sealedoff_image::*;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// The help text, which is printed when the arguments are wrong or missing.
const USAGE: &str = "usage:
  sealedoff-image keygen <secret-key-file> <public-key-file>    never over a key that is there
  sealedoff-image pack <root-dir> <out.cpio>                    the same bytes for the same files
  sealedoff-image sign <secret-key-file> <name> <version> <manifest.json> <file>...
  sealedoff-image verify <public-key-file> <manifest.json>      with the files beside it
  sealedoff-image release-note <secret-key-file> <SealedOff_<version>_aarch64.dmg> <oldest macOS> <days> <out.json> [--new-terms]
  sealedoff-image release-note-verify <public-key-file> <note.json> <SealedOff_<version>_aarch64.dmg>";

/// Returns the version in the name of the disk image `dmg`, and its size and SHA-256.
fn download(dmg: &Path) -> Result<(String, u64, String), ImageError> {
    let entry = Manifest::describe("", "", &[dmg])?.files.remove(0);
    let version = entry
        .name
        .strip_prefix("SealedOff_")
        .and_then(|n| n.strip_suffix("_aarch64.dmg"))
        .ok_or_else(|| ImageError::Damaged("not SealedOff_<version>_aarch64.dmg".into()))?;
    Ok((version.into(), entry.size, entry.sha256))
}

/// Signs the release note for the disk image `dmg`, good for `days` from now.
fn release_note(
    key: &Path,
    dmg: &Path,
    macos: &str,
    days: &str,
    out: &Path,
    terms: bool,
) -> Result<(), ImageError> {
    let days: u64 = days
        .parse()
        .ok()
        .filter(|d| (1..=90).contains(d))
        .ok_or_else(|| ImageError::Damaged("the days are 1 to 90".into()))?;
    let text = zeroize::Zeroizing::new(std::fs::read_to_string(key)?);
    let (version, size, sha256) = download(dmg)?;
    let issued = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let note = release::Note {
        version,
        size,
        sha256,
        macos: macos.into(),
        terms,
        issued,
        ends: issued + days * 24 * 60 * 60,
    };
    std::fs::write(out, release::sign(&note, &parse_signing_key(&text)?)?)?;
    println!("SealedOff {}, good for {days} days", note.version);
    Ok(())
}

/// Checks that a key in `keys` signed the note, and that it is for the disk image `dmg`.
fn release_note_verify(keys: &Path, note: &Path, dmg: &Path) -> Result<(), ImageError> {
    let keys = parse_public_keys(&std::fs::read_to_string(keys)?)?;
    let n = release::read(&std::fs::read(note)?, &keys)?;
    if download(dmg)? != (n.version.clone(), n.size, n.sha256) {
        return Err(ImageError::HashMismatch(dmg.display().to_string()));
    }
    println!("ok: the note is signed and is for SealedOff {}", n.version);
    Ok(())
}

/// Writes the two files of a new key. If either is there already, neither is written or changed.
fn keygen(secret: &Path, public: &Path) -> Result<(), ImageError> {
    let key = generate_key()?;
    let mut file = std::fs::File::create_new(public)?;
    if let Err(e) = save_signing_key(&key, secret) {
        std::fs::remove_file(public)?;
        return Err(e);
    }
    Ok(file.write_all(public_key_text(&key.verifying_key()).as_bytes())?)
}

/// Runs the command that the arguments name. Exits with 2 if there is no such command.
fn main() -> ExitCode {
    let a: Vec<String> = std::env::args().skip(1).collect();
    // Each command checks its number of arguments; a wrong number leads to the help text.
    let r = match a.first().map(String::as_str) {
        Some("keygen") if a.len() == 3 => keygen(Path::new(&a[1]), Path::new(&a[2])),
        Some("pack") if a.len() == 3 => {
            write_initramfs(Path::new(&a[1])).and_then(|b| Ok(std::fs::write(&a[2], b)?))
        }
        Some("sign") if a.len() >= 6 => (|| {
            let text = zeroize::Zeroizing::new(std::fs::read_to_string(&a[1])?);
            let key = parse_signing_key(&text)?;
            let files: Vec<PathBuf> = a[5..].iter().map(PathBuf::from).collect();
            let refs: Vec<&Path> = files.iter().map(|p| p.as_path()).collect();
            let mut m = Manifest::describe(&a[2], &a[3], &refs)?;
            m.sign(&key);
            m.save(Path::new(&a[4]))
        })(),
        Some("verify") if a.len() == 3 => (|| {
            let key = parse_public_key(&std::fs::read_to_string(&a[1])?)?;
            let path = Path::new(&a[2]);
            let m = Manifest::load(path)?;
            m.verify_files(&key, path.parent().unwrap_or(Path::new(".")))?;
            println!("ok: signature and {} file(s) verified", m.files.len());
            Ok(())
        })(),
        Some("release-note") if a.len() == 6 || (a.len() == 7 && a[6] == "--new-terms") => {
            let (key, dmg, out) = (Path::new(&a[1]), Path::new(&a[2]), Path::new(&a[5]));
            release_note(key, dmg, &a[3], &a[4], out, a.len() == 7)
        }
        Some("release-note-verify") if a.len() == 4 => {
            release_note_verify(Path::new(&a[1]), Path::new(&a[2]), Path::new(&a[3]))
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("sealedoff-image: {e}");
            ExitCode::FAILURE
        }
    }
}
