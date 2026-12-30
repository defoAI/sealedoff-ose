// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps the master password and the recovery key (requirements SE-2 and SE-5), and a Space's own
//! password (SE-7).
//!
//! Touch ID opens Space keys through the Secure Enclave. When it can't (no Touch ID, a new Mac, a
//! reset Secure Enclave), the master password or the recovery key must open them. In this code, and
//! in the files it writes, the master password is called the *passphrase*.
//!
//! There is no copy in a cloud and no other way in (SE-5): if both the passphrase and the recovery
//! key are lost, the data is lost.
//!
//! How it works:
//! 1. The first run makes one X25519 key pair, the *fallback* key, and a **recovery key** to print.
//!    The private half is sealed twice: under the passphrase (Argon2id) and under the recovery key
//!    (HKDF).
//! 2. A new Space's key is wrapped to the fallback *public* key. That needs no prompt and no
//!    passphrase.
//! 3. Without Touch ID, the passphrase or the recovery key opens the private half, which then
//!    unwraps the Space's key.
//!
//! A wrapped Space key does not say which Space it is for, and anyone can make one, since that
//! takes only the public key. So the engine puts the Space's id in front of the key before it is
//! wrapped, and checks it after unwrapping: a wrapped key put in the place of another Space's opens
//! nothing. [`OwnPassword`] is told its Space, and authenticates the id in its seal instead.
//!
//! Where it fits:
//! - Used by the engine: `keybind.rs` and `keyring.rs` for the fallback key, `opening.rs` for a
//!   Space's own password, `getback.rs` for a state folder from another Mac.
//! - Keys in the Secure Enclave are in `crates/keys-apple`.

#![forbid(unsafe_code)]

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;
use unicode_normalization::UnicodeNormalization;
use unicode_segmentation::UnicodeSegmentation;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

/// Authenticated with every wrapped Space key, so that it can't be taken for anything else.
const AAD_WRAP: &[u8] = b"sealedoff space key v1";

/// The fewest characters in a passphrase: once someone has a copy of the state folder, it is what
/// stands between them and every Space key. Four ordinary words are longer than this.
pub const MIN_PASSPHRASE: usize = 12;
/// Authenticated with the sealed fallback private key, for the same reason.
const AAD_SEAL: &[u8] = b"sealedoff fallback key v1";

/// Spells a password in one way, whatever keyboard it was typed on.
///
/// Unicode NFKC makes *é* one character whether it was typed as one or two, and a full-width *Ａ* an
/// *A*; every kind of space becomes a plain one. Nothing else changes: capitals count, and nothing
/// is trimmed. `spacefile::seal` has its own copy of this rule, because it is under another
/// licence, and a test checks that the two agree.
pub fn spelled(typed: &str) -> Zeroizing<String> {
    // Room for the longest result any character can give: a string that has to grow leaves copies
    // in memory.
    let mut one = Zeroizing::new(String::with_capacity(typed.len() * 11));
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

/// Counts the characters a person sees in a password: an emoji made of several parts counts as one.
pub fn length(typed: &str) -> usize {
    typed.graphemes(true).count()
}

/// Why a keyring did not open, or could not be made.
#[derive(Debug, thiserror::Error)]
pub enum KeyringError {
    #[error("wrong passphrase or recovery key")]
    WrongSecret,
    #[error("that recovery key has a typo (its checksum does not match)")]
    RecoveryTypo,
    #[error("a recovery key is letters A to Z and digits; these are letters of another alphabet")]
    RecoveryLetters,
    #[error("the password is too short: a master password needs {MIN_PASSPHRASE} characters, a Space's own {MIN_OWN_PASSWORD}")]
    WeakPassphrase,
    #[error("damaged key data")]
    Damaged,
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error("no randomness from the OS: {0}")]
    Random(String),
}

