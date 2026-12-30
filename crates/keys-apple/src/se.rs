// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The key store on the Secure Enclave: wraps and unwraps Space keys, and computes the key that
//! seals the engine's records.
//!
//! What is on disk is not trusted. The chip's key is stored as a blob that only this Mac's chip can
//! use. A key file from another Mac is put aside, and a key that would open without the user is
//! refused. The key for the records is never stored: the chip computes it anew each time the app
//! starts.
//!
//! How it works:
//! 1. [`SecureEnclaveKeyStore::open`] reads the key file, or makes a key for a new state folder.
//! 2. [`KeyStore::wrap`] encrypts a Space's key with the public key, and [`KeyStore::unwrap`] has
//!    the chip decrypt it, after Touch ID.
//! 3. Every call to the Swift side goes through [`call`], which gives it a buffer for the answer.
//!    An answer may be a Space's key, so the buffer is wiped afterwards.
//!
//! Where it fits:
//! - The engine uses it as its `KeyStore`: `keybind.rs` for Space keys, `opening.rs` for Touch ID
//!   periods, and `load.rs` for the records' key.
//! - `se.swift` is the other half, with every call to Apple's frameworks. The numbers in [`code`],
//!   [`Presence`] and [`needs`] are written there too, and must be changed in both.

use sealedoff_hypervisor::{KeyStore, PlatformError};
use std::ffi::CString;
use std::path::Path;
use zeroize::Zeroizing;

// Defined in `se.swift`. Each function reads only as many bytes as the length it is given, and
// keeps no pointer after it returns. It writes no more to `out` than `len` says, and then sets
// `len` to the length of its answer.
extern "C" {
    fn sose_create(presence: i32, out: *mut u8, len: *mut usize) -> i32;
    fn sose_public(blob: *const u8, blob_len: usize, out: *mut u8, len: *mut usize) -> i32;
    fn sose_wrap(
        pub_: *const u8,
        pub_len: usize,
        secret: *const u8,
        secret_len: usize,
        out: *mut u8,
        len: *mut usize,
    ) -> i32;
    fn sose_unwrap(
        blob: *const u8,
        blob_len: usize,
        reason: *const std::ffi::c_char,
        session: i32,
        wrapped: *const u8,
        wrapped_len: usize,
        out: *mut u8,
        len: *mut usize,
    ) -> i32;
    fn sose_records_key(
        blob: *const u8,
        blob_len: usize,
        reason: *const std::ffi::c_char,
        out: *mut u8,
        len: *mut usize,
    ) -> i32;
    fn sose_needs_person(blob: *const u8, blob_len: usize) -> i32;
    fn sose_end_session();
    fn sose_biometry() -> i32;
    fn sose_outside_right() -> i32;
    fn sose_outside_read(account: *const std::ffi::c_char, out: *mut u8, len: *mut usize) -> i32;
    fn sose_outside_write(account: *const std::ffi::c_char, text: *const u8, count: usize) -> i32;
}

/// What a call returns (`Code` in `se.swift`). Any other number is an error of Apple's frameworks.
mod code {
    pub const OK: i32 = 0;
    pub const NO_ENCLAVE: i32 = -1;
    /// The key did not open, and nobody cancelled.
    pub const REFUSED: i32 = -5;
    pub const CANCELLED: i32 = -6;
    pub const LOCKED_OUT: i32 = -7;
    pub const ANOTHER_MACS: i32 = -8;
}

/// Whom a new key asks for (`Presence` in `se.swift`).
#[repr(i32)]
#[derive(Clone, Copy)]
pub(crate) enum Presence {
    /// Nobody. Only for tests.
    Nobody = 0,
    /// Touch ID or the Mac's password.
    Person = 1,
    /// Touch ID with a fingerprint that is enrolled when the key is made.
    FingersNow = 2,
}

/// Whom a stored key asks for (`Needs` in `se.swift`).
mod needs {
    pub const NOBODY: i32 = 0;
    pub const PERSON: i32 = 1;
    pub const ANOTHER_MAC: i32 = 2;
}

