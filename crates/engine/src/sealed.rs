// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps the engine's records on disk under one sealed root, so that a changed record is noticed.
//!
//! Everything that decides trust is a sealed record: the Spaces and what they may do, the rules,
//! the templates, the keyring, the head of the Audit log, and those settings of the app that
//! protect something. `state.root` lists each record with the HMAC-SHA256 of its bytes, and has an
//! HMAC of its own. The key is the key store's integrity key. On a Mac the Secure Enclave computes
//! it and it is never stored, so neither a copy of the disk nor another process of the user can
//! forge a seal.
//!
//! How it works:
//! 1. A write puts the new bytes into `<record>.new`, updates the root with their seal, then
//!    renames the file into place. After a crash in between, the next read finds the `.new` file
//!    and completes the rename.
//! 2. A read compares the record with its seal in the root. The answer is [`Record::Untrusted`]
//!    when there is no key, when the root or the record doesn't match its seal, when a listed
//!    record is gone, or when a file is there that the root doesn't list.
//! 3. [`Record::Missing`] is a record that is neither listed nor there. A deleted root looks like
//!    one that never was: a record deleted with it reads as missing, but every record still there
//!    reads as untrusted.
//!
//! The records are also encrypted (AES-256 in counter mode), so that another app that runs as the user can't read
//! the Spaces' names, website lists and hints. The key is computed from the integrity key and never
//! stored for this computer. [`OPEN_RECORDS`] stay readable, because they are needed to get back in
//! on another one. A record from before 0.7.0 is plain; it is accepted if its seal holds, and
//! encrypted when it is next written.
//!
//! An older copy of the root and its records has seals that hold. To notice one, the engine keeps the
//! root's id and generation outside the folder ([`Outside`]), where macOS lets no other program change
//! them. A root that is older than that, or another one, is treated like one with a wrong seal. A
//! build without the right to such a place, as from source, can't tell.
//!
//! Where it fits:
//! - `load.rs` opens the root at start. Each module reads and writes its own records through it,
//!   and decides what holds instead of an untrusted one: always the strictest choice. The user is
//!   told when something they set was lost that way, but not when it only means being asked once
//!   more.
//! - `report.rs` shows the result of [`StateRoot::check`]; the audit log has its own chain of tags
//!   (`audit.rs`).

#![deny(clippy::undocumented_unsafe_blocks)]

use hmac::Mac;
use sealedoff_hypervisor::Outside;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// A record as read back.
#[derive(Debug, PartialEq, Eq)]
pub enum Record {
    /// The record was never written, and nothing in the state folder gives a reason for distrust.
    Missing,
    /// The record's seal holds. These are its bytes.
    Trusted(Vec<u8>),
    /// The record can't be relied on. These are its bytes, if there are any, for what can safely be
    /// kept.
    Untrusted(Option<Vec<u8>>),
}

/// What the root says: the seal of every record.
#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Body {
    /// Made up when the root is new, so that an older root of the same folder is not taken for this
    /// one. Empty in a root from before 0.7.0.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    id: String,
    /// Raised on every write, and compared with what is kept outside.
    generation: u64,
    /// Whether something was kept outside for this root. If it is gone from there, somebody removed it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    outside: bool,
    /// Record path (relative to the state folder) → its seal.
    records: BTreeMap<String, String>,
}

impl Body {
    /// Returns whether this is not the root that `known`, the text kept outside, was written for, or
    /// an older state of it. A text that can't be read says nothing.
    fn is_older_than(&self, known: &str) -> bool {
        known
            .split_once(' ')
            .and_then(|(id, n)| Some((id, n.parse::<u64>().ok()?)))
            .is_some_and(|(id, n)| self.id != id || self.generation < n)
    }

    /// Counts one more write, and gives a new root its id.
    fn next(&mut self) -> std::io::Result<()> {
        if self.id.is_empty() {
            let mut id = [0u8; 16];
            getrandom::fill(&mut id).map_err(|e| std::io::Error::other(e.to_string()))?;
            self.id = crate::hex(&id);
        }
        self.generation += 1;
        Ok(())
    }
}

/// The root as it is stored in the file: what it says, and its own seal.
#[derive(Serialize, Deserialize)]
struct RootFile {
    /// What the root says.
    body: Body,
    /// The HMAC of `body`, in hexadecimal.
    seal: String,
}

/// The sealed root in memory, and the key that seals it.
pub struct StateRoot {
    /// The state folder.
    dir: PathBuf,
    /// The integrity key; without one nothing is trusted.
    key: Option<zeroize::Zeroizing<[u8; 32]>>,
    /// The root as last read or written; `None` if it was missing or didn't verify.
    body: Mutex<Option<Body>>,
    /// Whether a root file existed (verified or not) when the engine started.
    had_root: bool,
    /// Nothing may be written or removed, because what is in the folder couldn't be checked.
    shut: bool,
    /// Records are written plain, as before 0.7.0. This is only while nothing on the disk could open
    /// encrypted ones on another computer.
    plain: std::sync::atomic::AtomicBool,
    /// Where the id and the generation are kept outside the folder.
    outside: Option<std::sync::Arc<dyn Outside>>,
}

/// The root's file in the state folder.
const ROOT: &str = "state.root";

/// How an encrypted record begins. No plain record does, because those are JSON.
const ENCRYPTED: &[u8] = b"SOENC1\0";
/// The length of the nonce that follows it, and of the tag of the key after that.
const NONCE: usize = 16;
const CHECK: usize = 16;

/// The records that are sealed but not encrypted: the keyring, and the records' key wrapped to it.
/// Their secrets are encrypted inside them.
const OPEN_RECORDS: [&str; 2] = ["keyring.json", RECORDS_KEY];

/// The record of the Spaces, and a second copy of it. Encrypted, a damaged list can't be mended by hand,
/// and without it nothing says which Spaces there are.
pub(crate) const SPACES: &str = "spaces.json";
pub(crate) const SPACES_COPY: &str = "spaces.copy.json";

/// The record that holds the key of the others, wrapped to the keyring. It is for another computer,
/// whose chip can't compute that key.
pub(crate) const RECORDS_KEY: &str = "records.key";

/// Returns whether `bytes` are an encrypted record.
pub(crate) fn is_encrypted(bytes: &[u8]) -> bool {
    bytes.starts_with(ENCRYPTED)
}

/// Returns how many bytes a record of `plain` bytes takes on the disk.
pub const fn stored_len(plain: u64) -> u64 {
    (ENCRYPTED.len() + NONCE + CHECK) as u64 + plain
}

/// Computes the key that encrypts the records from the integrity key.
pub(crate) fn records_key(key: &[u8; 32]) -> zeroize::Zeroizing<[u8; 32]> {
    zeroize::Zeroizing::new(
        mac(key, "\0records key", b"")
            .finalize()
            .into_bytes()
            .into(),
    )
}

