// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps SealedOff from being used until the user has agreed to its terms.
//!
//! The app gives the engine the terms it carries ([`Terms`]): their version, the oldest version to
//! which an agreement still counts, and the hashes of the exact texts. From then on the engine
//! refuses to prove the key store, set up the master password, make, start or build anything, fetch
//! the list of apps or set up a Mac until an agreement is recorded
//! ([`EngineError::TermsRequired`]). Because the engine checks, a bug in the screen can't skip it.
//!
//! The agreement is a sealed record: the version, the hashes of the texts shown, the app's version,
//! the language and the time. It holds no name, and nothing of it leaves the Mac. If the record
//! can't be trusted, the user is asked again.
//!
//! The engine may run before its app connects, for the Spaces that keep running. It then goes by the
//! terms the app handed over last, if that was to this very version of the engine. After an update
//! the terms may have changed, so nothing is used until the app has connected.
//!
//! Where it fits:
//! - The app hands over the terms and shows them (`crates/host/src/terms.rs`). Functions all over
//!   the engine begin with [`SpaceManager::require_terms`].
//! - The developer's CLI sets the same terms and asks for them in the terminal
//!   (`crates/cli/src/terms.rs`).

use crate::{sealed::Record, EngineError, SpaceManager};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The sealed record of the agreement, in the state folder.
pub const RECORD: &str = "terms.json";
/// The sealed record of the terms that the app handed over last, in the state folder.
pub const CARRIED: &str = "terms-carried.json";
/// The line for an agreement in the activity feed, and so in the Audit log.
pub const FEED_AGREED: &str = "feed.terms.agreed";

/// The terms that this version of the app carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Terms {
    /// The version of the texts in this app: the date they were approved (`YYYY-MM-DD`).
    pub version: String,
    /// The last version that changed something that matters. An agreement to an older version is
    /// asked for again. An agreement to this one or a newer one still counts, and the user is only
    /// told of a small change since.
    pub gate: String,
    /// SHA-256 of the terms' text, as shown, in hex.
    pub terms_sha256: String,
    /// SHA-256 of the privacy notice's text, as shown, in hex.
    pub privacy_sha256: String,
}

/// The terms that an app handed over, and the version of the engine that got them.
#[derive(PartialEq, Serialize, Deserialize)]
struct Carried {
    engine: String,
    terms: Terms,
}

/// What the screen showed when the user agreed. It must match the terms the engine holds.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Shown {
    /// The version on the screen, and below the hashes of the two texts.
    pub version: String,
    pub terms_sha256: String,
    pub privacy_sha256: String,
}

/// One agreement, as it is recorded.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agreement {
    /// The version agreed to, and below the hashes of the two texts.
    pub version: String,
    pub terms_sha256: String,
    pub privacy_sha256: String,
    /// The version and build of the app that showed them.
    pub app_version: String,
    /// The language they were shown in.
    pub language: String,
    /// Seconds since 1970.
    pub at: u64,
}

/// The most characters of the app's version that an agreement keeps.
const MOST_OF_VERSION: usize = 64;
/// The most characters of a language's tag that an agreement keeps.
const MOST_OF_LANGUAGE: usize = 16;

/// Whether the terms are agreed to in this state folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "standing", rename_all = "snake_case")]
pub enum Standing {
    /// The engine was given no terms and expects none, as in its own tests, so nothing is asked.
    NotAsked,
    /// The user agreed to the terms of `agreement.version`. `newer` is a later version that changed
    /// nothing that matters, for the screen to mention once.
    Agreed {
        agreement: Agreement,
        newer: Option<String>,
    },
    /// Nothing may be used until the current terms are agreed to. `before` is an earlier agreement,
    /// if the terms changed since. `untrusted`: there is a record, but it can't be trusted.
    Needed {
        before: Option<Agreement>,
        untrusted: bool,
    },
}

impl Standing {
    /// Checks whether an agreement is needed before anything can be used.
    pub fn needed(&self) -> bool {
        matches!(self, Standing::Needed { .. })
    }
}

/// Returns the SHA-256 of `text`, in hex.
pub fn sha256_hex(text: &str) -> String {
    crate::hex(&Sha256::digest(text.as_bytes()))
}

/// Checks whether `v` is a version: a date written `YYYY-MM-DD`, so that versions sort as text.
fn is_version(v: &str) -> bool {
    let b = v.as_bytes();
    b.len() == 10
        && b.iter().enumerate().all(|(i, c)| match i {
            4 | 7 => *c == b'-',
            _ => c.is_ascii_digit(),
        })
}

impl Terms {
    /// Returns the terms of `version`, with the hashes of the texts as the screen shows them.
    /// Everybody who agreed to a version before `gate` is asked again. Fails if the two are not
    /// dates, or if `gate` is later than `version`.
    pub fn new(version: &str, gate: &str, terms: &str, privacy: &str) -> Result<Self, EngineError> {
        if !is_version(version) || !is_version(gate) || gate > version {
            return Err(EngineError::Protocol(format!(
                "terms version {version} (asking again from {gate}) is not a pair of dates, the second no later"
            )));
        }
        Ok(Terms {
            version: version.into(),
            gate: gate.into(),
            terms_sha256: sha256_hex(terms),
            privacy_sha256: sha256_hex(privacy),
        })
    }