/// Returns random bytes that are not secret: a nonce or a salt.
fn random<const N: usize>() -> Result<[u8; N], KeyringError> {
    Ok(*random_secret()?)
}

/// Returns random bytes for a key, which are wiped from memory when they are dropped.
fn random_secret<const N: usize>() -> Result<Zeroizing<[u8; N]>, KeyringError> {
    let mut b = Zeroizing::new([0u8; N]);
    getrandom::fill(&mut *b).map_err(|e| KeyringError::Random(e.to_string()))?;
    Ok(b)
}

/// Encrypts with AES-256-GCM. The result starts with the random nonce.
fn seal(key: &[u8; 32], plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>, KeyringError> {
    let nonce: [u8; 12] = random()?;
    let cipher = Aes256Gcm::new(key.into());
    let mut out = nonce.to_vec();
    out.extend(
        cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .map_err(|_| KeyringError::Damaged)?,
    );
    Ok(out)
}

/// Decrypts what [`seal`] made. Fails with [`KeyringError::WrongSecret`] if the key or `aad` is not
/// the one it was sealed with.
fn open(key: &[u8; 32], sealed: &[u8], aad: &[u8]) -> Result<Zeroizing<Vec<u8>>, KeyringError> {
    if sealed.len() < 12 + 16 {
        return Err(KeyringError::Damaged);
    }
    let cipher = Aes256Gcm::new(key.into());
    cipher
        .decrypt(
            Nonce::from_slice(&sealed[..12]),
            Payload {
                msg: &sealed[12..],
                aad,
            },
        )
        .map(Zeroizing::new)
        .map_err(|_| KeyringError::WrongSecret)
}

/// Derives a 32-byte key from `ikm` with HKDF-SHA-256.
fn hkdf32(ikm: &[u8], salt: &[u8], info: &[u8]) -> Zeroizing<[u8; 32]> {
    let mut out = Zeroizing::new([0u8; 32]);
    Hkdf::<Sha256>::new(Some(salt), ikm)
        .expand(info, &mut *out)
        .expect("32 bytes");
    out
}

/// The printed recovery key: 20 random bytes and a 2-byte checksum, in base32 (RFC 4648, no
/// padding), in 9 groups of four for writing down: `ABCD-EFGH-…`.
pub struct RecoveryKey(Zeroizing<[u8; 20]>);

impl RecoveryKey {
    /// Makes a new random recovery key.
    fn generate() -> Result<Self, KeyringError> {
        random_secret().map(Self)
    }

    /// Returns the key as text, for the page that shows it. Show it once and never store it.
    pub fn display(&self) -> Zeroizing<String> {
        let mut bytes = Zeroizing::new([0u8; 22]);
        bytes[..20].copy_from_slice(&*self.0);
        bytes[20..].copy_from_slice(&Sha256::digest(self.0.as_slice())[..2]);
        let text = Zeroizing::new(data_encoding::BASE32_NOPAD.encode(&*bytes));
        // Room for all of it: a string that has to grow leaves copies in memory.
        let mut shown = Zeroizing::new(String::with_capacity(text.len() * 2));
        for (i, c) in text.chars().enumerate() {
            if i > 0 && i % 4 == 0 {
                shown.push('-');
            }
            shown.push(c);
        }
        shown
    }

    /// Reads what the user typed. Case, spaces and dashes do not matter, and full-width letters and
    /// digits are accepted. A typo is found by the checksum, and letters of another alphabet have
    /// an error of their own.
    pub fn parse(typed: &str) -> Result<Self, KeyringError> {
        let mut clean = Zeroizing::new(String::with_capacity(typed.len() * 11));
        for c in typed.nfkd().flat_map(char::to_uppercase) {
            if c.is_ascii_alphanumeric() {
                clean.push(c);
            } else if c.is_alphabetic() {
                return Err(KeyringError::RecoveryLetters);
            }
        }
        let bytes = data_encoding::BASE32_NOPAD
            .decode(clean.as_bytes())
            .map(Zeroizing::new)
            .map_err(|_| KeyringError::RecoveryTypo)?;
        if bytes.len() != 22 || Sha256::digest(&bytes[..20])[..2] != bytes[20..] {
            return Err(KeyringError::RecoveryTypo);
        }
        let mut k = Zeroizing::new([0u8; 20]);
        k.copy_from_slice(&bytes[..20]);
        Ok(Self(k))
    }

    /// Derives the key that seals the fallback private key under this recovery key.
    fn kek(&self, salt: &[u8]) -> Zeroizing<[u8; 32]> {
        hkdf32(&*self.0, salt, b"sealedoff recovery")
    }
}

/// Argon2id parameters. They are stored with what they seal, so that new keyrings can use stronger
/// ones while old keyrings still open.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KdfParams {
    /// The memory one guess needs, in KiB.
    pub memory_kib: u32,
    /// How many passes are made over that memory.
    pub iterations: u32,
    /// How many lanes the memory is divided into.
    pub parallelism: u32,
}