/// The size of the buffer for an answer, in bytes. A longer answer is an error and is never cut.
const ROOM: usize = 1024;

/// Calls a function of the Swift side and returns its answer. `what` names the call in an error.
///
/// `f` is given a buffer and a place for the length, and returns the function's result. It must
/// write no more than the length it is given. The answer may be a Space's key, so the buffer is
/// wiped here, and the copy is wiped when the caller drops it.
pub(crate) fn call(
    what: &str,
    f: impl FnOnce(*mut u8, *mut usize) -> i32,
) -> Result<Zeroizing<Vec<u8>>, PlatformError> {
    let mut buf = Zeroizing::new([0u8; ROOM]);
    let mut len = buf.len();
    match f(buf.as_mut_ptr(), &mut len) {
        code::OK => match buf.get(..len) {
            Some(b) => Ok(Zeroizing::new(b.to_vec())),
            None => Err(PlatformError::Backend(format!(
                "Secure Enclave {what} answered with {len} bytes"
            ))),
        },
        code::NO_ENCLAVE => Err(PlatformError::Backend(
            "this Mac has no Secure Enclave".into(),
        )),
        code::REFUSED => Err(PlatformError::Locked),
        code::CANCELLED => Err(PlatformError::Cancelled),
        code::LOCKED_OUT => Err(PlatformError::BiometryLockout),
        rc => Err(PlatformError::Backend(format!(
            "Secure Enclave {what} failed ({rc})"
        ))),
    }
}

/// Makes a new Secure Enclave key and returns its blob.
pub(crate) fn new_key(presence: Presence) -> Result<Vec<u8>, PlatformError> {
    // SAFETY: `o` and `l` are the buffer and its length from `call`.
    let blob = call("create", |o, l| unsafe {
        sose_create(presence as i32, o, l)
    })?;
    Ok(blob.to_vec())
}

/// Returns the public half of the stored key `blob`. Asks the user nothing.
pub(crate) fn public_of(blob: &[u8]) -> Result<Vec<u8>, PlatformError> {
    // SAFETY: the pointer is passed with the length of its own slice, and `o` and `l` are from
    // `call`.
    let public = call("public key", |o, l| unsafe {
        sose_public(blob.as_ptr(), blob.len(), o, l)
    })?;
    Ok(public.to_vec())
}

/// Encrypts `secret` for the key whose public half is `public`. Asks the user nothing.
pub(crate) fn wrap_for(public: &[u8], secret: &[u8]) -> Result<Vec<u8>, PlatformError> {
    // SAFETY: each pointer is passed with the length of its own slice, and `o` and `l` are from
    // `call`.
    let wrapped = call("wrap", |o, l| unsafe {
        sose_wrap(
            public.as_ptr(),
            public.len(),
            secret.as_ptr(),
            secret.len(),
            o,
            l,
        )
    })?;
    Ok(wrapped.to_vec())
}

/// Returns whom the stored key `blob` asks for: one of [`needs`]. Shows no prompt.
fn who_it_needs(blob: &[u8]) -> i32 {
    // SAFETY: the pointer is passed with the length of its own slice.
    unsafe { sose_needs_person(blob.as_ptr(), blob.len()) }
}

/// Returns whether the stored key `blob` works on this Mac, and only with the user there.
pub(crate) fn needs_its_person(blob: &[u8]) -> bool {
    who_it_needs(blob) == needs::PERSON
}

/// A Secure Enclave key of this Mac: its blob and its public half.
#[derive(Clone)]
struct Key {
    blob: Vec<u8>,
    public: Vec<u8>,
}

