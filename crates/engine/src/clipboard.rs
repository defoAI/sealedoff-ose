// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Answers what the Mac's side asks about copies and pastes between Spaces and the Mac.
//!
//! These are thin calls into the clipboard hub ([`crate::crossings::Clipboard`]). They add what the
//! hub does not know: the settings of the Spaces, the *Always allow* rules, and the activity feed.
//!
//! How it works:
//! 1. The user copies: `clipboard_offer`, then `clipboard_take` tells whether to fetch the text,
//!    and `clipboard_hold` hands it over.
//! 2. The user pastes: `paste` decides. An allowed paste is noted with `paste_given` once the text
//!    has been given; a paste that asks is settled by `paste_answer`.
//!
//! Where it fits:
//! - Called by `crates/desktop-macos`, which sees the user's copies and pastes and moves the text.
//! - What may cross is decided in the policy crate. Copies on their way to the Mac's own clipboard
//!   are in `to_mac.rs`.

use crate::{crossings, EngineError, SpaceManager};
use sealedoff_policy::Endpoint;

impl SpaceManager {
    /// Records that a Space or the Mac copied something that is offered in these types.
    pub fn clipboard_offer(&mut self, from: Endpoint, mime_types: Vec<String>) {
        self.clipboard.offer(from, mime_types);
    }

    /// Returns the copy whose text must be fetched now. Called right after
    /// [`Self::clipboard_offer`]. `None` when the copy's Space lets no text out, when it is not
    /// text, or when it was made on the Mac.
    pub fn clipboard_take(&mut self) -> Option<crossings::Take> {
        let settings = match &self.clipboard.latest()?.from {
            Endpoint::Mac => None,
            Endpoint::Space(id) => self.spaces.get(id).map(|r| r.settings()),
        };
        self.clipboard.take(settings)
    }

    /// Keeps the text of copy `seq`, which has arrived, or notes that it will not arrive.
    pub fn clipboard_hold(&mut self, seq: u64, text: crossings::Held) {
        self.clipboard.hold(seq, text);
    }

    /// Returns the text of copy `seq`, as long as it is the latest copy.
    pub fn clipboard_held(&self, seq: u64) -> crossings::Held {
        self.clipboard.held(seq)
    }

    /// Forgets copy `seq`, whose time is up, unless a newer copy has replaced it.
    pub fn clipboard_expire(&mut self, seq: u64) {
        self.clipboard.expire(seq);
    }

    /// Returns the latest copy, if there is one.
    pub fn clipboard_latest(&self) -> Option<&crossings::Copied> {
        self.clipboard.latest()
    }

    /// Decides about a paste into `into`, and returns what must happen next. A blocked paste is
    /// noted in the activity feed at once, a paste that asks when the user answers, and an allowed
    /// paste when the text has been given ([`Self::paste_given`]).
    pub fn paste(&mut self, into: &Endpoint) -> Result<crossings::Paste, EngineError> {
        let spaces = &self.spaces;
        let settings = |e: &Endpoint| match e {
            Endpoint::Mac => None,
            Endpoint::Space(id) => spaces.get(id).map(|r| r.settings()),
        };
        let (paste, feed) = self.clipboard.paste(into, settings, &self.rules);
        if let (Some(key), Some(from)) = (feed, self.clipboard.latest().map(|c| c.from.clone())) {
            self.record_feed(key, from, into.clone())?;
        }
        Ok(paste)
    }

    /// Notes in the activity feed that the text of an allowed paste was given to `into`.
    pub fn paste_given(
        &mut self,
        feed: &str,
        from: Endpoint,
        into: &Endpoint,
    ) -> Result<(), EngineError> {
        self.record_feed(feed, from, into.clone())
    }

    /// Takes the user's answer to the paste prompt. Returns whether to deliver the text: `false` if
    /// the user said no, if the prompt is out of date, or if the paste has been blocked since it
    /// was asked.
    pub fn paste_answer(
        &mut self,
        seq: u64,
        into: &Endpoint,
        paste: bool,
    ) -> Result<bool, EngineError> {
        let from = self.clipboard.latest().map(|c| c.from.clone());
        let spaces = &self.spaces;
        let settings = |e: &Endpoint| match e {
            Endpoint::Mac => None,
            Endpoint::Space(id) => spaces.get(id).map(|r| r.settings()),
        };
        let answer = self
            .clipboard
            .answer(seq, into, paste, settings, &self.rules);
        match (answer, from) {
            (Some((key, goes)), Some(from)) => {
                self.record_feed(key, from, into.clone())?;
                Ok(goes)
            }
            _ => Ok(false),
        }
    }

    /// Notes a crossing in the Audit log, without a number of files.
    pub(crate) fn record_feed(
        &self,
        key: &str,
        from: Endpoint,
        to: Endpoint,
    ) -> Result<(), EngineError> {
        self.note(key, from, to, None, None)
    }
}
