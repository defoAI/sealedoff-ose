// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! A maker's mark: a signature that says who made a Space file, but not whether it is good.
//!
//! It is an Ed25519 signature over a fixed label, the number of the format, and the exact bytes of
//! the card. The card names the hash of every part, so the signature covers the whole file. The
//! label makes sure that a mark can't be used as another signature of SealedOff's, such as the one
//! on a Space image, which has no label.
//!
//! A mark can carry hand-overs: statements by an old key that a new key takes over. With them a
//! Space can follow its maker to a new key.
//!
//! How it works:
//! 1. [`SecretKey::mark`] signs a card, and [`SecretKey::hand_over`] makes a hand-over.
//! 2. [`Mark::read`] reads a mark from a file, and [`Mark::check`] checks it against the card.
//! 3. [`Mark::follows`] tells whether it comes from the maker that a Space already knows.
//! 4. [`WebsiteFile`] is the file in which a maker's website lists the maker's keys.
//!
//! Where it fits:
//! - `container.rs` checks the mark whenever it reads a Space file. The maker's tool makes keys and
//!   marks.

use crate::code::{Code, Refusal, Where};
use data_encoding::BASE64URL_NOPAD;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

/// The label that every mark signs.
const MARK: &[u8] = b"SealedOff Space file mark v1\0";
const HAND_OVER: &[u8] = b"SealedOff Space file key handed on v1\0";
const PUBLIC: &str = "sealedoff-maker-v1:";
const SECRET: &str = "sealedoff-maker-key-v1:";

/// The largest mark, in bytes.
pub const MAX_MARK: usize = 4 << 10;
/// The most hand-overs in a mark.
pub const MAX_HAND_OVERS: usize = 8;

/// A maker's public key: 32 bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key(pub [u8; 32]);

impl Key {
    /// Returns the key as a maker publishes it: `sealedoff-maker-v1:` and 43 characters.
    pub fn text(&self) -> String {
        format!("{PUBLIC}{}", BASE64URL_NOPAD.encode(&self.0))
    }

    /// Reads what [`Key::text`] wrote.
    pub fn parse(s: &str) -> Option<Key> {
        let b = BASE64URL_NOPAD
            .decode(s.trim().strip_prefix(PUBLIC)?.as_bytes())
            .ok()?;
        Some(Key(b.try_into().ok()?))
    }

    fn short(&self) -> String {
        self.text()[PUBLIC.len()..PUBLIC.len() + 8].to_string()
    }

    /// Returns the key in the form that checks signatures, or `None` if it is not a safe one.
    fn verifying(&self) -> Option<VerifyingKey> {
        let k = VerifyingKey::from_bytes(&self.0).ok()?;
        // A key of small order would accept a signature for any message, so it can't be a maker's.
        (!k.is_weak()).then_some(k)
    }
}

impl std::fmt::Debug for Key {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Key({}…)", self.short())
    }
}

/// A maker's secret key. `sealedoff key new` writes it as text, which only its owner may see.
pub struct SecretKey(SigningKey);

impl SecretKey {
    /// Makes a new key from the system's random source.
    pub fn generate() -> std::io::Result<SecretKey> {
        let mut seed = Zeroizing::new([0u8; 32]);
        getrandom::fill(&mut *seed).map_err(|e| std::io::Error::other(e.to_string()))?;
        Ok(SecretKey(SigningKey::from_bytes(&seed)))
    }

    /// Makes the key that belongs to a seed, for tests.
    pub fn from_seed(seed: &[u8; 32]) -> SecretKey {
        SecretKey(SigningKey::from_bytes(seed))
    }

    /// Returns the key as a maker stores it: `sealedoff-maker-key-v1:` and 43 characters.
    pub fn text(&self) -> Zeroizing<String> {
        Zeroizing::new(format!(
            "{SECRET}{}",
            BASE64URL_NOPAD.encode(self.0.as_bytes())
        ))
    }

    /// Reads what [`SecretKey::text`] wrote.
    pub fn parse(s: &str) -> Option<SecretKey> {
        let b = Zeroizing::new(
            BASE64URL_NOPAD
                .decode(s.trim().strip_prefix(SECRET)?.as_bytes())
                .ok()?,
        );
        let seed: &[u8; 32] = b.as_slice().try_into().ok()?;
        Some(SecretKey(SigningKey::from_bytes(seed)))
    }