impl Key {
    /// Returns the key whose blob is `blob`, or `None` if another Mac's chip made it. Fails if the
    /// key would open without the user although `user_presence` is asked for. `name` is the file's
    /// name, for that error.
    ///
    /// The chip is asked first, because CryptoKit ends the process on some keys that this chip
    /// can't use.
    fn load(blob: Vec<u8>, name: &str, user_presence: bool) -> Result<Option<Self>, PlatformError> {
        match who_it_needs(&blob) {
            needs::ANOTHER_MAC => return Ok(None),
            // Another program may have put this key in the place of the real one. Nothing is
            // wrapped or sealed with it, and the records stay as they are.
            needs::NOBODY if user_presence => {
                return Err(PlatformError::Backend(format!(
                    "{name} is not a key that asks for Touch ID: refused"
                )))
            }
            _ => {}
        }
        let public = public_of(&blob)?;
        Ok(Some(Self { blob, public }))
    }
}

/// The Mac's [`KeyStore`], for one state folder.
pub struct SecureEnclaveKeyStore {
    /// `None` while the folder's key is another Mac's, until [`KeyStore::start_here`].
    key: std::sync::RwLock<Option<Key>>,
    /// The state folder, in which the key file is.
    dir: std::path::PathBuf,
    /// Whether unwrapping asks for Touch ID. Off only in tests.
    presence: bool,
}

/// Makes a Secure Enclave key and saves its blob at `path`. Returns the blob.
fn create(path: &Path, user_presence: bool) -> Result<Vec<u8>, PlatformError> {
    let b = new_key(match user_presence {
        true => Presence::Person,
        false => Presence::Nobody,
    })?;
    write_private(path, &b)?;
    Ok(b)
}

/// Returns the name of the key file. A key that needs no Touch ID (tests) has a file of its own, so
/// that it is never loaded where Touch ID is expected.
fn file_name(user_presence: bool) -> &'static str {
    if user_presence {
        "secure-enclave.key"
    } else {
        "secure-enclave-no-presence.key"
    }
}

/// Writes `bytes` to a new file at `path` that only this user can read.
fn write_private(path: &Path, bytes: &[u8]) -> Result<(), PlatformError> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let backend = |e: std::io::Error| PlatformError::Backend(e.to_string());
    let tmp = path.with_extension("tmp");
    // A temporary file may be left from a write that was cut short.
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(backend)?;
    f.write_all(bytes).map_err(backend)?;
    // The bytes must be on the disk before the file gets its name. Otherwise a power cut could
    // leave an empty key, which would be taken for another Mac's.
    f.sync_all().map_err(backend)?;
    std::fs::rename(&tmp, path).map_err(backend)
}

impl SecureEnclaveKeyStore {
    /// Opens the key store of the state folder `dir`, and makes the key at the first use.
    /// `user_presence` says whether unwrapping asks for Touch ID; it is off only in tests.
    ///
    /// A folder with sealed records but no key, or with a key of another chip, came from another
    /// Mac. No key is made for it until [`KeyStore::start_here`].
    pub fn open(dir: &Path, user_presence: bool) -> Result<Self, PlatformError> {
        let name = file_name(user_presence);
        let path = dir.join(name);
        let key = match std::fs::read(&path) {
            Ok(blob) => Key::load(blob, name, user_presence)?,
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                return Err(PlatformError::Backend(format!("{name}: {e}")))
            }
            Err(_) if dir.join("state.root").exists() => None,
            Err(_) => Key::load(create(&path, user_presence)?, name, user_presence)?,
        };
        Ok(Self {
            key: std::sync::RwLock::new(key),
            dir: dir.to_path_buf(),
            presence: user_presence,
        })
    }

    /// Returns the key, or an error if it is another Mac's.
    fn key(&self) -> Result<Key, PlatformError> {
        self.key
            .read()
            .unwrap()
            .clone()
            .ok_or_else(|| PlatformError::Backend("this key was made by another Mac".into()))
    }
}

/// The text in the Mac's keychain for the state folder. Only a build that is signed with a right to
/// the keychain keeps one; any other has none.
struct InKeychain(CString);

