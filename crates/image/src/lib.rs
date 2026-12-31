// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Builds and signs guest images, so that what a Space boots can be reproduced and is known to be
//! ours.
//!
//! The same files always give the same image, byte for byte. A [`Manifest`] lists the SHA-256 and
//! the size of each boot file and is signed with Ed25519.
//!
//! **An older image is not refused here.** A signature says who made an image, not that it is the
//! newest, and nothing here compares its `image` or `version` with what the caller expects. In the
//! app this is no weakness, since the image and the key both come inside the app's own signed
//! bundle: an old image can only come with an old app.
//!
//! How it works:
//! 1. [`write_initramfs`] packs a directory as a `newc` cpio archive.
//! 2. [`Manifest::describe`] lists the files, and [`Manifest::sign`] signs the list.
//! 3. Before it boots, the engine checks the manifest and its files against a public key that it
//!    has built in.
//!
//! The file beside this one, `release.rs`, is the signed note that tells SealedOff about a newer
//! version of itself.
//!
//! Where it fits:
//! - `bin/sealedoff-image.rs` builds and signs with it.
//! - `crates/engine/src/images.rs` checks images with it; the app and the CLI read the public key
//!   with [`parse_public_key`].

#![forbid(unsafe_code)]

pub mod release;

pub use ed25519_dalek::VerifyingKey;
use ed25519_dalek::{Signature, Signer, SigningKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use zeroize::Zeroizing;

/// Why an image could not be built, or was refused.
#[derive(Debug, thiserror::Error)]
pub enum ImageError {
    #[error("{0}: not what the manifest says (SHA-256 differs)")]
    HashMismatch(String),
    #[error("{0}: listed in the manifest but missing")]
    Missing(String),
    #[error("{0}: too large for an initramfs, whose files are under 4 GiB")]
    TooLarge(PathBuf),
    #[error("{0}: a manifest names a file by a name in UTF-8")]
    Name(PathBuf),
    #[error("the manifest's signature is not from the trusted key")]
    BadSignature,
    #[error("damaged manifest or key: {0}")]
    Damaged(String),
    #[error("no randomness from the OS: {0}")]
    Random(String),
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

// ---- deterministic initramfs ------------------------------------------------------------------

/// Packs `root` into a `newc` cpio archive. Entries are sorted and numbered in order, and owner,
/// group and time are 0, so the same files give the same bytes.
pub fn write_initramfs(root: &Path) -> Result<Vec<u8>, ImageError> {
    let mut entries = Vec::new();
    collect(root, root, &mut entries)?;
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = Vec::new();
    for (ino, (name, path)) in entries.iter().enumerate() {
        let meta = std::fs::symlink_metadata(path)?;
        let ft = meta.file_type();
        let (mode, data) = if ft.is_dir() {
            (0o040755, Vec::new())
        } else if ft.is_symlink() {
            let target = std::fs::read_link(path)?;
            (0o120777, target.into_os_string().into_vec())
        } else {
            use std::os::unix::fs::PermissionsExt;
            let exec = meta.permissions().mode() & 0o111 != 0;
            (if exec { 0o100755 } else { 0o100644 }, std::fs::read(path)?)
        };
        let size = u32::try_from(data.len()).map_err(|_| ImageError::TooLarge(path.clone()))?;
        push_entry(&mut out, ino as u32 + 1, mode, name, size, &data);
    }
    // The format ends with this entry, and is padded to whole blocks of 512 bytes.
    push_entry(&mut out, 0, 0, b"TRAILER!!!", 0, &[]);
    while !out.len().is_multiple_of(512) {
        out.push(0);
    }
    Ok(out)
}

/// Collects everything under `dir`. Each entry has its name in the archive, which is its path under
/// `root`, byte for byte.
fn collect(root: &Path, dir: &Path, out: &mut Vec<(Vec<u8>, PathBuf)>) -> Result<(), ImageError> {
    for e in std::fs::read_dir(dir)? {
        let p = e?.path();
        let name = p.strip_prefix(root).expect("found under it");
        let name = name.as_os_str().as_bytes().to_vec();
        let is_dir = std::fs::symlink_metadata(&p)?.is_dir();
        out.push((name, p.clone()));
        if is_dir {
            collect(root, &p, out)?;
        }
    }
    Ok(())
}

/// Writes one entry: the `newc` header of 13 numbers in hex, the name and the data, each padded to
/// 4 bytes. `size` is the length of `data`, for which the format has 32 bits.
fn push_entry(out: &mut Vec<u8>, ino: u32, mode: u32, name: &[u8], size: u32, data: &[u8]) {
    let nlink = if mode & 0o040000 != 0 { 2 } else { 1 };
    // The fields in the order of cpio(5). Those written as 0 are the owner, the group, the time,
    // the devices and the checksum.
    let fields = [
        ino,
        mode,
        0,
        0,
        nlink,
        0,
        size,
        0,
        0,
        0,
        0,
        name.len() as u32 + 1,
        0,
    ];
    out.extend_from_slice(b"070701");
    for f in fields {
        out.extend_from_slice(format!("{f:08X}").as_bytes());
    }
    out.extend_from_slice(name);
    out.push(0);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
    out.extend_from_slice(data);
    while !out.len().is_multiple_of(4) {
        out.push(0);
    }
}

// ---- signed manifest ---------------------------------------------------------------------------

/// A file of an image, as its manifest lists it, with its SHA-256 in hex.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub sha256: String,
    pub size: u64,
}

impl FileEntry {
    /// Checks that the file `dir/name` has this entry's size and hash. The file is streamed, so a
    /// base image of gigabytes is never held in memory.
    pub fn check(&self, dir: &Path) -> Result<(), ImageError> {
        let mut file = std::fs::File::open(dir.join(&self.name))
            .map_err(|_| ImageError::Missing(self.name.clone()))?;
        let mut hasher = Sha256::new();
        let size = std::io::copy(&mut file, &mut hasher)?;
        if size != self.size || hex(&hasher.finalize()) != self.sha256 {
            return Err(ImageError::HashMismatch(self.name.clone()));
        }
        Ok(())
    }
}

/// What an image is and which files it has, signed.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    /// The image's name and version, as the person who built it gave them.
    pub image: String,
    pub version: String,
    pub files: Vec<FileEntry>,
    /// The Ed25519 signature over [`Self::signed_bytes`], in base64.
    #[serde(default)]
    pub signature: String,
}