/// Returns the tag that tells whether a key is the one that record `rel` was encrypted with.
fn key_check(key: &[u8; 32], rel: &str, nonce: &[u8; NONCE]) -> [u8; CHECK] {
    let tag = mac(key, &format!("\0records check {rel}"), nonce).finalize();
    let mut out = [0; CHECK];
    out.copy_from_slice(&tag.into_bytes()[..CHECK]);
    out
}

/// Encrypts or decrypts `bytes` in place with AES-256 in counter mode.
fn run_cipher(key: &[u8; 32], nonce: &[u8; NONCE], bytes: &mut [u8]) {
    use ctr::cipher::{KeyIvInit, StreamCipher};
    ctr::Ctr128BE::<aes::Aes256>::new(key.into(), nonce.into()).apply_keystream(bytes);
}

/// Encrypts record `rel` under the records' key.
///
/// The cipher does not notice a change; the record's seal does, which is over the encrypted bytes. This
/// is on purpose. A damaged byte then spoils only itself, so the user's Spaces are still listed, at their
/// safest settings. A cipher that notices would refuse the whole list.
pub(crate) fn encrypt(key: &[u8; 32], rel: &str, plain: &[u8]) -> std::io::Result<Vec<u8>> {
    let mut nonce = [0u8; NONCE];
    getrandom::fill(&mut nonce).map_err(|e| std::io::Error::other(e.to_string()))?;
    let mut out = [ENCRYPTED, &nonce, &key_check(key, rel, &nonce), plain].concat();
    run_cipher(key, &nonce, &mut out[ENCRYPTED.len() + NONCE + CHECK..]);
    Ok(out)
}

/// Decrypts record `rel` with the records' key. A plain record is returned as it is. Whether the result
/// counts is for the seal to say. Returns `None` if the key or the name is not the right one.
pub(crate) fn decrypt(key: &[u8; 32], rel: &str, stored: Vec<u8>) -> Option<Vec<u8>> {
    let Some(rest) = stored.strip_prefix(ENCRYPTED) else {
        return Some(stored);
    };
    let (nonce, rest) = rest.split_first_chunk::<NONCE>()?;
    let (check, body) = rest.split_first_chunk::<CHECK>()?;
    if *check != key_check(key, rel, nonce) {
        return None;
    }
    let mut plain = body.to_vec();
    run_cipher(key, nonce, &mut plain);
    Some(plain)
}

/// Decrypts one line of file `rel`, which is written as hexadecimal. A line that begins like JSON is
/// plain, from before 0.7.0, and is returned as it is.
fn decrypt_line(key: &[u8; 32], rel: &str, line: &[u8]) -> Option<Vec<u8>> {
    let line = line.trim_ascii();
    if line.first() == Some(&b'{') {
        return Some(line.to_vec());
    }
    let stored = unhex(std::str::from_utf8(line).ok()?)?;
    is_encrypted(&stored).then(|| decrypt(key, rel, stored))?
}

/// Returns the path of file `rel` in `dir` if it is a plain file there. A link is refused, also in place
/// of a folder on the way: the folder may come from somebody else, and a link in it could lead to any
/// file of the user's.
fn plain_file(dir: &Path, rel: &str) -> Option<PathBuf> {
    let mut path = dir.to_path_buf();
    let mut parts = Path::new(rel).components().peekable();
    while let Some(part) = parts.next() {
        let std::path::Component::Normal(name) = part else {
            return None;
        };
        path.push(name);
        let what = fs::symlink_metadata(&path).ok()?.file_type();
        if !(if parts.peek().is_some() {
            what.is_dir()
        } else {
            what.is_file()
        }) {
            return None;
        }
    }
    (path != dir).then_some(path)
}

/// Returns the text of record `rel` of a folder from another computer, if one of `keys` opens it or it
/// is plain. Its seal can't be checked here.
pub(crate) fn text_from_elsewhere(dir: &Path, rel: &str, keys: &[&[u8; 32]]) -> Option<Vec<u8>> {
    let stored = fs::read(plain_file(dir, rel)?).ok()?;
    match is_encrypted(&stored) {
        true => keys.iter().find_map(|k| decrypt(k, rel, stored.clone())),
        false => Some(stored),
    }
}

/// Returns the names of the records that the root of `dir` lists, whoever sealed it.
pub(crate) fn names_in(dir: &Path) -> Vec<String> {
    fs::read(dir.join(ROOT))
        .ok()
        .and_then(|b| serde_json::from_slice::<RootFile>(&b).ok())
        .map(|r| r.body.records.into_keys().collect())
        .unwrap_or_default()
}

/// Encrypts the records `names` of another computer under `new`, this computer's key. `old` are the
/// keys they may be encrypted with now; plain ones are encrypted too. Nothing is ever written in plain text.
///
/// The Spaces come last. Until then the folder counts as another computer's, so a move that is cut
/// short is asked for again and goes on from there. A record that none of `old` opens is left as it is:
/// it costs the settings in it, not the move.
pub(crate) fn rekey(
    dir: &Path,
    names: &[String],
    old: &[&[u8; 32]],
    new: &[u8; 32],
) -> std::io::Result<()> {
    let keys: Vec<&[u8; 32]> = old.iter().copied().chain([new]).collect();
    let skip = |rel: &str| OPEN_RECORDS.contains(&rel) || rel == SPACES || rel == ROOT;
    for rel in names.iter().filter(|rel| !skip(rel)) {
        if let Some(text) = text_from_elsewhere(dir, rel, &keys) {
            write_atomic(&dir.join(rel), &encrypt(new, rel, &text)?, Settled::Now)?;
        }
    }
    // The Audit log is no record of the root. A line that does not open stays as it is.
    let log = crate::audit::LOG;
    if let Some(text) = plain_file(dir, log).and_then(|p| fs::read(p).ok()) {
        let again = each_line(&text, |l| {
            let plain = keys.iter().find_map(|k| decrypt_line(k, log, l))?;
            Some(crate::hex(&encrypt(new, log, &plain).ok()?).into_bytes())
        });
        write_atomic(&dir.join(log), &again, Settled::Now)?;
    }
    // If the list of Spaces is damaged, its copy takes its place.
    let spaces = match text_from_elsewhere(dir, SPACES, &keys) {
        Some(text) => Some(text),
        None if dir.join(SPACES).exists() => {
            let copy = text_from_elsewhere(dir, SPACES_COPY, &keys)
                .ok_or_else(|| std::io::Error::other("the list of Spaces does not open"))?;
            crate::load::set_aside(dir, SPACES, &"it does not open")?;
            Some(copy)
        }
        None => None,
    };
    if let Some(text) = spaces {
        write_atomic(
            &dir.join(SPACES),
            &encrypt(new, SPACES, &text)?,
            Settled::Now,
        )?;
    }
    Ok(())
}