impl sealedoff_hypervisor::Outside for InKeychain {
    fn read(&self) -> Result<Option<String>, PlatformError> {
        // SAFETY: the name ends in a NUL and outlives the call, and `o` and `l` are from `call`.
        let b = call("keychain", |o, l| unsafe {
            sose_outside_read(self.0.as_ptr(), o, l)
        })?;
        Ok((!b.is_empty()).then(|| String::from_utf8_lossy(&b).into_owned()))
    }

    fn write(&self, text: &str) -> Result<(), PlatformError> {
        // SAFETY: the name ends in a NUL, and the text is passed with its own length. Both outlive the
        // call.
        match unsafe { sose_outside_write(self.0.as_ptr(), text.as_ptr(), text.len()) } {
            code::OK => Ok(()),
            n => Err(PlatformError::Backend(format!(
                "the keychain refused ({n})"
            ))),
        }
    }
}

impl KeyStore for SecureEnclaveKeyStore {
    fn label(&self) -> &'static str {
        "secure-enclave"
    }

    fn made_elsewhere(&self) -> bool {
        self.key.read().unwrap().is_none()
    }

    /// Puts another Mac's key file aside and makes a key for this Mac. Does nothing if the key is
    /// this Mac's already.
    fn start_here(&self) -> Result<(), PlatformError> {
        let mut key = self.key.write().unwrap();
        if key.is_some() {
            return Ok(());
        }
        let name = file_name(self.presence);
        let path = self.dir.join(name);
        // Try the stored key once more. If this chip can use it after all, it stays.
        if let Some(k) = std::fs::read(&path)
            .ok()
            .and_then(|b| Key::load(b, name, self.presence).ok().flatten())
        {
            *key = Some(k);
            return Ok(());
        }
        if path.exists() {
            // The old file is renamed and not deleted. On the Mac that made it, it still opens
            // everything.
            let aside = (1..)
                .map(|n| self.dir.join(format!("{name}.other-{n}")))
                .find(|p| !p.exists())
                .expect("a free name");
            std::fs::rename(&path, aside).map_err(|e| PlatformError::Backend(e.to_string()))?;
        }
        *key = Key::load(create(&path, self.presence)?, name, self.presence)?;
        match *key {
            Some(_) => Ok(()),
            None => Err(PlatformError::Backend(
                "this Mac's chip doesn't take its own new key".into(),
            )),
        }
    }

    fn outside(&self) -> Option<std::sync::Arc<dyn sealedoff_hypervisor::Outside>> {
        // A released engine has one state folder, wherever the user's home is.
        let name = c"state".to_owned();
        // SAFETY: the call takes nothing.
        let right = unsafe { sose_outside_right() } == 1;
        right.then(|| std::sync::Arc::new(InKeychain(name)) as _)
    }

    /// Returns the key that seals the engine's records. The Secure Enclave computes it from its own
    /// key, so only this Mac can, and only after Touch ID.
    ///
    /// It is never stored, not even wrapped: anyone can wrap a key with the public half, so a
    /// wrapped key on the disk would prove nothing.
    fn integrity_key(&self) -> Result<Zeroizing<[u8; 32]>, PlatformError> {
        let reason = sealedoff_words::Words::load().t("touch.records", &[]);
        let reason = CString::new(reason.replace('\0', " ")).unwrap_or_default();
        let blob = self.key()?.blob;
        let mut elsewhere = false;
        let raw = call("records key", |o, l| {
            // SAFETY: the pointer is passed with the length of its own slice, `reason` ends in a
            // NUL and outlives the call, and `o` and `l` are from `call`.
            let rc = unsafe { sose_records_key(blob.as_ptr(), blob.len(), reason.as_ptr(), o, l) };
            elsewhere = rc == code::ANOTHER_MACS;
            rc
        });
        // The key asked for the user as this Mac's would, but the chip can't use it.
        if elsewhere {
            *self.key.write().unwrap() = None;
        }
        let raw = raw?;
        <[u8; 32]>::try_from(raw.as_slice())
            .map(Zeroizing::new)
            .map_err(|_| PlatformError::Backend("a damaged integrity key".into()))
    }

    fn wrap(&self, key: &[u8]) -> Result<Vec<u8>, PlatformError> {
        wrap_for(&self.key()?.public, key)
    }

    fn unwrap(&self, wrapped: &[u8], reason: &str) -> Result<Zeroizing<Vec<u8>>, PlatformError> {
        unwrap_with(&self.key()?.blob, wrapped, reason, false)
    }

    fn unwrap_in_session(
        &self,
        wrapped: &[u8],
        reason: &str,
    ) -> Result<Zeroizing<Vec<u8>>, PlatformError> {
        unwrap_with(&self.key()?.blob, wrapped, reason, true)
    }

    fn end_session(&self) {
        // SAFETY: the call takes nothing, and the Swift side locks what it changes.
        unsafe { sose_end_session() }
    }

    fn biometry(&self) -> bool {
        // SAFETY: the call takes nothing, and only asks the Mac.
        self.presence && unsafe { sose_biometry() } == 1
    }

    /// Makes the key of a Touch ID period, which only the fingerprints enrolled now can open.
    /// Returns its blob.
    fn new_period_key(&self) -> Result<Vec<u8>, PlatformError> {
        if !self.presence {
            return new_key(Presence::Nobody);
        }
        let key = new_key(Presence::FingersNow)?;
        // The chip confirms that the key asks for Touch ID before any Space's key is wrapped for
        // it.
        if !needs_its_person(&key) {
            return Err(PlatformError::Backend(
                "a new period key does not ask for Touch ID: refused".into(),
            ));
        }
        Ok(key)
    }

    fn period_wrap(&self, period: &[u8], key: &[u8]) -> Result<Vec<u8>, PlatformError> {
        let public = public_of(period).map_err(|_| PlatformError::KeyGone)?;
        wrap_for(&public, key)
    }

    fn period_unwrap(
        &self,
        period: &[u8],
        wrapped: &[u8],
        reason: &str,
    ) -> Result<Zeroizing<Vec<u8>>, PlatformError> {
        // Any failure except a cancel or a lockout means that the fingerprints have changed or the
        // key is gone.
        match unwrap_with(period, wrapped, reason, false) {
            Err(PlatformError::Locked) | Err(PlatformError::Backend(_)) => {
                Err(PlatformError::KeyGone)
            }
            r => r,
        }
    }
}