    /// Returns the public key, which a maker publishes.
    pub fn public(&self) -> Key {
        Key(self.0.verifying_key().to_bytes())
    }

    /// Signs a card and returns the mark, without hand-overs.
    pub fn mark(&self, card: &[u8], format: u16) -> Mark {
        Mark {
            key: self.public(),
            signature: self.0.sign(&marked(card, format)).to_bytes(),
            hand_overs: Vec::new(),
        }
    }

    /// Makes this key's statement that `next` takes over for the Space file `id`.
    pub fn hand_over(&self, id: &str, next: &Key) -> HandOver {
        HandOver {
            key: self.public(),
            signature: self.0.sign(&handed(id, next)).to_bytes(),
        }
    }
}

/// Returns the bytes that a mark signs.
pub(crate) fn marked(card: &[u8], format: u16) -> Vec<u8> {
    let mut m = Vec::with_capacity(MARK.len() + 2 + card.len());
    m.extend_from_slice(MARK);
    m.extend_from_slice(&format.to_le_bytes());
    m.extend_from_slice(card);
    m
}

/// Returns the bytes that a hand-over signs.
fn handed(id: &str, next: &Key) -> Vec<u8> {
    let mut m = Vec::with_capacity(HAND_OVER.len() + id.len() + 33);
    m.extend_from_slice(HAND_OVER);
    m.extend_from_slice(id.as_bytes());
    m.push(0);
    m.extend_from_slice(&next.0);
    m
}

/// A statement by an old key that the next key takes over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandOver {
    /// The old key.
    pub key: Key,
    /// Its signature over the Space file's id and the next key.
    pub signature: [u8; 64],
}

impl HandOver {
    /// Returns the statement as text, which `sealedoff key rotate` writes and
    /// `sealedoff sign --hand-over` reads.
    pub fn text(&self) -> String {
        format!(
            "sealedoff-hand-over-v1:{}:{}",
            BASE64URL_NOPAD.encode(&self.key.0),
            BASE64URL_NOPAD.encode(&self.signature)
        )
    }

    /// Reads what [`HandOver::text`] wrote.
    pub fn parse(s: &str) -> Option<HandOver> {
        let (key, signature) = s
            .trim()
            .strip_prefix("sealedoff-hand-over-v1:")?
            .split_once(':')?;
        Some(HandOver {
            key: Key(BASE64URL_NOPAD
                .decode(key.as_bytes())
                .ok()?
                .try_into()
                .ok()?),
            signature: BASE64URL_NOPAD
                .decode(signature.as_bytes())
                .ok()?
                .try_into()
                .ok()?,
        })
    }
}

/// A maker's mark, as a Space file holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mark {
    /// The key it was made with.
    pub key: Key,
    /// The signature over the card.
    pub signature: [u8; 64],
    /// The hand-overs, oldest first. Each key hands over to the next one, and the last to
    /// [`Mark::key`].
    pub hand_overs: Vec<HandOver>,
}

/// A mark as JSON.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    key: String,
    signature: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    hand_overs: Vec<WrittenHandOver>,
}

/// A hand-over as JSON.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenHandOver {
    key: String,
    signature: String,
}

/// Returns whether `signature` is the key's signature over `message`.
fn verify(key: &Key, message: &[u8], signature: &[u8; 64]) -> bool {
    let Some(k) = key.verifying() else {
        return false;
    };
    // The strict check accepts only one form of the signature.
    k.verify_strict(message, &Signature::from_bytes(signature))
        .is_ok()
}

impl Mark {
    /// Writes the mark as a Space file holds it.
    pub fn to_bytes(&self) -> Vec<u8> {
        let sig = |s: &[u8; 64]| BASE64URL_NOPAD.encode(s);
        serde_json::to_vec(&Written {
            key: self.key.text(),
            signature: sig(&self.signature),
            hand_overs: self
                .hand_overs
                .iter()
                .map(|h| WrittenHandOver {
                    key: h.key.text(),
                    signature: sig(&h.signature),
                })
                .collect(),
        })
        .expect("plain data")
    }