    /// Compares an agreement, if there is one, with these terms.
    pub fn standing(&self, agreed: Option<Agreement>, untrusted: bool) -> Standing {
        let Some(a) = agreed else {
            return Standing::Needed {
                before: None,
                untrusted,
            };
        };
        let same_texts =
            a.terms_sha256 == self.terms_sha256 && a.privacy_sha256 == self.privacy_sha256;
        // The agreement is older than the last change that matters. Or it is to this very version
        // but to other words: then the texts changed without a new version, and the user is asked
        // again.
        if a.version < self.gate || (a.version == self.version && !same_texts) {
            return Standing::Needed {
                before: Some(a),
                untrusted: false,
            };
        }
        let newer = (a.version < self.version).then(|| self.version.clone());
        Standing::Agreed {
            agreement: a,
            newer,
        }
    }
}

impl SpaceManager {
    /// Sets the terms that this app carries. From now on nothing is used until they are agreed to.
    pub fn set_terms(&mut self, terms: Terms) {
        self.terms = Some(terms);
        self.keep_carried();
    }

    /// Says that an app will hand over terms, to this engine of version `engine`. Until it has, only
    /// the terms that it handed to the same version before count, and without them nothing is used.
    pub fn expect_terms(&mut self, engine: &str) {
        self.terms_for = Some(engine.into());
    }

    /// Writes down the terms that the app handed over, for a start without it. If that fails, such a
    /// start is refused until the app connects.
    fn keep_carried(&self) {
        let (Some(engine), Some(terms)) = (&self.terms_for, &self.terms) else {
            return;
        };
        // Nothing can be sealed yet. The terms are written once the user agrees, or at the next
        // start.
        if self.is_shut() || self.carried_before().as_ref() == Some(terms) {
            return;
        }
        let carried = Carried {
            engine: engine.clone(),
            terms: terms.clone(),
        };
        let written = serde_json::to_vec(&carried)
            .map_err(EngineError::from)
            .and_then(|b| Ok(self.root.write(CARRIED, &b)?));
        crate::error::said(
            format_args!("the app's terms were not written down"),
            written,
        );
    }

    /// Returns the terms that the app handed to this version of the engine before, if their record
    /// can be trusted.
    fn carried_before(&self) -> Option<Terms> {
        let engine = self.terms_for.as_ref()?;
        if self.is_shut() {
            return None;
        }
        let Record::Trusted(b) = self.root.read(CARRIED) else {
            return None;
        };
        let carried: Carried = serde_json::from_slice(&b).ok()?;
        (carried.engine == *engine).then_some(carried.terms)
    }

    /// Returns the terms that the engine was given, if any.
    pub fn terms(&self) -> Option<&Terms> {
        self.terms.as_ref()
    }

    /// Returns the recorded agreement, if there is one, or `Err(())` if there is a record that
    /// can't be trusted.
    fn agreement(&self) -> Result<Option<Agreement>, ()> {
        if self.is_shut() {
            // The records can't be read yet, because the folder comes from another computer or is
            // new. An agreement made meanwhile is held in memory and recorded once this computer
            // can seal it.
            if matches!(self.shut, Some(crate::Shut::NotYet)) {
                return Ok(self.agreed_away.clone());
            }
            return self.agreed_away.clone().map(Some).ok_or(());
        }
        match self.root.read(RECORD) {
            Record::Missing => Ok(None),
            Record::Trusted(b) => serde_json::from_slice(&b).map(Some).map_err(|_| ()),
            Record::Untrusted(_) => Err(()),
        }
    }

    /// Returns whether the terms are agreed to in this state folder.
    pub fn terms_standing(&self) -> Standing {
        if self.terms.is_none() && self.terms_for.is_none() {
            return Standing::NotAsked;
        }
        let Some(terms) = self.terms.clone().or_else(|| self.carried_before()) else {
            // The app has yet to say which terms count.
            return Standing::Needed {
                before: self.agreement().ok().flatten(),
                untrusted: false,
            };
        };
        match self.agreement() {
            Ok(a) => terms.standing(a, false),
            Err(()) => terms.standing(None, true),
        }
    }

    /// Fails with [`EngineError::TermsRequired`] until the current terms are agreed to, and for no
    /// other reason. For what is also done while the records can't be opened yet.
    pub(crate) fn only_agreed(&self) -> Result<(), EngineError> {
        if self.terms_standing().needed() {
            return Err(EngineError::TermsRequired);
        }
        Ok(())
    }

