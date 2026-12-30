// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps the "always allow" rules, by which the user lets one kind of crossing pass without a
//! question.
//!
//! A rule names what crosses (a paste or a file), from where and to where. It can only end
//! questions. It never lifts a block, and it ends as soon as the settings of the Space it starts
//! from no longer allow what it allowed.
//!
//! Where it fits:
//! - The user gives a rule from the activity feed and takes it back in Advanced › Rules
//!   (`crates/host/src/advanced.rs`). `protection.rs` ends rules when a setting changes.
//! - What a crossing gets is decided in the crate `sealedoff_policy`, and asked for by
//!   `crossings.rs` and `files.rs`. The rules are saved by `load.rs`.

use crate::error::said;
use crate::{EngineError, SpaceManager};
use sealedoff_policy::{Endpoint, Settings, Verdict};

/// An "always allow" rule: what crosses, from where, to where.
pub(crate) type Always = (sealedoff_policy::Kind, Endpoint, Endpoint);

impl SpaceManager {
    /// Ends the "always allow" rules of these `kinds` for what Space `id`'s settings no longer
    /// simply allow out, so that it asks again or is blocked. Each ended rule gets a line in the
    /// feed. If this can't be saved, the rules have still ended until SealedOff ends.
    pub(crate) fn asks_again(
        &mut self,
        id: &str,
        kinds: &[sealedoff_policy::Kind],
    ) -> Result<(), EngineError> {
        let now = self.record(id)?.settings();
        let ended = self.no_longer(id, &now, kinds);
        if ended.is_empty() {
            return Ok(());
        }
        // The rules end in memory first, so that they are gone even if they can't be saved.
        for (kind, from, to) in &ended {
            self.rules.remove(*kind, from, to);
        }
        let saved = self.save_rules();
        said("an ended rule is not in the log", self.note_ended(ended));
        saved
    }

    /// Returns the "always allow" rules of these `kinds` from Space `id` that the settings `now` no
    /// longer allow.
    fn no_longer(&self, id: &str, now: &Settings, kinds: &[sealedoff_policy::Kind]) -> Vec<Always> {
        use sealedoff_policy::Kind as Crossing;
        let me = Endpoint::Space(id.into());
        self.always_rules()
            .into_iter()
            .filter(|(kind, from, _)| {
                *from == me
                    && kinds.contains(kind)
                    && Verdict::Allow
                        != match kind {
                            Crossing::Paste => now.paste_out,
                            Crossing::File => now.files,
                        }
            })
            .collect()
    }

    /// Ends the "always allow" rules of these `kinds` that Space `id` no longer has under the
    /// settings `now`, and returns them. They are saved as ended all together; on an error none has
    /// ended.
    pub(crate) fn end_always(
        &mut self,
        id: &str,
        now: &Settings,
        kinds: &[sealedoff_policy::Kind],
    ) -> Result<Vec<Always>, EngineError> {
        let ended = self.no_longer(id, now, kinds);
        if ended.is_empty() {
            return Ok(ended);
        }
        let before = self.rules.clone();
        for (kind, from, to) in &ended {
            self.rules.remove(*kind, from, to);
        }
        if let Err(e) = self.save_rules() {
            self.rules = before;
            return Err(e);
        }
        Ok(ended)
    }

    /// Writes a line in the feed for each "always allow" rule that ended.
    pub(crate) fn note_ended(&self, ended: Vec<Always>) -> Result<(), EngineError> {
        use sealedoff_policy::Kind as Crossing;
        for (kind, from, to) in ended {
            let key = match kind {
                Crossing::Paste => "feed.rules.ended.paste",
                Crossing::File => "feed.rules.ended.file",
            };
            self.note(key, from, to, None, None)?;
        }
        Ok(())
    }

    /// Checks whether an "always allow" was given for this kind of crossing, in this direction.
    pub fn always_allowed(
        &self,
        kind: sealedoff_policy::Kind,
        from: &Endpoint,
        to: &Endpoint,
    ) -> bool {
        self.rules.contains(kind, from, to)
    }

    /// Gives an "always allow". It ends the questions for this kind and direction, but never lifts
    /// a block. Fails for a throwaway, which leaves no record, and wherever every crossing has to
    /// be asked about.
    pub fn always_allow(
        &mut self,
        kind: sealedoff_policy::Kind,
        from: Endpoint,
        to: Endpoint,
    ) -> Result<(), EngineError> {
        if self.unrecorded(&from, &to) {
            return Err(EngineError::Throwaway(self.name_of(&from, &to)));
        }
        // Between two personas a paste asks every time.
        if kind == sealedoff_policy::Kind::Paste && self.between_personas(&from, &to) {
            return Err(EngineError::BetweenPersonas);
        }
        if kind == sealedoff_policy::Kind::Paste && self.asks_every_time(&from, &to) {
            return Err(EngineError::AsksEveryTime);
        }
        // On an error the rules are as they were.
        let before = self.rules.clone();
        self.rules.always_allow(kind, from, to);
        let saved = self.save_rules();
        if saved.is_err() {
            self.rules = before;
        }
        saved
    }

    /// Returns the name of whichever of the two is a throwaway, for the error message.
    fn name_of(&self, from: &Endpoint, to: &Endpoint) -> String {
        [from, to]
            .into_iter()
            .find_map(|e| match e {
                Endpoint::Space(id) if self.is_throwaway(id) => {
                    self.spaces.get(id).map(|r| r.name.clone())
                }
                _ => None,
            })
            .unwrap_or_default()
    }

    /// Returns every "always allow" rule the user gave (Advanced › Rules), in the order given.
    pub fn always_rules(&self) -> Vec<(sealedoff_policy::Kind, Endpoint, Endpoint)> {
        self.rules.list().to_vec()
    }

    /// Returns what a crossing of `kind` would get now between every two of `ends` (Advanced ›
    /// Rules), from each Space's own settings and the "always allow" rules. The Mac is
    /// `Endpoint::Mac`.
    pub fn crossing_grid(
        &self,
        kind: sealedoff_policy::Kind,
        ends: &[Endpoint],
    ) -> Vec<(Endpoint, Endpoint, sealedoff_policy::Verdict)> {
        let settings = |e: &Endpoint| match e {
            Endpoint::Mac => None,
            Endpoint::Space(id) => self.spaces.get(id).map(|r| r.settings()),
        };
        let mut out = Vec::new();
        for from in ends {
            for to in ends {
                let (fs, ts) = (settings(from), settings(to));
                let d = sealedoff_policy::crossing(
                    kind,
                    (from, fs.as_ref()),
                    (to, ts.as_ref()),
                    &self.rules,
                );
                out.push((from.clone(), to.clone(), d.verdict));
            }
        }
        out
    }

    /// Takes an "always allow" back (Advanced › Rules), so that this kind and direction asks again.
    /// If that can't be saved, it still asks again until SealedOff ends.
    pub fn remove_always_allow(
        &mut self,
        kind: sealedoff_policy::Kind,
        from: Endpoint,
        to: Endpoint,
    ) -> Result<(), EngineError> {
        if !self.rules.remove(kind, &from, &to) {
            return Ok(());
        }
        self.save_rules()?;
        let key = match kind {
            sealedoff_policy::Kind::Paste => "feed.rules.removed.paste",
            sealedoff_policy::Kind::File => "feed.rules.removed.file",
        };
        self.note(key, from, to, None, None)
    }
}