/// Encodes bytes as lower-case hex.
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl Manifest {
    /// Makes an unsigned manifest that lists `files` by file name, with their hashes.
    pub fn describe(image: &str, version: &str, files: &[&Path]) -> Result<Self, ImageError> {
        let mut entries = Vec::new();
        for f in files {
            let data = std::fs::read(f)?;
            let name = f.file_name().and_then(|n| n.to_str());
            entries.push(FileEntry {
                name: name.ok_or_else(|| ImageError::Name(f.into()))?.to_string(),
                sha256: hex(&Sha256::digest(&data)),
                size: data.len() as u64,
            });
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(Self {
            image: image.into(),
            version: version.into(),
            files: entries,
            signature: String::new(),
        })
    }

    /// Returns the bytes the signature is over: this struct as serde writes it without spaces, with
    /// its fields in the order they are declared and an empty `signature`. So moving, renaming or
    /// adding a field makes every earlier signature invalid.
    fn signed_bytes(&self) -> Vec<u8> {
        let mut unsigned = self.clone();
        unsigned.signature.clear();
        serde_json::to_vec(&unsigned).expect("serialize")
    }

    /// Signs the manifest as it is now, replacing any signature it has.
    pub fn sign(&mut self, key: &SigningKey) {
        self.signature = data_encoding::BASE64.encode(&key.sign(&self.signed_bytes()).to_bytes());
    }

    /// Checks that `trusted` signed the manifest and that every file it lists matches the one in
    /// `dir`.
    pub fn verify_files(&self, trusted: &VerifyingKey, dir: &Path) -> Result<(), ImageError> {
        self.verify_signature(trusted)?;
        for f in &self.files {
            f.check(dir)?;
        }
        Ok(())
    }

    /// Checks that `trusted` signed the manifest. Its files are not read.
    pub fn verify_signature(&self, trusted: &VerifyingKey) -> Result<(), ImageError> {
        let sig = data_encoding::BASE64
            .decode(self.signature.as_bytes())
            .map_err(|_| ImageError::BadSignature)?;
        let sig = Signature::from_slice(&sig).map_err(|_| ImageError::BadSignature)?;
        // The strict check accepts only one signature for a manifest, and no weak key that would
        // accept any signature.
        trusted
            .verify_strict(&self.signed_bytes(), &sig)
            .map_err(|_| ImageError::BadSignature)
    }

    /// Reads the manifest from a file without checking it: do not rely on what it says before
    /// [`Self::verify_files`].
    pub fn load(path: &Path) -> Result<Self, ImageError> {
        serde_json::from_slice(&std::fs::read(path)?)
            .map_err(|e| ImageError::Damaged(e.to_string()))
    }

    /// Writes the manifest so that a person can read it. The signature is not over these bytes.
    pub fn save(&self, path: &Path) -> Result<(), ImageError> {
        std::fs::write(
            path,
            serde_json::to_vec_pretty(self).map_err(|e| ImageError::Damaged(e.to_string()))?,
        )?;
        Ok(())
    }
}

/// Makes a new signing key. Whoever has it can make an image that boots in every app with its
/// public half built in; docs/release.md says where the key of a release is kept.
pub fn generate_key() -> Result<SigningKey, ImageError> {
    let mut seed = Zeroizing::new([0u8; 32]);
    getrandom::fill(&mut *seed).map_err(|e| ImageError::Random(e.to_string()))?;
    Ok(SigningKey::from_bytes(&seed))
}

/// Writes a signing key to a file that only this user can read. An existing file is never replaced:
/// it may be the only copy of a key that images are signed with.
pub fn save_signing_key(key: &SigningKey, path: &Path) -> Result<(), ImageError> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let text = Zeroizing::new(data_encoding::BASE64.encode(key.as_bytes()));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    Ok(f.write_all(text.as_bytes())?)
}