    /// Fails with [`EngineError::TermsRequired`] until the current terms are agreed to. Also fails
    /// while nothing may be made or started for another reason: the records could not be opened, or
    /// the folder is another computer's.
    pub(crate) fn require_terms(&self) -> Result<(), EngineError> {
        if matches!(self.shut, Some(crate::Shut::Refused(_))) {
            return Err(EngineError::NotAsked);
        }
        self.only_agreed()?;
        if self.shut.is_some() {
            return Err(EngineError::NotAsked);
        }
        // Nothing is made or started in another computer's folder either.
        if self.away {
            return Err(EngineError::Away);
        }
        Ok(())
    }

    /// Records that the user agreed to the terms `shown`, which must be the ones the engine holds:
    /// a screen left open across an update agrees to nothing. The record is sealed, and the Audit
    /// log gets a line.
    pub fn agree_to_terms(
        &mut self,
        shown: &Shown,
        app_version: &str,
        language: &str,
    ) -> Result<Agreement, EngineError> {
        let terms = self.terms.as_ref().ok_or(EngineError::NoTerms)?;
        // The screen must have shown exactly the terms the engine holds.
        if shown.version != terms.version
            || shown.terms_sha256 != terms.terms_sha256
            || shown.privacy_sha256 != terms.privacy_sha256
        {
            return Err(EngineError::TermsRequired);
        }
        // Record what the engine knows, not what the screen sent.
        let agreement = Agreement {
            version: terms.version.clone(),
            terms_sha256: terms.terms_sha256.clone(),
            privacy_sha256: terms.privacy_sha256.clone(),
            app_version: app_version.chars().take(MOST_OF_VERSION).collect(),
            language: language.chars().take(MOST_OF_LANGUAGE).collect(),
            at: crate::now(),
        };
        if matches!(self.shut, Some(crate::Shut::Refused(_))) {
            return Err(EngineError::NotAsked);
        }
        // The record can't be sealed yet, so the agreement waits in memory.
        if self.is_shut() {
            self.agreed_away = Some(agreement.clone());
            return Ok(agreement);
        }
        self.record_agreement(&agreement)?;
        Ok(agreement)
    }

    /// Writes the agreement as a sealed record. Fails if it can't be read back as trusted.
    pub(crate) fn record_agreement(&mut self, agreement: &Agreement) -> Result<(), EngineError> {
        self.root
            .write(RECORD, &serde_json::to_vec_pretty(agreement)?)?;
        // Only a record that can be read back with its seal counts, which is impossible without the
        // integrity key.
        if self.terms_standing().needed() {
            return Err(EngineError::TermsRequired);
        }
        self.keep_carried();
        self.note_of_mac(FEED_AGREED);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn terms(version: &str, gate: &str) -> Terms {
        Terms::new(version, gate, "the terms", "the privacy notice").unwrap()
    }

    fn agreed(version: &str, t: &Terms) -> Agreement {
        Agreement {
            version: version.into(),
            terms_sha256: t.terms_sha256.clone(),
            privacy_sha256: t.privacy_sha256.clone(),
            app_version: "0.1.0".into(),
            language: "en".into(),
            at: 1,
        }
    }

    #[test]
    fn versions_are_dates_and_the_gate_is_no_later() {
        assert!(Terms::new("2027-01-15", "2027-01-15", "a", "b").is_ok());
        assert!(Terms::new("2027-01-15", "2026-12-22", "a", "b").is_ok());
        assert!(Terms::new("2027-01-15", "2027-02-01", "a", "b").is_err());
        assert!(Terms::new("v3", "v3", "a", "b").is_err());
        assert!(Terms::new("2027-1-15", "2027-1-15", "a", "b").is_err());
    }

    #[test]
    fn the_hash_is_sha256_of_the_text() {
        // The expected value is what `printf 'abc' | shasum -a 256` gives.
        assert_eq!(
            sha256_hex("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    /// Compares agreements of different ages with one version of the terms.
    #[test]
    fn standing_against_the_terms() {
        let t = terms("2027-03-01", "2027-02-01");
        assert!(t.standing(None, false).needed(), "never agreed");
        assert!(matches!(
            t.standing(None, true),
            Standing::Needed {
                untrusted: true,
                ..
            }
        ));
        // An agreement from before the last change that matters is asked for again, and the old one
        // is returned with it.
        let old = agreed("2027-01-01", &t);
        assert_eq!(
            t.standing(Some(old.clone()), false),
            Standing::Needed {
                before: Some(old),
                untrusted: false
            }
        );
        // After a small change the agreement still counts, and the newer version is named.
        let small = agreed("2027-02-01", &t);
        assert_eq!(
            t.standing(Some(small.clone()), false),
            Standing::Agreed {
                agreement: small,
                newer: Some("2027-03-01".into())
            }
        );
        let now = agreed("2027-03-01", &t);
        assert!(matches!(
            t.standing(Some(now), false),
            Standing::Agreed { newer: None, .. }
        ));
        // The same version with other words is asked for again.
        let mut other = agreed("2027-03-01", &t);
        other.terms_sha256 = sha256_hex("other words");
        assert!(t.standing(Some(other), false).needed());
        // A newer agreement, made in a newer app before this older one was opened, still counts.
        assert!(!t.standing(Some(agreed("2027-09-01", &t)), false).needed());
    }
}