/// Writes file `rel` of a folder that is not this computer's yet, so without a seal.
pub(crate) fn write_unsealed(dir: &Path, rel: &str, bytes: &[u8]) -> std::io::Result<()> {
    write_atomic(&dir.join(rel), bytes, Settled::Now)
}

/// Puts `text` together again with every line replaced by what `new` gives for it. A line for which
/// it gives nothing, and an unfinished last one, stay as they are.
fn each_line(text: &[u8], new: impl Fn(&[u8]) -> Option<Vec<u8>>) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    for l in text.split_inclusive(|b| *b == b'\n') {
        match l.strip_suffix(b"\n").and_then(&new) {
            Some(n) => {
                out.extend(n);
                out.push(b'\n');
            }
            None => out.extend(l),
        }
    }
    out
}

/// What [`StateRoot::check`] found.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RootCheck {
    /// Whether there is a root and its own seal holds.
    pub sealed: bool,
    /// How often the root was written.
    pub generation: u64,
    /// How many records the root names.
    pub total: usize,
    /// The records whose seal does not hold now, each as its path in the state folder.
    pub failing: Vec<String>,
}

/// Starts the HMAC over `bytes`. `what` goes in as well, so that a seal for one record never fits
/// another.
fn mac(key: &[u8; 32], what: &str, bytes: &[u8]) -> hmac::Hmac<sha2::Sha256> {
    let mut m = <hmac::Hmac<sha2::Sha256> as Mac>::new_from_slice(key).expect("any key length");
    m.update(b"sealedoff sealed state v1\0");
    m.update(what.as_bytes());
    m.update(b"\0");
    m.update(bytes);
    m
}

/// Returns the seal of `bytes` in hexadecimal.
fn seal(key: &[u8; 32], what: &str, bytes: &[u8]) -> String {
    crate::hex(&mac(key, what, bytes).finalize().into_bytes())
}

/// Returns the bytes `s` spells in hexadecimal, as [`crate::hex`] writes them; `None` when it is
/// anything else.
pub(crate) fn unhex(s: &str) -> Option<Vec<u8>> {
    let digit = |c: u8| char::from(c).to_digit(16).map(|d| d as u8);
    s.as_bytes()
        .chunks(2)
        .map(|pair| match pair {
            [high, low] => Some(digit(*high)? << 4 | digit(*low)?),
            _ => None,
        })
        .collect()
}

/// Checks `tag` against the seal of `bytes`, in constant time.
fn holds(key: &[u8; 32], what: &str, bytes: &[u8], tag: &str) -> bool {
    let Some(tag) = unhex(tag) else {
        return false;
    };
    mac(key, what, bytes).verify_slice(&tag).is_ok()
}

/// How safely written data is on the disk when a write returns.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Settled {
    /// The data is on the disk, whatever happens next.
    Now,
    /// The data reaches the disk before anything written after it. A power cut can lose it, but
    /// only together with everything written later.
    InOrder,
}

/// Waits until what was written to `f` is settled as `how` says. `InOrder` takes much less time
/// than `Now`; it is for what is written often while the engine's lock is held.
pub(crate) fn settle(f: &fs::File, how: Settled) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    if how == Settled::InOrder {
        use std::os::fd::AsRawFd;
        // SAFETY: the descriptor is open for the call, and this command takes no argument.
        if unsafe { libc::fcntl(f.as_raw_fd(), libc::F_BARRIERFSYNC) } != -1 {
            return Ok(());
        }
        // The file system does not support the barrier, so wait for the full sync instead.
    }
    let _ = how;
    f.sync_all()
}

/// Writes `bytes` to `path` through a temporary file and a rename.
fn write_atomic(path: &Path, bytes: &[u8], how: Settled) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let tmp = with_suffix(path, ".tmp");
    let _ = fs::remove_file(&tmp);
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(bytes)?;
    settle(&f, how)?;
    fs::rename(tmp, path)
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(suffix);
    PathBuf::from(p)
}

impl StateRoot {
    /// Reads the root of the state folder `dir`, sealed under `key`. Without a key nothing is
    /// trusted.
    pub fn open(dir: &Path, key: Option<[u8; 32]>) -> Self {
        Self::with_key(dir, key.map(zeroize::Zeroizing::new))
    }

    /// Does the work of [`Self::open`] with a key that is wiped from memory when the root is dropped.
    fn with_key(dir: &Path, key: Option<zeroize::Zeroizing<[u8; 32]>>) -> Self {
        let path = dir.join(ROOT);
        let had_root = path.exists();
        let body = key.as_ref().and_then(|k| {
            let f: RootFile = serde_json::from_slice(&fs::read(&path).ok()?).ok()?;
            let bytes = serde_json::to_vec(&f.body).ok()?;
            holds(k, ROOT, &bytes, &f.seal).then_some(f.body)
        });
        if had_root && key.is_some() && body.is_none() {
            crate::error::say(format_args!(
                "the state root is not sealed by this Mac: nothing in it is trusted"
            ));
        }
        Self {
            dir: dir.to_path_buf(),
            key,
            body: Mutex::new(body),
            had_root,
            shut: false,
            plain: false.into(),
            outside: None,
        }
    }

    /// Opens the root like [`Self::open`], and doesn't trust one that is older than `outside` says.
    pub fn open_newest(
        dir: &Path,
        key: Option<zeroize::Zeroizing<[u8; 32]>>,
        outside: Option<std::sync::Arc<dyn Outside>>,
    ) -> Self {
        let mut root = Self::with_key(dir, key);
        if let (Some(o), Ok(body)) = (&outside, root.body.get_mut()) {
            // A failure may pass, and what follows from it is hard on the user.
            let mut known = o.read();
            for _ in 0..3 {
                if known.is_ok() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
                known = o.read();
            }
            let old = body.as_ref().is_some_and(|b| match &known {
                Ok(Some(known)) => b.is_older_than(known),
                Ok(None) | Err(_) => b.outside,
            });
            if old {
                crate::error::say(
                    "the state root is an older one, or what says how new it is is gone: nothing in \
                     it is trusted",
                );
                *body = None;
            }
        }
        root.outside = outside;
        root
    }

    /// Keeps outside how new the root is. It is called once the root is safely on the disk, so that a
    /// power cut can't leave a root that is older than what is kept.
    pub(crate) fn count(&self) {
        let (Some(o), Some(key)) = (&self.outside, &self.key) else {
            return;
        };
        let mut guard = self.body.lock().unwrap();
        let Some(body) = guard.as_mut() else {
            return;
        };
        if let Err(e) = o.write(&format!("{} {}", body.id, body.generation)) {
            crate::error::say(format_args!("how new the records are was not kept: {e}"));
            return;
        }
        // The root says so only once it is true, so that a crash in between is no false alarm.
        if !body.outside {
            let mut next = body.clone();
            next.outside = true;
            let written = next
                .next()
                .and_then(|()| self.write_root(key, &next, Settled::Now));
            match written {
                Ok(()) => *body = next,
                Err(e) => crate::error::say(format_args!("the state root was not written: {e}")),
            }
        }
    }