impl KdfParams {
    /// Returns these settings, with each one raised to `floor`'s if it is lower.
    pub fn at_least(self, floor: KdfParams) -> Self {
        Self {
            memory_kib: self.memory_kib.max(floor.memory_kib),
            iterations: self.iterations.max(floor.iterations),
            parallelism: self.parallelism.max(floor.parallelism),
        }
    }

    /// Returns the settings for the master password: 64 MiB and 3 passes. One guess takes 87 ms on
    /// an M2.
    pub fn standard() -> Self {
        Self {
            memory_kib: 64 * 1024,
            iterations: 3,
            parallelism: 1,
        }
    }

    /// Returns the settings for a Space's own password: 256 MiB and 4 passes. These are heavier
    /// because that password is all that stands between the Space and someone with a copy of the
    /// state folder.
    pub fn own() -> Self {
        Self {
            memory_kib: 256 * 1024,
            iterations: 4,
            parallelism: 1,
        }
    }

    /// The most a stored record may ask for. Whoever can write in the state folder can change these
    /// numbers. SealedOff never writes larger ones, and following them would use up the Mac's
    /// memory at the next password and end the app.
    const MOST: KdfParams = KdfParams {
        memory_kib: 1024 * 1024,
        iterations: 16,
        parallelism: 4,
    };

    /// Derives a key from a passphrase with Argon2id. Fails if the settings ask for more than
    /// [`Self::MOST`].
    fn derive(&self, passphrase: &str, salt: &[u8]) -> Result<Zeroizing<[u8; 32]>, KeyringError> {
        if self.memory_kib > Self::MOST.memory_kib
            || self.iterations > Self::MOST.iterations
            || self.parallelism > Self::MOST.parallelism
        {
            return Err(KeyringError::Damaged);
        }
        let params =
            argon2::Params::new(self.memory_kib, self.iterations, self.parallelism, Some(32))
                .map_err(|_| KeyringError::Damaged)?;
        let a = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
        let mut out = Zeroizing::new([0u8; 32]);
        a.hash_password_into(passphrase.as_bytes(), salt, &mut *out)
            .map_err(|_| KeyringError::Damaged)?;
        Ok(out)
    }
}

/// Whether the user has kept the recovery key, as they told SealedOff. Where they keep it is not
/// recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kept {
    /// A keyring from an earlier version, which only had a box to tick and recorded no date.
    #[default]
    Before,
    /// The user put it off, so the master password is the only way back in.
    Later,
    /// The user said that they kept it, at this time in seconds since 1970.
    At(u64),
}