/// Has the chip decrypt `wrapped` with the key `blob`, with the sentence `reason` in the Touch ID
/// prompt. With `session`, one authentication serves every call until the session ends.
fn unwrap_with(
    blob: &[u8],
    wrapped: &[u8],
    reason: &str,
    session: bool,
) -> Result<Zeroizing<Vec<u8>>, PlatformError> {
    let reason = CString::new(reason.replace('\0', " ")).unwrap_or_default();
    // SAFETY: each pointer is passed with the length of its own slice, `reason` ends in a NUL and
    // outlives the call, and `o` and `l` are from `call`.
    call("unwrap", |o, l| unsafe {
        sose_unwrap(
            blob.as_ptr(),
            blob.len(),
            reason.as_ptr(),
            session as i32,
            wrapped.as_ptr(),
            wrapped.len(),
            o,
            l,
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A number that stands for no kind of [`Presence`] makes no key. It must not make one that
    /// asks nobody.
    #[test]
    fn a_key_for_nobody_known_is_not_made() {
        for presence in [-1, 3, i32::MAX] {
            // SAFETY: `o` and `l` are the buffer and its length from `call`.
            let made = call("create", |o, l| unsafe { sose_create(presence, o, l) });
            assert!(matches!(made, Err(PlatformError::Backend(_))));
        }
    }

    /// An answer that claims to be longer than its buffer is an error, not an empty or a cut key.
    #[test]
    fn an_answer_longer_than_its_room_is_refused() {
        // SAFETY: `l` is the length that `call` passed.
        let got = call("test", |_, l| unsafe {
            *l = ROOM + 1;
            code::OK
        });
        assert!(matches!(got, Err(PlatformError::Backend(_))));
    }
}
