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
  sealedoff-image verify <public-key-file> <manifest.json>      with the files beside it";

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
