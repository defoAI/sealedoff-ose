// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps the door through which assistants connect: whether it is open, which key they need, and
//! how the user answered lately.
//!
//! Every connection and many changes ask the user a question. A program must not be able to ask
//! until the user gives in, so the answers are counted: a no holds for an hour, questions per hour
//! are limited, and several refusals in a row close the door for some minutes. The same record
//! limits what an assistant could find out by trying names or blocking websites one by one.
//!
//! Where it fits:
//! - `crates/host/src/control` reads the door before it answers a connection or asks a question,
//!   and saves it afterwards.
//! - The record is sealed (`sealed.rs`); one that cannot be trusted counts as a shut door.

use crate::{EngineError, SpaceManager};
use serde::{Deserialize, Serialize};

/// The name of the door's sealed record in the state folder.
const RECORD: &str = "assistants.json";
/// How long a no from the user holds, in seconds.
const NO_STANDS: u64 = 60 * 60;
/// The most questions shown to the user in an hour.
const QUESTIONS_AN_HOUR: usize = 20;
/// After this many refused or unanswered questions in a row, no request is listened to for
/// [`REST_FOR`] seconds.
const IN_A_ROW: u8 = 3;
/// For how many seconds no request is listened to after [`IN_A_ROW`] refusals.
const REST_FOR: u64 = 5 * 60;
/// The pauses after the first and the second refused connection, in seconds. Any program can bring
/// up the question whether it may connect, without permission, so already the first refusal makes
/// it wait.
const PAUSES: [u64; 2] = [5, 30];

/// The most different Space names assistants may try in an hour.
const NAMES_AN_HOUR: usize = 20;
/// The most websites assistants may block in one Space.
const MOST_BLOCKED: usize = 200;

/// Whether assistants may connect, with which key, and how the user answered lately. It is kept in
/// a sealed record, so neither a new connection nor a restart clears a no.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Door {
    #[serde(default)]
    pub on: bool,
    /// The public key whose private half is in the Secure Enclave and signs only after Touch ID. It
    /// is no secret, but it is kept in the sealed record so that nobody can put another key in its
    /// place.
    #[serde(default)]
    pub key: Vec<u8>,
    /// What the user said no to, and when. Each key is a Space and an effect, as in
    /// [`Self::may_ask`].
    #[serde(default)]
    noes: std::collections::BTreeMap<String, u64>,
    /// When each question of the last hour was answered.
    #[serde(default)]
    asked: Vec<u64>,
    /// How many questions in a row were refused or not answered.
    #[serde(default)]
    in_a_row: u8,
    /// Until when no request is listened to, in seconds since 1970.
    #[serde(default)]
    rests_until: u64,
    /// The names tried for a Space, and when. A free name counts as much as a taken one, because
    /// each answer tells an assistant whether a Space with that name exists, even a hidden one.
    #[serde(default)]
    tried: std::collections::BTreeMap<String, u64>,
    /// The websites assistants asked to block in each Space, including those that were blocked
    /// already. If those did not count, the point at which the limit is reached would show what is
    /// on a list that is withheld from assistants.
    #[serde(default)]
    blocked: std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
}

/// Why a question is not shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotAsked {
    /// There were too many questions, or too many were refused or not answered, so no request is
    /// listened to for a while.
    Resting,
    /// The user said no to this lately.
    SaidNo,
}

/// How the user answered a question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Said {
    Yes,
    No,
    Nothing,
}

impl Door {
    /// Returns whether requests are being ignored at the time `now`.
    pub fn rests(&self, now: u64) -> bool {
        // If the clock was set back, the remaining time can look longer than a pause ever is; the
        // pause is then over.
        now < self.rests_until && self.rests_until - now <= REST_FOR
    }

    /// Returns whether a question may be shown at the time `now`. `about` lists what it is about,
    /// each a Space and an effect.
    pub fn may_ask(&self, about: &[String], now: u64) -> Result<(), NotAsked> {
        let lately = self
            .asked
            .iter()
            .filter(|t| now.saturating_sub(**t) < NO_STANDS)
            .count();
        if self.rests(now) || lately >= QUESTIONS_AN_HOUR {
            return Err(NotAsked::Resting);
        }
        match about.iter().any(|a| {
            self.noes
                .get(a)
                .is_some_and(|t| now.saturating_sub(*t) < NO_STANDS)
        }) {
            true => Err(NotAsked::SaidNo),
            false => Ok(()),
        }
    }

    /// Returns whether an assistant may try `name` at the time `now`. If so, the name counts
    /// towards the limit for an hour; trying the same name again within that time does not count
    /// again.
    pub fn try_name(&mut self, name: &str, now: u64) -> bool {
        self.tried.retain(|_, t| now.saturating_sub(*t) < NO_STANDS);
        if self.tried.contains_key(name) {
            return true;
        }
        if self.tried.len() >= NAMES_AN_HOUR {
            return false;
        }
        self.tried.insert(name.into(), now);
        true
    }