/// Returns a public key as its file holds it: its 32 bytes in base64.
pub fn public_key_text(key: &VerifyingKey) -> String {
    data_encoding::BASE64.encode(key.as_bytes())
}

/// Reads what [`public_key_text`] wrote, with or without a line break at the end.
pub fn parse_public_key(text: &str) -> Result<VerifyingKey, ImageError> {
    let b = data_encoding::BASE64
        .decode(text.trim().as_bytes())
        .map_err(|e| ImageError::Damaged(e.to_string()))?;
    let arr: [u8; 32] = b
        .try_into()
        .map_err(|_| ImageError::Damaged("key length".into()))?;
    VerifyingKey::from_bytes(&arr).map_err(|e| ImageError::Damaged(e.to_string()))
}

/// Reads a file with a public key in each line. Empty lines and those that begin with `#` are left
/// out.
pub fn parse_public_keys(text: &str) -> Result<Vec<VerifyingKey>, ImageError> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(parse_public_key)
        .collect()
}

/// Reads what [`save_signing_key`] wrote: the key's 32-byte seed in base64.
pub fn parse_signing_key(text: &str) -> Result<SigningKey, ImageError> {
    let b = data_encoding::BASE64
        .decode(text.trim().as_bytes())
        .map(Zeroizing::new)
        .map_err(|e| ImageError::Damaged(e.to_string()))?;
    let seed: &[u8; 32] = b
        .as_slice()
        .try_into()
        .map_err(|_| ImageError::Damaged("key length".into()))?;
    Ok(SigningKey::from_bytes(seed))
}