    /// Reads a mark. Only the exact form that [`Self::to_bytes`] writes is accepted.
    pub fn read(bytes: &[u8]) -> Result<Mark, Refusal> {
        let no = || Refusal::new(Code::MarkNotRead, Where::Mark, "");
        if bytes.len() > MAX_MARK {
            return Err(no());
        }
        let w: Written = serde_json::from_slice(bytes).map_err(|_| no())?;
        // Every key and signature must be readable, and there may not be too many hand-overs.
        let sig = |s: &str| -> Option<[u8; 64]> {
            BASE64URL_NOPAD.decode(s.as_bytes()).ok()?.try_into().ok()
        };
        if w.hand_overs.len() > MAX_HAND_OVERS {
            return Err(no());
        }
        let mark = Mark {
            key: Key::parse(&w.key).ok_or_else(no)?,
            signature: sig(&w.signature).ok_or_else(no)?,
            hand_overs: w
                .hand_overs
                .iter()
                .map(|h| {
                    Some(HandOver {
                        key: Key::parse(&h.key)?,
                        signature: sig(&h.signature)?,
                    })
                })
                .collect::<Option<_>>()
                .ok_or_else(no)?,
        };
        // It must be written in exactly the one form.
        if mark.to_bytes() != bytes {
            return Err(no());
        }
        Ok(mark)
    }

    /// Checks that the mark's key signed `card`, and that each hand-over was made by the older key.
    /// If this fails, the Space file was changed after its maker marked it.
    pub fn check(&self, card: &[u8], format: u16, id: &str) -> Result<(), Refusal> {
        if !verify(&self.key, &marked(card, format), &self.signature) {
            return Err(Refusal::new(Code::MarkBroken, Where::Mark, ""));
        }
        for (i, h) in self.hand_overs.iter().enumerate() {
            let next = self
                .hand_overs
                .get(i + 1)
                .map(|n| n.key)
                .unwrap_or(self.key);
            // A key may not hand over to itself or come twice.
            let again = self.hand_overs[..i].iter().any(|o| o.key == h.key) || h.key == self.key;
            if again || !verify(&h.key, &handed(id, &next), &h.signature) {
                return Err(Refusal::new(
                    Code::HandOver,
                    Where::Mark,
                    format!("hand_overs[{i}]"),
                ));
            }
        }
        Ok(())
    }

    /// Returns whether the mark comes from the maker with the key `known`: it is made with that
    /// key, or that key handed over to the mark's key. Call this only for a mark that passed
    /// [`Self::check`].
    pub fn follows(&self, known: &Key) -> bool {
        self.key == *known || self.hand_overs.iter().any(|h| h.key == *known)
    }
}

/// The path on a maker's website, under `https://<website>`, where the site lists the maker's keys.
pub const WEBSITE_PATH: &str = "/.well-known/sealedoff-maker.json";
/// The largest such file that is read, in bytes.
pub const MAX_WEBSITE_FILE: usize = 16 << 10;
/// The most keys in each of its lists.
const MAX_WEBSITE_KEYS: usize = 16;

/// What a maker's website says about the maker's keys. It comes from a server that nobody vouches
/// for, so its size is limited and only keys are taken from it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WebsiteFile {
    /// The keys the maker marks Space files with.
    pub keys: Vec<Key>,
    /// Keys that the maker has withdrawn. A Space file marked with one no longer counts as the
    /// maker's.
    pub retired: Vec<Key>,
}

/// What the website's file says about one key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theirs {
    /// The key is the maker's.
    Yes,
    /// The key was the maker's and has been withdrawn.
    Retired,
    /// The file does not name it.
    No,
}

impl WebsiteFile {
    /// Reads the file. Returns `None` if it is not such a file or names too many keys.
    pub fn read(bytes: &[u8]) -> Option<WebsiteFile> {
        /// The file as JSON. Fields that a later version adds are ignored.
        #[derive(Deserialize)]
        struct W {
            keys: Vec<String>,
            #[serde(default)]
            retired: Vec<String>,
        }
        if bytes.len() > MAX_WEBSITE_FILE {
            return None;
        }
        let w: W = serde_json::from_slice(bytes).ok()?;
        if w.keys.len() > MAX_WEBSITE_KEYS || w.retired.len() > MAX_WEBSITE_KEYS {
            return None;
        }
        let keys = |v: &[String]| {
            v.iter()
                .map(|k| Key::parse(k))
                .collect::<Option<Vec<Key>>>()
        };
        Some(WebsiteFile {
            keys: keys(&w.keys)?,
            retired: keys(&w.retired)?,
        })
    }