/// The file `keyring.json`: the fallback public key, and its private key sealed in two ways.
#[derive(Clone, Serialize, Deserialize)]
pub struct Keyring {
    /// The key that Space keys are wrapped to.
    public: [u8; 32],
    /// The salt for the passphrase and the recovery key.
    salt: [u8; 16],
    /// The Argon2id settings for the passphrase.
    kdf: KdfParams,
    /// The private key, sealed under the passphrase.
    by_passphrase: Vec<u8>,
    /// The private key, sealed under the recovery key.
    by_recovery: Vec<u8>,
    /// Whether the user has kept the recovery key.
    #[serde(default)]
    kept: Kept,
    /// The private key sealed under a new recovery key that the user has not yet confirmed as kept.
    /// Until they do, both recovery keys open this keyring, since the old one may be the only one
    /// they have.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    next_recovery: Option<Vec<u8>>,
}

/// The opened fallback private key, which is wiped from memory when it is dropped.
pub struct Fallback(StaticSecret);

impl Keyring {
    /// Makes the keyring at the first run: a new fallback key, sealed under `passphrase` and under
    /// a new recovery key. The recovery key is returned so that it can be shown once.
    pub fn setup(passphrase: &str, kdf: KdfParams) -> Result<(Self, RecoveryKey), KeyringError> {
        if length(passphrase) < MIN_PASSPHRASE {
            return Err(KeyringError::WeakPassphrase);
        }
        let secret = StaticSecret::from(*random_secret()?);
        let public = PublicKey::from(&secret).to_bytes();
        let salt: [u8; 16] = random()?;
        let recovery = RecoveryKey::generate()?;
        let sk = Zeroizing::new(secret.to_bytes());
        let ring = Self {
            public,
            salt,
            by_passphrase: seal(&*kdf.derive(&spelled(passphrase), &salt)?, &*sk, AAD_SEAL)?,
            by_recovery: seal(&recovery.kek(&salt), &*sk, AAD_SEAL)?,
            kdf,
            kept: Kept::Later,
            next_recovery: None,
        };
        Ok((ring, recovery))
    }