    /// Returns whether the records are another computer's, although the chip's key is this one's: a
    /// move was begun and cut short before the Spaces were taken over.
    pub(crate) fn is_from_elsewhere(&self) -> bool {
        let Some(key) = &self.key else {
            return false;
        };
        let theirs =
            |b: Vec<u8>| is_encrypted(&b) && decrypt(&records_key(key), SPACES, b).is_none();
        self.had_root
            && self.body.lock().unwrap().is_none()
            && self.dir.join("keyring.json").exists()
            && fs::read(self.dir.join(SPACES)).is_ok_and(theirs)
    }

    /// Encrypts those of `names` that are plain and that this root does not list, so that nothing
    /// readable is left of another computer's records.
    pub(crate) fn hide(&self, names: &[String]) -> std::io::Result<()> {
        let Some(key) = &self.key else {
            return Ok(());
        };
        let ours = self.names();
        for rel in names {
            if ours.contains(rel) || OPEN_RECORDS.contains(&rel.as_str()) || rel == ROOT {
                continue;
            }
            let Some(path) = plain_file(&self.dir, rel) else {
                continue;
            };
            let text = fs::read(&path)?;
            if !is_encrypted(&text) {
                write_atomic(
                    &path,
                    &encrypt(&records_key(key), rel, &text)?,
                    Settled::Now,
                )?;
            }
        }
        Ok(())
    }

    /// Opens the records of `dir` so that nothing can change them, because they could not be read
    /// yet.
    pub(crate) fn shut(dir: &Path) -> Self {
        Self {
            shut: true,
            ..Self::open(dir, None)
        }
    }

    /// Fails if this root is shut.
    fn may_write(&self) -> std::io::Result<()> {
        match self.shut {
            true => Err(std::io::Error::other("SealedOff's records are not open")),
            false => Ok(()),
        }
    }

    /// Checks whether records can be trusted at all: there is a key, and the root verified or there
    /// never was one.
    pub fn usable(&self) -> bool {
        self.key.is_some() && (self.body.lock().unwrap().is_some() || !self.had_root)
    }

    /// Returns the keyring, whatever its seal says: the user's master password or recovery key will
    /// prove it.
    pub(crate) fn keyring_as_it_is(&self) -> Option<sealedoff_keyring::Keyring> {
        serde_json::from_slice(&fs::read(self.dir.join("keyring.json")).ok()?).ok()
    }

    /// Reads record `rel` (a path relative to the state folder), decrypted. What can't be decrypted
    /// is untrusted, and its bytes are left out: they are of no use to anybody.
    pub fn read(&self, rel: &str) -> Record {
        let plain = |b: Vec<u8>| match &self.key {
            Some(k) => decrypt(&records_key(k), rel, b),
            None => (!is_encrypted(&b)).then_some(b),
        };
        match self.read_stored(rel) {
            Record::Missing => Record::Missing,
            Record::Trusted(b) => plain(b).map_or(Record::Untrusted(None), Record::Trusted),
            Record::Untrusted(b) => Record::Untrusted(b.and_then(plain)),
        }
    }

    /// Returns the key that the records are encrypted under, to be wrapped for another computer.
    pub(crate) fn records_key(&self) -> Option<zeroize::Zeroizing<[u8; 32]>> {
        self.key.as_ref().map(|k| records_key(k))
    }

    /// Encrypts every record that is still plain, as versions before 0.7.0 wrote them. One whose
    /// seal does not hold is left as it is.
    pub(crate) fn encrypt_old(&self) -> std::io::Result<()> {
        for rel in self.names() {
            if OPEN_RECORDS.contains(&rel.as_str()) {
                continue;
            }
            if let Record::Trusted(b) = self.read_stored(&rel) {
                if !is_encrypted(&b) {
                    self.write(&rel, &b)?;
                }
            }
        }
        Ok(())
    }

    /// Returns whether a record here is encrypted already, but for those that never are.
    pub(crate) fn any_encrypted(&self) -> bool {
        let names = self.names();
        let mut hidden = names
            .iter()
            .filter(|rel| !OPEN_RECORDS.contains(&rel.as_str()));
        hidden.any(|rel| matches!(self.read_stored(rel), Record::Trusted(b) if is_encrypted(&b)))
    }

    /// Says whether records are to be written plain.
    pub(crate) fn set_plain(&self, on: bool) {
        self.plain.store(on, std::sync::atomic::Ordering::SeqCst);
    }

    /// Encrypts one line of file `rel` for this computer. Without a key it stays plain, as a record
    /// does.
    pub(crate) fn lock_line(&self, rel: &str, line: &[u8]) -> std::io::Result<Vec<u8>> {
        let plain = self.plain.load(std::sync::atomic::Ordering::SeqCst);
        match self.key.as_ref().filter(|_| !plain) {
            Some(k) => Ok(crate::hex(&encrypt(&records_key(k), rel, line)?).into_bytes()),
            None => Ok(line.to_vec()),
        }
    }

    /// Returns the text of one line of file `rel`, or `None` if it can't be read.
    pub fn open_line(&self, rel: &str, line: &[u8]) -> Option<Vec<u8>> {
        match &self.key {
            Some(k) => decrypt_line(&records_key(k), rel, line),
            None => (line.first() == Some(&b'{')).then(|| line.to_vec()),
        }
    }

    /// Encrypts the lines of file `rel` that are still plain. Every line keeps its text, and with it
    /// its seal, so a file that was tampered with still shows it.
    pub(crate) fn encrypt_old_lines(&self, rel: &str) -> std::io::Result<()> {
        self.may_write()?;
        let Some(path) = plain_file(&self.dir, rel) else {
            return Ok(());
        };
        let text = fs::read(&path)?;
        if !text
            .split(|b| *b == b'\n')
            .any(|l| l.first() == Some(&b'{'))
        {
            return Ok(());
        }
        let locked = each_line(&text, |l| {
            (l.first() == Some(&b'{')).then(|| self.lock_line(rel, l).ok())?
        });
        write_atomic(&path, &locked, Settled::Now)
    }