    /// Counts `names` as blocked by assistants in Space `id`. Returns `false`, and counts nothing,
    /// if that is more than assistants may block; the rest of the list is reserved for the user.
    pub fn blocks(&mut self, id: &str, names: &[String]) -> bool {
        let mut all = self.blocked.get(id).cloned().unwrap_or_default();
        all.extend(names.iter().cloned());
        let fits = all.len() <= MOST_BLOCKED;
        if fits {
            self.blocked.insert(id.into(), all);
        }
        fits
    }

    /// Forgets what was kept for Space `id`, which is gone: another Space may get the same id one
    /// day. Returns whether there was anything to forget.
    pub fn forget(&mut self, id: &str) -> bool {
        let of = format!("{id}/");
        let noes = self.noes.len();
        self.noes.retain(|k, _| !k.starts_with(&of));
        self.blocked.remove(id).is_some() || self.noes.len() != noes
    }

    /// Records how the user answered a question about `about`. An empty `about` is the question
    /// whether an assistant may connect.
    pub fn answered(&mut self, about: &[String], said: Said, now: u64) {
        self.asked.retain(|t| now.saturating_sub(*t) < NO_STANDS);
        self.noes.retain(|_, t| now.saturating_sub(*t) < NO_STANDS);
        self.asked.push(now);
        if said == Said::Yes {
            self.in_a_row = 0;
            return;
        }
        if said == Said::No {
            self.noes.extend(about.iter().map(|a| (a.clone(), now)));
        }
        self.in_a_row = self.in_a_row.saturating_add(1);
        if about.is_empty() {
            let wait = PAUSES.get(usize::from(self.in_a_row) - 1);
            self.rests_until = self.rests_until.max(now + wait.copied().unwrap_or(0));
        }
        if self.in_a_row >= IN_A_ROW {
            self.in_a_row = 0;
            self.rests_until = now + REST_FOR;
        }
    }
}

impl SpaceManager {
    /// At start: if the door's record is trusted but this version cannot read it, the old record is
    /// kept aside and the door is shut.
    pub(crate) fn check_door(&mut self) {
        use crate::sealed::{Choices, UNREADABLE_SETTINGS};
        let door: Choices<Door> = self.read_choices(RECORD, UNREADABLE_SETTINGS);
        if matches!(door, Choices::Unreadable) {
            self.write_back("door", |m| m.keep_door(&Door::default()));
        }
    }

    /// Reads the door's record. If the record cannot be trusted or read, the door is shut.
    pub fn door(&self) -> Door {
        match self.root.read(RECORD) {
            crate::sealed::Record::Trusted(b) => serde_json::from_slice(&b).unwrap_or_default(),
            _ => Door::default(),
        }
    }

    /// Saves `d` as the door's record.
    pub fn keep_door(&self, d: &Door) -> Result<(), EngineError> {
        Ok(self.root.write(RECORD, &serde_json::to_vec_pretty(d)?)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_no_stands_for_an_hour_and_three_in_a_row_rest() {
        let a = || vec!["work/reach".to_string()];
        let b = || vec!["work/erase".to_string()];
        let mut d = Door::default();
        assert_eq!(d.may_ask(&a(), 1000), Ok(()));
        d.answered(&a(), Said::No, 1000);
        assert_eq!(d.may_ask(&a(), 1000 + NO_STANDS - 1), Err(NotAsked::SaidNo));
        assert_eq!(d.may_ask(&b(), 1001), Ok(()));
        assert_eq!(d.may_ask(&a(), 1000 + NO_STANDS), Ok(()));
        d.answered(&b(), Said::Nothing, 1002);
        assert_eq!(d.may_ask(&b(), 1003), Ok(()), "silence is not a no");
        d.answered(&b(), Said::Nothing, 1003);
        assert_eq!(d.may_ask(&b(), 1004), Err(NotAsked::Resting));
        assert_eq!(d.may_ask(&b(), 1003 + REST_FOR), Ok(()));
        // A refused connection makes the next one wait, first a little and then longer.
        let mut d = Door::default();
        d.answered(&[], Said::Nothing, 2000);
        assert!(d.rests(2004) && !d.rests(2005));
        d.answered(&[], Said::No, 2005);
        assert!(d.rests(2034) && !d.rests(2035));
        d.answered(&[], Said::Nothing, 2035);
        assert!(d.rests(2035 + REST_FOR - 1) && !d.rests(2035 + REST_FOR));
        // A yes ends the row of refusals, but no more than twenty questions are shown in an hour.
        let mut d = Door::default();
        for i in 0..QUESTIONS_AN_HOUR as u64 {
            assert_eq!(d.may_ask(&b(), 5000 + i), Ok(()));
            d.answered(&b(), Said::Yes, 5000 + i);
        }
        assert_eq!(d.may_ask(&b(), 5100), Err(NotAsked::Resting));
        assert_eq!(d.may_ask(&b(), 5100 + NO_STANDS), Ok(()));
    }
}