    /// Saves the keyring in `dir`, completely or not at all: it is written to a second file, which
    /// then replaces the old one.
    pub fn save(&self, dir: &Path) -> Result<(), KeyringError> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let tmp = dir.join("keyring.json.tmp");
        let _ = std::fs::remove_file(&tmp);
        // Only this user can read the file. Its keys are sealed, but nobody else needs the salt or
        // something to test guesses on.
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(&serde_json::to_vec_pretty(self).map_err(|_| KeyringError::Damaged)?)?;
        f.sync_all()?;
        std::fs::rename(tmp, dir.join("keyring.json"))?;
        Ok(())
    }

    /// Reads the keyring in `dir`. Fails with [`KeyringError::Damaged`] if the file is not a
    /// keyring.
    pub fn load(dir: &Path) -> Result<Self, KeyringError> {
        serde_json::from_slice(&std::fs::read(dir.join("keyring.json"))?)
            .map_err(|_| KeyringError::Damaged)
    }

    /// Wraps a Space key to the fallback public key (ephemeral X25519, HKDF, AES-GCM). Asks the
    /// user nothing. `space_key` must already start with its Space's id (see the top of this file).
    pub fn wrap(&self, space_key: &[u8]) -> Result<Vec<u8>, KeyringError> {
        let eph = StaticSecret::from(*random_secret()?);
        let eph_pub = PublicKey::from(&eph);
        let shared = eph.diffie_hellman(&PublicKey::from(self.public));
        let kek = hkdf32(shared.as_bytes(), eph_pub.as_bytes(), AAD_WRAP);
        let mut out = eph_pub.as_bytes().to_vec();
        out.extend(seal(&kek, space_key, AAD_WRAP)?);
        Ok(out)
    }

    /// Opens the fallback key with the master password.
    pub fn open_with_passphrase(&self, passphrase: &str) -> Result<Fallback, KeyringError> {
        let kek = self.kdf.derive(&spelled(passphrase), &self.salt)?;
        self.fallback(&kek, &self.by_passphrase)
    }

    /// Opens the fallback key with the recovery key: the current one, or a new one that waits to be
    /// confirmed.
    pub fn open_with_recovery(&self, recovery: &RecoveryKey) -> Result<Fallback, KeyringError> {
        let kek = recovery.kek(&self.salt);
        match (self.fallback(&kek, &self.by_recovery), &self.next_recovery) {
            (Err(KeyringError::WrongSecret), Some(next)) => self.fallback(&kek, next),
            (r, _) => r,
        }
    }

    /// Opens the fallback key with what was typed or pasted, which may be the master password or
    /// the recovery key. Also returns `true` when it was the recovery key.
    pub fn open_with_typed(&self, typed: &str) -> Result<(Fallback, bool), KeyringError> {
        if let Ok(key) = RecoveryKey::parse(typed) {
            match self.open_with_recovery(&key) {
                Err(KeyringError::WrongSecret) => {}
                r => return r.map(|f| (f, true)),
            }
        }
        self.open_with_passphrase(typed).map(|f| (f, false))
    }

    /// Returns the public key, by which one keyring can be told from another.
    pub fn public(&self) -> &[u8; 32] {
        &self.public
    }

    /// Returns whether `fallback` is this keyring's own private key.
    pub fn is_opened_by(&self, fallback: &Fallback) -> bool {
        PublicKey::from(&fallback.0).to_bytes() == self.public
    }

    /// Opens the private key in `sealed` with `kek`, and checks that it belongs to this keyring.
    fn fallback(&self, kek: &[u8; 32], sealed: &[u8]) -> Result<Fallback, KeyringError> {
        let sk = open(kek, sealed, AAD_SEAL)?;
        let bytes: &[u8; 32] = sk
            .as_slice()
            .try_into()
            .map_err(|_| KeyringError::Damaged)?;
        let secret = StaticSecret::from(*bytes);
        // The public key that Space keys are wrapped to must belong to this private key. Otherwise
        // a `keyring.json` with an attacker's public key would give them every Space key.
        if PublicKey::from(&secret).to_bytes() != self.public {
            return Err(KeyringError::Damaged);
        }
        Ok(Fallback(secret))
    }

    /// Sets a new passphrase. `fallback` proves the right to do so: it was opened with the old
    /// passphrase or the recovery key.
    pub fn change_passphrase(
        &mut self,
        fallback: &Fallback,
        new_passphrase: &str,
    ) -> Result<(), KeyringError> {
        if length(new_passphrase) < MIN_PASSPHRASE {
            return Err(KeyringError::WeakPassphrase);
        }
        if !self.is_opened_by(fallback) {
            return Err(KeyringError::Damaged);
        }
        let sk = Zeroizing::new(fallback.0.to_bytes());
        // Never sealed under settings weaker than the standard ones, whatever the file says:
        // someone who could write to it might have lowered them.
        self.kdf = self.kdf.clone().at_least(KdfParams::standard());
        self.by_passphrase = seal(
            &*self.kdf.derive(&spelled(new_passphrase), &self.salt)?,
            &*sk,
            AAD_SEAL,
        )?;
        Ok(())
    }

    /// Makes a new recovery key and seals the fallback key under it too. `fallback` proves the
    /// right to do so. The old recovery key works until [`Self::keep_recovery`] confirms that the
    /// new one is kept; after that it no longer opens this keyring. Space keys are wrapped to the
    /// fallback key, which does not change, so none of them has to be wrapped again.
    pub fn new_recovery(&mut self, fallback: &Fallback) -> Result<RecoveryKey, KeyringError> {
        if !self.is_opened_by(fallback) {
            return Err(KeyringError::Damaged);
        }
        let recovery = RecoveryKey::generate()?;
        let sk = Zeroizing::new(fallback.0.to_bytes());
        self.next_recovery = Some(seal(&recovery.kek(&self.salt), &*sk, AAD_SEAL)?);
        Ok(recovery)
    }

    /// Records that the user has kept the recovery key they were shown last. If a new one was
    /// waiting, it replaces the old one now, and this returns `true`.
    pub fn keep_recovery(&mut self, at: u64) -> bool {
        self.kept = Kept::At(at);
        match self.next_recovery.take() {
            Some(next) => {
                self.by_recovery = next;
                true
            }
            None => false,
        }
    }

    /// Drops a new recovery key that the user did not keep. It stops working, and the old one stays
    /// valid.
    pub fn drop_next_recovery(&mut self) {
        self.next_recovery = None;
    }

    /// Returns whether the user has kept the recovery key.
    pub fn kept(&self) -> Kept {
        self.kept
    }
}