    /// Reads record `rel` as it is on the disk, and checks its seal.
    fn read_stored(&self, rel: &str) -> Record {
        let path = self.dir.join(rel);
        let bytes = fs::read(&path).ok();
        let Some(key) = &self.key else {
            return Self::missing_or_untrusted(bytes, !self.had_root);
        };
        let body = self.body.lock().unwrap().clone();
        let Some(body) = body else {
            // No root verifies. It is a fresh start only if the folder had no root and does not
            // hold this record.
            return Self::missing_or_untrusted(bytes, !self.had_root);
        };
        let Some(tag) = body.records.get(rel) else {
            return match bytes {
                None => Record::Missing,
                Some(b) => Record::Untrusted(Some(b)),
            };
        };
        if let Some(b) = &bytes {
            if holds(key, rel, b, tag) {
                return Record::Trusted(bytes.unwrap());
            }
        }
        // A write may have been cut short after the root already held the seal of the new bytes.
        let pending = with_suffix(&path, ".new");
        if let Ok(b) = fs::read(&pending) {
            if holds(key, rel, &b, tag) && fs::rename(&pending, &path).is_ok() {
                return Record::Trusted(b);
            }
        }
        Record::Untrusted(bytes)
    }

    /// Returns the answer for a record without a seal: missing if there is no file in a `fresh`
    /// folder, untrusted otherwise.
    fn missing_or_untrusted(bytes: Option<Vec<u8>>, fresh: bool) -> Record {
        match bytes {
            None if fresh => Record::Missing,
            b => Record::Untrusted(b),
        }
    }

    /// Writes record `rel` and puts its seal into the root. Without a key the record is written but
    /// not sealed, so it stays untrusted.
    pub fn write(&self, rel: &str, bytes: &[u8]) -> std::io::Result<()> {
        self.write_settled(rel, bytes, Settled::Now)
    }

    /// Writes record `rel` like [`Self::write`], but does not wait until it is on the disk: it
    /// reaches the disk after everything written before it. For a record that is written often and
    /// may lose its last moments in a power cut.
    pub(crate) fn write_in_order(&self, rel: &str, bytes: &[u8]) -> std::io::Result<()> {
        self.write_settled(rel, bytes, Settled::InOrder)
    }

    /// Writes a record in three steps (new file, root, rename), each settled as `how` says.
    fn write_settled(&self, rel: &str, bytes: &[u8], how: Settled) -> std::io::Result<()> {
        self.may_write()?;
        let path = self.dir.join(rel);
        let Some(key) = &self.key else {
            return write_atomic(&path, bytes, how);
        };
        // The seal is over the bytes as they are on the disk.
        let plain = self.plain.load(std::sync::atomic::Ordering::SeqCst);
        let encrypted = match plain || OPEN_RECORDS.contains(&rel) {
            true => None,
            false => Some(encrypt(&records_key(key), rel, bytes)?),
        };
        let bytes = encrypted.as_deref().unwrap_or(bytes);
        let mut guard = self.body.lock().unwrap();
        // A root that didn't verify is replaced: from now on only what the engine writes counts.
        let mut body = guard.clone().unwrap_or_default();
        let pending = with_suffix(&path, ".new");
        write_atomic(&pending, bytes, how)?;
        body.next()?;
        body.records.insert(rel.to_string(), seal(key, rel, bytes));
        self.write_root(key, &body, how)?;
        fs::rename(&pending, &path)?;
        // The record is written. What follows can't undo that, so it must not look like a failure.
        *guard = Some(body);
        drop(guard);
        if how == Settled::Now {
            self.count_once_settled(&path);
        }
        Ok(())
    }

    /// Removes record `rel` and its line in the root.
    pub fn remove(&self, rel: &str) -> std::io::Result<()> {
        self.may_write()?;
        let mut guard = self.body.lock().unwrap();
        if let (Some(key), Some(mut body)) = (&self.key, guard.clone()) {
            if body.records.remove(rel).is_some() {
                body.next()?;
                self.write_root(key, &body, Settled::Now)?;
                *guard = Some(body);
            }
        }
        drop(guard);
        let path = self.dir.join(rel);
        match fs::remove_file(&path) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
            _ => self.count_once_settled(&path),
        }
        Ok(())
    }

    /// Counts the change of the record at `path`, once its folder and the root's are on the disk. If the
    /// disk can't say so, it is not counted: a later change will be.
    fn count_once_settled(&self, path: &Path) {
        let settled = |d: &Path| fs::File::open(d).and_then(|f| f.sync_all());
        // A Space that is deleted takes its folder along. What has to be on the disk then is the folder that
        // it was in.
        let left = path.ancestors().skip(1).find(|d| d.exists());
        let done = left
            .map_or(Ok(()), settled)
            .and_then(|()| settled(&self.dir));
        match done {
            Ok(()) => self.count(),
            Err(e) => {
                crate::error::say(format_args!("a change of the records was not counted: {e}"))
            }
        }
    }

    /// Writes the root with its own seal.
    fn write_root(&self, key: &[u8; 32], body: &Body, how: Settled) -> std::io::Result<()> {
        let bytes = serde_json::to_vec(body).map_err(std::io::Error::other)?;
        let f = RootFile {
            body: body.clone(),
            seal: seal(key, ROOT, &bytes),
        };
        write_atomic(
            &self.dir.join(ROOT),
            &serde_json::to_vec_pretty(&f).map_err(std::io::Error::other)?,
            how,
        )
    }

    /// Returns a tag for `bytes` under the integrity key, or `None` without a key. `what` keeps one
    /// use of tags apart from another; the Audit log's chain is one.
    pub(crate) fn tag(&self, what: &str, bytes: &[u8]) -> Option<String> {
        self.key.as_ref().map(|k| seal(k, what, bytes))
    }

    /// Checks in constant time whether `tag` is the tag of `bytes` under the integrity key. Without
    /// a key it is not.
    pub(crate) fn tag_holds(&self, what: &str, bytes: &[u8], tag: &str) -> bool {
        self.key
            .as_ref()
            .is_some_and(|k| holds(k, what, bytes, tag))
    }

    /// Returns the text of file `rel`, whatever its seal says, for tests that look at a record or
    /// change it behind the engine's back.
    #[cfg(any(test, feature = "dev-keys"))]
    pub fn text_of(&self, rel: &str) -> String {
        let stored = fs::read(self.dir.join(rel)).unwrap_or_default();
        // A file that was kept aside is encrypted under its first name.
        let rel = rel.split(".unreadable-").next().unwrap_or(rel);
        let plain = match rel == crate::audit::LOG {
            true => each_line(&stored, |l| self.open_line(rel, l)),
            false => match &self.key {
                Some(k) => decrypt(&records_key(k), rel, stored).unwrap_or_default(),
                None => stored,
            },
        };
        String::from_utf8_lossy(&plain).into_owned()
    }

    /// Reads back every record the root names and checks its seal, for Advanced › Engine & keys.
    pub fn check(&self) -> RootCheck {
        let body = self.body.lock().unwrap().clone();
        // Without a root that verifies, the root itself is what fails, unless the folder is fresh.
        let Some(body) = body else {
            return RootCheck {
                sealed: false,
                generation: 0,
                total: 0,
                failing: if self.had_root || self.key.is_none() {
                    vec![ROOT.to_string()]
                } else {
                    Vec::new()
                },
            };
        };
        // Read every record as any caller would, and keep the names of those that aren't trusted.
        let failing = body
            .records
            .keys()
            .filter(|rel| !matches!(self.read(rel), Record::Trusted(_)))
            .cloned()
            .collect();
        RootCheck {
            sealed: true,
            generation: body.generation,
            total: body.records.len(),
            failing,
        }
    }

    /// Returns the names of all records in the root, each as its path in the state folder.
    pub(crate) fn names(&self) -> Vec<String> {
        let body = self.body.lock().unwrap();
        body.iter()
            .flat_map(|b| b.records.keys().cloned())
            .collect()
    }

    /// Returns the root's generation, which rises with every write.
    pub fn generation(&self) -> u64 {
        self.body
            .lock()
            .unwrap()
            .as_ref()
            .map_or(0, |b| b.generation)
    }
}