    /// Returns the file as the maker puts it on the website.
    pub fn text(&self) -> String {
        let list = |v: &[Key]| {
            v.iter()
                .map(|k| format!("    \"{}\"", k.text()))
                .collect::<Vec<_>>()
                .join(",\n")
        };
        let mut t = format!("{{\n  \"keys\": [\n{}\n  ]", list(&self.keys));
        if !self.retired.is_empty() {
            t.push_str(&format!(
                ",\n  \"retired\": [\n{}\n  ]",
                list(&self.retired)
            ));
        }
        t.push_str("\n}\n");
        t
    }

    /// Returns what the file says about `key`. A withdrawn key counts as withdrawn, even if the
    /// file also lists it as current.
    pub fn says(&self, key: &Key) -> Theirs {
        if self.retired.contains(key) {
            Theirs::Retired
        } else if self.keys.contains(key) {
            Theirs::Yes
        } else {
            Theirs::No
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_websites_file_says_which_keys_are_its_own() {
        let (a, b, c) = (key(1).public(), key(2).public(), key(3).public());
        let f = WebsiteFile {
            keys: vec![a, b],
            retired: vec![b],
        };
        let read = WebsiteFile::read(f.text().as_bytes()).unwrap();
        assert_eq!(read, f);
        assert_eq!(
            (read.says(&a), read.says(&b), read.says(&c)),
            (Theirs::Yes, Theirs::Retired, Theirs::No)
        );
        // The file can still be read when a later version has added a field.
        let later = f.text().replacen('{', "{\"note\": \"hello\",", 1);
        assert_eq!(WebsiteFile::read(later.as_bytes()).unwrap(), f);
        for bad in [
            "".to_string(),
            "<html>404</html>".into(),
            "{}".into(),
            "{\"keys\": [\"not a key\"]}".into(),
            format!(
                "{{\"keys\": [{}]}}",
                vec![format!("\"{}\"", a.text()); 17].join(",")
            ),
            format!("{}{}", f.text(), " ".repeat(MAX_WEBSITE_FILE)),
        ] {
            assert!(
                WebsiteFile::read(bad.as_bytes()).is_none(),
                "{}",
                &bad[..bad.len().min(40)]
            );
        }
    }

    fn key(n: u8) -> SecretKey {
        SecretKey::from_seed(&[n; 32])
    }

    #[test]
    fn a_mark_fits_its_card_and_no_other() {
        let k = key(1);
        let m = k.mark(b"card", 1);
        assert!(m.check(b"card", 1, "example.acme").is_ok());
        assert_eq!(
            m.check(b"cards", 1, "example.acme").unwrap_err().code,
            Code::MarkBroken
        );
        // The same card with another format's number is another message.
        assert_eq!(
            m.check(b"card", 2, "example.acme").unwrap_err().code,
            Code::MarkBroken
        );
        let mut other = m.clone();
        other.key = key(2).public();
        assert_eq!(
            other.check(b"card", 1, "example.acme").unwrap_err().code,
            Code::MarkBroken
        );
    }

    #[test]
    fn a_signature_made_without_the_label_is_no_mark() {
        // A signature over the bare bytes, as on a Space image's manifest.
        let k = key(1);
        let bare = k.0.sign(b"card").to_bytes();
        let m = Mark {
            key: k.public(),
            signature: bare,
            hand_overs: vec![],
        };
        assert_eq!(
            m.check(b"card", 1, "x.y").unwrap_err().code,
            Code::MarkBroken
        );
    }

    #[test]
    fn a_signature_in_a_second_form_is_refused() {
        let k = key(1);
        let mut m = k.mark(b"card", 1);
        crate::testing::second_form(&mut m.signature);
        assert_eq!(
            m.check(b"card", 1, "x.y").unwrap_err().code,
            Code::MarkBroken
        );
    }

    #[test]
    fn a_key_of_small_order_marks_nothing() {
        // With the identity point as the key, a signature of zeros fits every message in a lax
        // check.
        let mut weak = [0u8; 32];
        weak[0] = 1;
        let m = Mark {
            key: Key(weak),
            signature: {
                let mut s = [0u8; 64];
                s[0] = 1;
                s
            },
            hand_overs: vec![],
        };
        assert_eq!(
            m.check(b"card", 1, "x.y").unwrap_err().code,
            Code::MarkBroken
        );
    }

    #[test]
    fn a_new_key_follows_only_with_the_old_keys_own_statement() {
        let (old, mid, new) = (key(1), key(2), key(3));
        let id = "example.acme.terminal";
        let mut m = new.mark(b"card", 1);
        assert!(m.follows(&new.public()) && !m.follows(&old.public()));
        m.hand_overs = vec![
            old.hand_over(id, &mid.public()),
            mid.hand_over(id, &new.public()),
        ];
        assert!(m.check(b"card", 1, id).is_ok());
        assert!(m.follows(&old.public()) && m.follows(&mid.public()));
        assert!(!m.follows(&key(9).public()));
        // A hand-over does not count for another Space file's id.
        assert_eq!(
            m.check(b"card", 1, "example.acme.other").unwrap_err().code,
            Code::HandOver
        );
        // A statement that the new key made in the old key's name.
        let mut forged = new.mark(b"card", 1);
        forged.hand_overs = vec![HandOver {
            key: old.public(),
            signature: new.hand_over(id, &new.public()).signature,
        }];
        assert_eq!(
            forged.check(b"card", 1, id).unwrap_err().code,
            Code::HandOver
        );
        // A chain in which one hand-over is missing.
        let mut gap = new.mark(b"card", 1);
        gap.hand_overs = vec![old.hand_over(id, &mid.public())];
        assert_eq!(gap.check(b"card", 1, id).unwrap_err().code, Code::HandOver);
        // A key that hands over to itself.
        let mut own = new.mark(b"card", 1);
        own.hand_overs = vec![new.hand_over(id, &new.public())];
        assert_eq!(own.check(b"card", 1, id).unwrap_err().code, Code::HandOver);
    }

    #[test]
    fn a_mark_and_a_key_read_back_only_in_their_own_form() {
        let k = key(1);
        let mut m = k.mark(b"card", 1);
        m.hand_overs = vec![key(2).hand_over("x.y", &k.public())];
        let bytes = m.to_bytes();
        assert_eq!(Mark::read(&bytes).unwrap(), m);
        let text = String::from_utf8(bytes).unwrap();
        for bad in [
            format!(" {text}"),
            text.replace("\"key\"", "\"Key\""),
            text.replace("sealedoff-maker-v1:", "sealedoff-maker-v2:"),
            text.replacen('}', ",\"more\":1}", 1),
            "{}".into(),
            "x".repeat(MAX_MARK + 1),
        ] {
            assert_eq!(
                Mark::read(bad.as_bytes()).unwrap_err().code,
                Code::MarkNotRead,
                "{bad}"
            );
        }
        assert_eq!(Key::parse(&k.public().text()), Some(k.public()));
        assert_eq!(SecretKey::parse(&k.text()).unwrap().public(), k.public());
        assert!(Key::parse(&k.text()).is_none() && SecretKey::parse(&k.public().text()).is_none());
        assert!(!format!("{:?}", k.public()).contains(&k.public().text()[30..]));
    }

    /// The same signature, made by another implementation (Python's `cryptography`):
    ///
    /// ```python
    /// from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
    /// k = Ed25519PrivateKey.from_private_bytes(bytes([1]) * 32)
    /// msg = b"SealedOff Space file mark v1\0" + (1).to_bytes(2, "little") + b"card"
    /// print(k.sign(msg).hex())
    /// ```
    #[test]
    fn known_answer_from_python_cryptography() {
        let m = key(1).mark(b"card", 1);
        let hex: String = m.signature.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, include_str!("../tests/kat/mark.hex"));
    }
}