impl Fallback {
    /// Unwraps a Space key that [`Keyring::wrap`] wrapped. The caller must check the Space's id in
    /// it.
    pub fn unwrap(&self, wrapped: &[u8]) -> Result<Zeroizing<Vec<u8>>, KeyringError> {
        if wrapped.len() < 32 {
            return Err(KeyringError::Damaged);
        }
        let eph_pub: [u8; 32] = wrapped[..32].try_into().unwrap();
        let shared = self.0.diffie_hellman(&PublicKey::from(eph_pub));
        let kek = hkdf32(shared.as_bytes(), &eph_pub, AAD_WRAP);
        open(&kek, &wrapped[32..], AAD_WRAP)
    }
}

/// A Space key sealed under that Space's own password alone (SE-7), with Argon2id and then
/// AES-256-GCM, and the Space's id in the associated data. Nothing else opens it, neither the
/// master password nor the recovery key: if the password is forgotten, the Space is lost.
#[derive(Clone, Serialize, Deserialize)]
pub struct OwnPassword {
    salt: [u8; 16],
    kdf: KdfParams,
    /// The Space's key, sealed under the password.
    sealed: Vec<u8>,
}

/// Returns what is authenticated with a Space's own seal: its purpose, and the Space's id.
fn own_aad(space: &str) -> Vec<u8> {
    format!("sealedoff own password v1 {space}").into_bytes()
}

impl OwnPassword {
    /// Seals `space_key` for the Space `space` under `password`. The product uses
    /// [`KdfParams::own`].
    pub fn seal(
        space: &str,
        space_key: &[u8],
        password: &str,
        kdf: KdfParams,
    ) -> Result<Self, KeyringError> {
        if length(password) < MIN_OWN_PASSWORD {
            return Err(KeyringError::WeakPassphrase);
        }
        let salt: [u8; 16] = random()?;
        let kek = kdf.derive(&spelled(password), &salt)?;
        let sealed = seal(&kek, space_key, &own_aad(space))?;
        Ok(Self { salt, kdf, sealed })
    }

    /// Opens the Space key if `password` is the one of the Space `space`; otherwise returns
    /// [`KeyringError::WrongSecret`]. A seal that names less memory or fewer passes than `floor`
    /// was not made by the product and is refused before any work is done. This does not make a
    /// stolen seal harder to guess: that depends on the settings it was made with. The product's
    /// floor is [`KdfParams::standard`], which is below what it seals with.
    pub fn open(
        &self,
        space: &str,
        password: &str,
        floor: &KdfParams,
    ) -> Result<Zeroizing<Vec<u8>>, KeyringError> {
        if self.kdf.memory_kib < floor.memory_kib || self.kdf.iterations < floor.iterations {
            return Err(KeyringError::Damaged);
        }
        let kek = self.kdf.derive(&spelled(password), &self.salt)?;
        open(&kek, &self.sealed, &own_aad(space))
    }
}

/// The fewest characters in a Space's own password. This only guards against typing almost nothing;
/// the app also refuses a password that a word list finds with one guess.
pub const MIN_OWN_PASSWORD: usize = 8;

#[cfg(test)]
mod tests {
    use super::*;