/// The feed's line for a record of small settings this version can't read.
pub(crate) const UNREADABLE_SETTINGS: &str = "feed.safety.unreadable.settings";

/// What came of reading, at start, a record that holds the user's choices: it was never written
/// (`Missing`), it was read, or it can't be used.
pub(crate) enum Choices<T> {
    Missing,
    Read(T),
    /// The seal does not hold, so somebody else may have written the record.
    Untrusted,
    /// The seal holds, but this version can't read the record; a later version may have written it.
    /// The file is kept aside, and the feed and the screen will say so.
    Unreadable,
}

impl crate::SpaceManager {
    /// Reads record `rel` at start. `line` is what the feed says if this version can't read it.
    /// Nothing is written in its place here: the caller decides what holds instead, which must be
    /// the strictest choice.
    pub(crate) fn read_choices<T: serde::de::DeserializeOwned>(
        &mut self,
        rel: &str,
        line: &'static str,
    ) -> Choices<T> {
        let bytes = match self.root.read(rel) {
            Record::Missing => return Choices::Missing,
            Record::Untrusted(_) => return Choices::Untrusted,
            Record::Trusted(b) => b,
        };
        match serde_json::from_slice(&bytes) {
            Ok(v) => Choices::Read(v),
            Err(e) => {
                self.keep_aside(rel, line, &e);
                Choices::Unreadable
            }
        }
    }

    /// Keeps the file of record `rel` under another name, because this version can't read it, and
    /// notes `line` once for the feed.
    pub(crate) fn keep_aside(&mut self, rel: &str, line: &'static str, why: &serde_json::Error) {
        if let Err(e) = crate::set_aside(&self.dir, rel, why) {
            crate::error::say(format_args!("{rel} could not be kept aside: {e}"));
        }
        if !self.unreadable.contains(&line) {
            self.unreadable.push(line);
        }
    }
}

/// The sealed record that holds [`AppChoices`].
const CHOICES: &str = "app-choices.json";

/// The app's settings that protect something. The app's own file must not decide them alone,
/// because any program of this Mac's user can write that file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppChoices {
    /// Locking the Mac also ends the "with SealedOff" session, so that the next Space asks for
    /// Touch ID again.
    pub touch_id_after_lock: bool,
    /// The menu bar panel and notifications show no details.
    pub hide_details: bool,
    /// The Spaces whose card may show what was open in them.
    pub remember: Vec<String>,
}

impl Default for AppChoices {
    fn default() -> Self {
        AppChoices {
            touch_id_after_lock: true,
            hide_details: true,
            remember: Vec::new(),
        }
    }
}

impl crate::SpaceManager {
    /// Checks the record of the app's settings at start. If this version can't read it, its file is
    /// kept aside and the safest settings are written in its place.
    pub(crate) fn check_app_choices(&mut self) {
        let app: Choices<AppChoices> = self.read_choices(CHOICES, UNREADABLE_SETTINGS);
        if matches!(app, Choices::Unreadable) {
            self.write_back("app's settings", |m| {
                m.keep_app_choices(&AppChoices::default())
            });
        }
    }

    /// Returns the app's settings that protect something, as the user last chose them, or the
    /// safest ones if the record can't be relied on. Returns `None` if they were never recorded
    /// here; the app's own file is then used this once.
    pub fn app_choices(&self) -> Option<AppChoices> {
        match self.root.read(CHOICES) {
            Record::Missing => None,
            Record::Trusted(b) => Some(serde_json::from_slice(&b).unwrap_or_default()),
            Record::Untrusted(_) => Some(AppChoices::default()),
        }
    }

    /// Saves the app's settings that protect something.
    pub fn keep_app_choices(&self, c: &AppChoices) -> Result<(), crate::EngineError> {
        Ok(self.root.write(CHOICES, &serde_json::to_vec_pretty(c)?)?)
    }

    /// Checks whether the seal of every record holds. Returns `None` when there is no root whose
    /// own seal holds.
    pub fn records_whole(&self) -> Option<bool> {
        let c = self.root.check();
        c.sealed.then_some(c.failing.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const K: [u8; 32] = [7u8; 32];

    #[test]
    fn a_fresh_folder_starts_empty_and_what_is_written_is_trusted() {
        let d = tempfile::tempdir().unwrap();
        let r = StateRoot::open(d.path(), Some(K));
        assert_eq!(r.read("spaces.json"), Record::Missing);
        r.write("spaces.json", b"{}").unwrap();
        r.write("templates/templates.json", b"[1]").unwrap();
        let again = StateRoot::open(d.path(), Some(K));
        assert_eq!(again.read("spaces.json"), Record::Trusted(b"{}".to_vec()));
        assert_eq!(
            again.read("templates/templates.json"),
            Record::Trusted(b"[1]".to_vec())
        );
        assert_eq!(again.generation(), 2);
    }

    #[test]
    fn every_kind_of_tampering_is_untrusted() {
        let d = tempfile::tempdir().unwrap();
        let r = StateRoot::open(d.path(), Some(K));
        r.write("spaces.json", b"{\"a\":1}").unwrap();
        r.write("rules.json", b"[]").unwrap();
        // A changed record.
        fs::write(d.path().join("spaces.json"), b"{\"a\":2}").unwrap();
        // A deleted record.
        fs::remove_file(d.path().join("rules.json")).unwrap();
        // A planted record, never written by the engine.
        fs::write(d.path().join("keyring.json"), b"{}").unwrap();
        let r = StateRoot::open(d.path(), Some(K));
        assert!(matches!(r.read("spaces.json"), Record::Untrusted(Some(_))));
        assert_eq!(r.read("rules.json"), Record::Untrusted(None));
        assert!(matches!(r.read("keyring.json"), Record::Untrusted(Some(_))));
    }

    /// A record is trusted only with the right key and a root that is there and unchanged.
    #[test]
    fn another_key_a_missing_key_or_a_missing_root_trusts_nothing() {
        let d = tempfile::tempdir().unwrap();
        StateRoot::open(d.path(), Some(K))
            .write("spaces.json", b"{}")
            .unwrap();
        // Opened with someone else's key, or with no key at all.
        assert!(matches!(
            StateRoot::open(d.path(), Some([8u8; 32])).read("spaces.json"),
            Record::Untrusted(_)
        ));
        assert!(matches!(
            StateRoot::open(d.path(), None).read("spaces.json"),
            Record::Untrusted(_)
        ));
        // With the root deleted, the records left do not count as a fresh start.
        fs::remove_file(d.path().join(ROOT)).unwrap();
        assert!(matches!(
            StateRoot::open(d.path(), Some(K)).read("spaces.json"),
            Record::Untrusted(Some(_))
        ));
        // A root edited by hand.
        let d = tempfile::tempdir().unwrap();
        StateRoot::open(d.path(), Some(K))
            .write("spaces.json", b"{}")
            .unwrap();
        let mut f: serde_json::Value =
            serde_json::from_slice(&fs::read(d.path().join(ROOT)).unwrap()).unwrap();
        f["body"]["generation"] = 99.into();
        fs::write(d.path().join(ROOT), serde_json::to_vec(&f).unwrap()).unwrap();
        let r = StateRoot::open(d.path(), Some(K));
        assert!(!r.usable());
        assert!(matches!(r.read("spaces.json"), Record::Untrusted(_)));
    }

    #[test]
    fn hexadecimal_reads_back_or_not_at_all() {
        assert_eq!(
            unhex(&crate::hex(&[0, 0x0f, 0xf0, 255])),
            Some(vec![0, 15, 240, 255])
        );
        assert_eq!(unhex(""), Some(vec![]));
        for odd in ["0", "abc", "0g", "+1", "é"] {
            assert_eq!(unhex(odd), None, "{odd}");
        }
    }

    #[test]
    fn check_names_what_does_not_hold() {
        let d = tempfile::tempdir().unwrap();
        let r = StateRoot::open(d.path(), Some(K));
        r.write("spaces.json", b"{}").unwrap();
        r.write("rules.json", b"[]").unwrap();
        let c = r.check();
        assert!(c.sealed && c.failing.is_empty() && c.total == 2 && c.generation == 2);
        fs::write(d.path().join("rules.json"), b"[1]").unwrap();
        assert_eq!(r.check().failing, vec!["rules.json".to_string()]);
        // A root that doesn't verify makes the check of the root itself fail.
        let c = StateRoot::open(d.path(), Some([8u8; 32])).check();
        assert!(!c.sealed && c.failing == vec![ROOT.to_string()]);
        // A tag holds only for the same key, the same `what` and the same bytes.
        let t = r.tag("audit", b"x").unwrap();
        assert!(r.tag_holds("audit", b"x", &t));
        assert!(!r.tag_holds("audit", b"y", &t) && !r.tag_holds("other", b"x", &t));
        assert!(StateRoot::open(d.path(), None).tag("audit", b"x").is_none());
    }

    #[test]
    fn a_write_cut_short_completes_on_the_next_read() {
        let d = tempfile::tempdir().unwrap();
        let r = StateRoot::open(d.path(), Some(K));
        r.write("spaces.json", b"old").unwrap();
        // This is how the files are if the engine stops after sealing the new bytes into the root,
        // before the rename.
        fs::write(d.path().join("spaces.json.new"), b"new").unwrap();
        let mut body = r.body.lock().unwrap().clone().unwrap();
        body.records
            .insert("spaces.json".into(), seal(&K, "spaces.json", b"new"));
        r.write_root(&K, &body, Settled::Now).unwrap();
        let r = StateRoot::open(d.path(), Some(K));
        assert_eq!(r.read("spaces.json"), Record::Trusted(b"new".to_vec()));
        assert!(!d.path().join("spaces.json.new").exists());
    }

    /// Another app that reads the folder learns nothing from a record or a line of the log.
    #[test]
    fn a_record_can_not_be_read_without_the_key() {
        let d = tempfile::tempdir().unwrap();
        let r = StateRoot::open(d.path(), Some(K));
        r.write("spaces.json", b"{\"name\":\"Divorce\"}").unwrap();
        let stored = fs::read(d.path().join("spaces.json")).unwrap();
        assert!(is_encrypted(&stored));
        assert!(!stored.windows(7).any(|w| w == b"Divorce"));
        assert_eq!(
            StateRoot::open(d.path(), Some([8; 32])).read("spaces.json"),
            Record::Untrusted(None)
        );
        // The same text is never stored the same way twice.
        r.write("spaces.json", b"{\"name\":\"Divorce\"}").unwrap();
        assert_ne!(stored, fs::read(d.path().join("spaces.json")).unwrap());
        // One record can't stand in for another.
        fs::copy(d.path().join("spaces.json"), d.path().join("rules.json")).unwrap();
        assert_eq!(r.read("rules.json"), Record::Untrusted(None));
        let line = r.lock_line("log", b"{\"to\":\"Divorce\"}").unwrap();
        assert!(line.iter().all(u8::is_ascii_hexdigit));
        assert_eq!(r.open_line("log", &line).unwrap(), b"{\"to\":\"Divorce\"}");
        assert_eq!(
            r.open_line("log", &line[..line.len() - 20])
                .map(|l| l.len()),
            Some(6)
        );
        assert_eq!(r.open_line("other", &line), None);
    }

    /// One damaged byte costs that byte, and the seal notices it.
    #[test]
    fn a_damaged_record_is_still_there_to_be_put_at_its_safest() {
        let d = tempfile::tempdir().unwrap();
        let r = StateRoot::open(d.path(), Some(K));
        r.write("spaces.json", b"{\"name\":\"Work\"}").unwrap();
        let path = d.path().join("spaces.json");
        let mut stored = fs::read(&path).unwrap();
        *stored.last_mut().unwrap() ^= 1;
        fs::write(&path, stored).unwrap();
        let Record::Untrusted(Some(b)) = r.read("spaces.json") else {
            panic!("it is neither lost nor trusted")
        };
        assert!(b.starts_with(b"{\"name\":\"Work\""));
    }

    /// What 0.6.3 left plain is accepted by its seal, and encrypted. What was changed since is not
    /// touched.
    #[test]
    fn records_from_before_are_encrypted_and_a_changed_one_is_left() {
        let d = tempfile::tempdir().unwrap();
        let r = StateRoot::open(d.path(), Some(K));
        // Written as 0.6.3 did: plain, with the seal over the plain bytes.
        let mut body = Body::default();
        for (rel, text) in [("spaces.json", "{}"), ("rules.json", "[]")] {
            fs::write(d.path().join(rel), text).unwrap();
            body.records
                .insert(rel.into(), seal(&K, rel, text.as_bytes()));
        }
        r.write_root(&K, &body, Settled::Now).unwrap();
        fs::write(d.path().join("rules.json"), "[1]").unwrap();
        let r = StateRoot::open(d.path(), Some(K));
        assert_eq!(r.read("spaces.json"), Record::Trusted(b"{}".to_vec()));
        r.encrypt_old().unwrap();
        assert!(is_encrypted(
            &fs::read(d.path().join("spaces.json")).unwrap()
        ));
        assert_eq!(r.read("spaces.json"), Record::Trusted(b"{}".to_vec()));
        assert_eq!(fs::read(d.path().join("rules.json")).unwrap(), b"[1]");
        assert!(matches!(r.read("rules.json"), Record::Untrusted(_)));
    }

    /// Neither a name in another computer's root nor a link leads out of the folder, and one damaged
    /// record does not stop the others.
    #[test]
    fn taking_over_records_stays_in_the_folder_and_goes_past_a_damaged_one() {
        let d = tempfile::tempdir().unwrap();
        let (state, outside) = (d.path().join("state"), d.path().join("outside"));
        fs::create_dir(&state).unwrap();
        fs::write(&outside, b"private").unwrap();
        std::os::unix::fs::symlink(&outside, state.join("linked.json")).unwrap();
        std::os::unix::fs::symlink(&outside, state.join(crate::audit::LOG)).unwrap();
        std::os::unix::fs::symlink(d.path(), state.join("folder")).unwrap();
        let (old, new) = ([3u8; 32], [4u8; 32]);
        let put =
            |rel: &str, text: &[u8]| fs::write(state.join(rel), encrypt(&old, rel, text).unwrap());
        put(SPACES, b"{}").unwrap();
        put("rules.json", b"[]").unwrap();
        put("audit.json", b"{}").unwrap();
        let mut damaged = fs::read(state.join("audit.json")).unwrap();
        damaged[10] ^= 1;
        fs::write(state.join("audit.json"), &damaged).unwrap();
        fs::write(state.join("plain.json"), b"[1]").unwrap();
        let names: Vec<String> = [
            "../outside",
            "linked.json",
            "folder/outside",
            "/etc/hosts",
            "",
            "audit.json",
            "rules.json",
            "plain.json",
        ]
        .map(String::from)
        .into();
        assert!(
            rekey(&state, &names, &[&[9; 32]], &new).is_err(),
            "not the Spaces' key"
        );
        rekey(&state, &names, &[&old], &new).unwrap();
        // It may be begun again at any point.
        rekey(&state, &names, &[&old], &new).unwrap();
        for (rel, text) in [
            (SPACES, &b"{}"[..]),
            ("rules.json", b"[]"),
            ("plain.json", b"[1]"),
        ] {
            let stored = fs::read(state.join(rel)).unwrap();
            assert!(is_encrypted(&stored), "{rel}");
            assert_eq!(decrypt(&new, rel, stored).unwrap(), text, "{rel}");
        }
        assert_eq!(fs::read(state.join("audit.json")).unwrap(), damaged);
        assert_eq!(fs::read(&outside).unwrap(), b"private");
        assert!(fs::symlink_metadata(state.join(crate::audit::LOG))
            .unwrap()
            .is_symlink());
    }

    /// A place outside the folder, for tests.
    #[derive(Default)]
    struct Kept(Mutex<Option<String>>);
    impl Outside for Kept {
        fn read(&self) -> Result<Option<String>, sealedoff_hypervisor::PlatformError> {
            Ok(self.0.lock().unwrap().clone())
        }
        fn write(&self, text: &str) -> Result<(), sealedoff_hypervisor::PlatformError> {
            *self.0.lock().unwrap() = Some(text.into());
            Ok(())
        }
    }

    /// An older copy of the whole folder has seals that hold, and is still not trusted.
    #[test]
    fn older_records_put_back_are_noticed() {
        let d = tempfile::tempdir().unwrap();
        let kept = std::sync::Arc::new(Kept::default());
        let open = || {
            StateRoot::open_newest(
                d.path(),
                Some(zeroize::Zeroizing::new(K)),
                Some(kept.clone()),
            )
        };
        let files = [ROOT, "rules.json"].map(|f| d.path().join(f));
        // A root from before 0.7.0 has no id. It is accepted while nothing is kept outside.
        let mut old = Body::default();
        fs::write(&files[1], "[0]").unwrap();
        old.records
            .insert("rules.json".into(), seal(&K, "rules.json", b"[0]"));
        open().write_root(&K, &old, Settled::Now).unwrap();
        let before = files.each_ref().map(|f| fs::read(f).unwrap());
        let r = open();
        assert_eq!(r.read("rules.json"), Record::Trusted(b"[0]".to_vec()));
        r.write("rules.json", b"[1]").unwrap();
        let first = files.each_ref().map(|f| fs::read(f).unwrap());
        r.write("rules.json", b"[2]").unwrap();
        assert_eq!(open().read("rules.json"), Record::Trusted(b"[2]".to_vec()));
        for copy in [&before, &first] {
            let now = files.each_ref().map(|f| fs::read(f).unwrap());
            files
                .iter()
                .zip(copy)
                .for_each(|(f, b)| fs::write(f, b).unwrap());
            assert!(!open().usable());
            assert!(matches!(
                open().read("rules.json"),
                Record::Untrusted(Some(_))
            ));
            files
                .iter()
                .zip(&now)
                .for_each(|(f, b)| fs::write(f, b).unwrap());
            assert!(open().usable());
        }
        // Removing what is kept outside does not help either, once the root says that there is some.
        let was = kept.0.lock().unwrap().take();
        assert!(!open().usable());
        *kept.0.lock().unwrap() = was;
        // A crash before the count was kept leaves a newer root, which is fine.
        let r = open();
        r.write_in_order("rules.json", b"[3]").unwrap();
        assert_eq!(open().read("rules.json"), Record::Trusted(b"[3]".to_vec()));
        // Whoever starts again with an empty folder is not held to the old count, and the old folder
        // is no longer accepted then.
        files.iter().for_each(|f| fs::remove_file(f).unwrap());
        open().write("rules.json", b"[]").unwrap();
        assert_eq!(open().read("rules.json"), Record::Trusted(b"[]".to_vec()));
        files
            .iter()
            .zip(&first)
            .for_each(|(f, b)| fs::write(f, b).unwrap());
        assert!(!open().usable());
    }
}