    fn fast() -> KdfParams {
        KdfParams {
            memory_kib: 64,
            iterations: 1,
            parallelism: 1,
        }
    }

    #[test]
    fn argon2id_matches_openssl() {
        // openssl kdf -keylen 32 -kdfopt pass:"lantern velvet orbit mango" \
        //   -kdfopt hexsalt:000102030405060708090a0b0c0d0e0f -kdfopt iter:3 -kdfopt memcost:65536 \
        //   -kdfopt lanes:1 ARGON2ID   (OpenSSL 4.1.0; and iter:1 memcost:64 for the second)
        let salt: Vec<u8> = (0u8..16).collect();
        let k = KdfParams::standard()
            .derive("lantern velvet orbit mango", &salt)
            .unwrap();
        assert_eq!(
            hex(&*k),
            "25ffcf48c2a41ba8c8df0ad3bf7f8a77eecdcc5b2af40aebdded0afaa0e373cc"
        );
        let k = fast().derive("lantern velvet orbit mango", &salt).unwrap();
        assert_eq!(
            hex(&*k),
            "5de7f2e9c3f6047521ed5c80dcf36c6fadd9fe0d521445258d66b054eefb2e90"
        );
    }

    #[test]
    fn a_new_recovery_key_replaces_the_old_one() {
        let (mut ring, old) = Keyring::setup("lantern velvet orbit mango", fast()).unwrap();
        let space_key = [9u8; 64];
        let wrapped = ring.wrap(&space_key).unwrap();
        let fb = ring
            .open_with_passphrase("lantern velvet orbit mango")
            .unwrap();
        let new = ring.new_recovery(&fb).unwrap();
        assert_ne!(new.display(), old.display());
        // Until the new key is kept, both open the keyring. If the new one is dropped, only the old
        // one does.
        assert!(ring.open_with_recovery(&old).is_ok() && ring.open_with_recovery(&new).is_ok());
        let mut dropped = ring.clone();
        dropped.drop_next_recovery();
        assert!(dropped.open_with_recovery(&old).is_ok());
        assert!(dropped.open_with_recovery(&new).is_err());
        assert_eq!(ring.kept(), Kept::Later);
        assert!(ring.keep_recovery(1_766_620_800), "it replaced one");
        assert_eq!(ring.kept(), Kept::At(1_766_620_800));
        // The old key opens nothing now. The new one and the passphrase open the same fallback key,
        // and a Space key wrapped earlier still opens.
        assert!(ring.open_with_recovery(&old).is_err());
        let by_new = ring.open_with_recovery(&new).unwrap();
        assert_eq!(*by_new.unwrap(&wrapped).unwrap(), space_key.to_vec());
        let by_pass = ring
            .open_with_passphrase("lantern velvet orbit mango")
            .unwrap();
        assert_eq!(*by_pass.unwrap(&wrapped).unwrap(), space_key.to_vec());
        // The fallback key of another keyring can't make a new recovery key for this one.
        let (other, _) = Keyring::setup("another long passphrase here", fast()).unwrap();
        let theirs = other
            .open_with_passphrase("another long passphrase here")
            .unwrap();
        assert!(matches!(
            ring.new_recovery(&theirs),
            Err(KeyringError::Damaged)
        ));
    }

    #[test]
    fn what_was_typed_opens_it_as_the_password_or_the_recovery_key() {
        let (ring, key) = Keyring::setup("lantern velvet orbit mango", fast()).unwrap();
        let typed = |s: &str| ring.open_with_typed(s).map(|(_, by_key)| by_key);
        assert!(!typed("lantern velvet orbit mango").unwrap());
        assert!(typed(&key.display()).unwrap());
        assert!(typed(&key.display().to_lowercase().replace('-', " ")).unwrap());
        assert!(matches!(
            typed("something else entirely"),
            Err(KeyringError::WrongSecret)
        ));
        // A keyring from an earlier version does not say whether its recovery key was kept.
        let mut old = serde_json::to_value(&ring).unwrap();
        old.as_object_mut().unwrap().remove("kept");
        let old: Keyring = serde_json::from_value(old).unwrap();
        assert_eq!(old.kept(), Kept::Before);
        assert!(old.open_with_recovery(&key).is_ok());
    }

    #[test]
    fn a_seal_made_by_cryptokit_opens() {
        // Made with CryptoKit on macOS 27.2: AES.GCM.seal of 64 × 0x07 with the key from the fast
        // Argon2id settings above, the nonce a0…ab, and "sealedoff own password v1 money" as
        // authenticated data.
        let own = OwnPassword {
            salt: (0u8..16).collect::<Vec<_>>().try_into().unwrap(),
            kdf: fast(),
            sealed: unhex("a0a1a2a3a4a5a6a7a8a9aaabfbd446a1f1018cae4f02004a16c69113e3156891106ecfde8e3695b1f0d021ec3c9f5b66b74f1ce5d8ea96ba4a149ce712981c9180aa5f693f59d8a46d518daf363a25d88092fb55dddfa94c2709af04"),
        };
        assert_eq!(
            *own.open("money", "lantern velvet orbit mango", &fast())
                .unwrap(),
            vec![7u8; 64]
        );
        // Another Space's name, or another password, opens nothing.
        assert!(matches!(
            own.open("work", "lantern velvet orbit mango", &fast()),
            Err(KeyringError::WrongSecret)
        ));
        assert!(matches!(
            own.open("money", "lantern velvet orbit mangoes", &fast()),
            Err(KeyringError::WrongSecret)
        ));
    }

    #[test]
    fn a_seal_opens_with_its_password_only() {
        let own = OwnPassword::seal("money", &[9u8; 64], "a password of its own", fast()).unwrap();
        assert_eq!(
            *own.open("money", "a password of its own", &fast()).unwrap(),
            vec![9u8; 64]
        );
        assert!(own.open("money", "A password of its own", &fast()).is_err());
        // A seal with settings below the floor is refused before anything is derived from the
        // password.
        assert!(matches!(
            own.open("money", "a password of its own", &KdfParams::standard()),
            Err(KeyringError::Damaged)
        ));
        assert!(matches!(
            OwnPassword::seal("money", &[9u8; 64], "short", fast()),
            Err(KeyringError::WeakPassphrase)
        ));
    }

    #[test]
    fn a_record_that_asks_for_all_the_memory_is_damaged_not_tried() {
        for (memory_kib, iterations, parallelism) in
            [(u32::MAX, 1, 1), (64, u32::MAX, 1), (1 << 20, 1, 1 << 16)]
        {
            let k = KdfParams {
                memory_kib,
                iterations,
                parallelism,
            };
            let out = k.derive("lantern velvet orbit mango", &[7; 16]);
            assert!(matches!(out, Err(KeyringError::Damaged)));
        }
    }

    /// Prints how long one guess takes with each of the product's settings:
    /// `cargo test --release -p sealedoff-keyring -- --ignored --nocapture argon2id_time`.
    #[test]
    #[ignore = "a measurement, not a check"]
    fn argon2id_time() {
        let salt = [0u8; 16];
        for (what, k) in [
            ("standard", KdfParams::standard()),
            ("a Space's own password", KdfParams::own()),
        ] {
            let mut times: Vec<f64> = (0..5)
                .map(|_| {
                    let t = std::time::Instant::now();
                    k.derive("lantern velvet orbit mango", &salt).unwrap();
                    t.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            times.sort_by(f64::total_cmp);
            println!(
                "argon2id {what} ({} MiB, {} passes): median {:.0} ms of 5 ({:.0}–{:.0})",
                k.memory_kib / 1024,
                k.iterations,
                times[2],
                times[0],
                times[4]
            );
        }
    }

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }
}
