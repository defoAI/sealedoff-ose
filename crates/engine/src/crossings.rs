// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Holds the latest copy of text and decides where it may be pasted (PO-1, PO-7).
//!
//! Each Space has its own clipboard, and so has the Mac. When the user copies in one place and
//! pastes in another, the text crosses, and only this hub lets it. What crossed becomes one line in
//! the activity feed: a key and the two sides, never the text itself. This file only keeps state
//! and does no I/O.
//!
//! How it works:
//! 1. A copy is announced with `offer`, which replaces the one before. Unless its Space lets no
//!    text out, the text is fetched once, at that moment (`take`, `hold`), so that what is pasted
//!    is what was copied, whatever the Space's clipboard says later.
//! 2. On a paste somewhere else, the policy decides: allow, ask or block (`paste`). The text is
//!    given only after an allow, or after the user's yes (`answer`).
//! 3. A copy out of an airgapped Space is forgotten after a time (`expire`), and the copies of a
//!    Space that stops are dropped (`forget`).
//!
//! Where it fits:
//! - `clipboard.rs` calls the hub for the Mac's side (`crates/desktop-macos`), which moves the
//!   text.
//! - The verdict comes from `crates/policy`; files have their own crossing, in `files.rs`.
//! - [`FeedEntry`] is the line that `audit.rs` seals and stores.

use sealedoff_policy::{Endpoint, Kind, Rules, Settings, Verdict};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use zeroize::Zeroizing;

/// The text types a paste may carry across, best first. Anything else (images, files) does not
/// cross as a paste; files have their own crossing (PO-2).
pub const TEXT_TYPES: &[&str] = &[
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "TEXT",
    "STRING",
];

/// Copied text. It is wiped from memory when its last holder drops it.
pub type Text = Arc<Zeroizing<Vec<u8>>>;

/// The latest copy's text, as far as it has arrived. It has no `Debug`, so that it cannot be
/// printed by mistake.
#[derive(Clone, Default)]
pub enum Held {
    /// There is no text: it was not fetched (its Space lets no text out), did not arrive, or was
    /// forgotten.
    #[default]
    Nothing,
    /// The Space was asked and has not finished answering.
    Coming,
    Text(Text),
    /// The text was longer than a paste may carry. None of it is kept, because a part would
    /// mislead.
    TooLong,
}

/// A copy whose text must be fetched now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Take {
    pub seq: u64,
    /// The type in which to ask for the text.
    pub mime: String,
    /// After how many seconds the copy is forgotten, if its Space limits that, as an airgapped one
    /// does.
    pub clears_after: Option<u32>,
}

/// One copy: where it was made, and which types it is offered in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copied {
    pub from: Endpoint,
    pub mime_types: Vec<String>,
    /// Counts copies, so an answer to an old prompt cannot deliver a newer copy.
    pub seq: u64,
    /// When it was copied. A copy out of an airgapped Space lasts only 30 seconds.
    pub at: std::time::Instant,
}

/// What must happen when the user pastes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Paste {
    /// Nothing was copied, or it is not text.
    Nothing,
    /// The latest copy was made in the place where the user pastes, so its own clipboard serves it.
    Local,
    /// Give copy `seq`'s text to the target, then record `feed`.
    Deliver {
        from: Endpoint,
        seq: u64,
        feed: &'static str,
    },
    /// Show the prompt with a preview of copy `seq`'s text, then call [`Clipboard::answer`].
    Ask { from: Endpoint, seq: u64 },
    /// The settings of one of the two sides forbid it, so nothing is given.
    Refused { from: Endpoint },
}

/// One line of the activity feed and of the Audit log (PO-7): what happened, when, and between
/// which two sides.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeedEntry {
    /// When it happened, in seconds since 1970.
    pub at: u64,
    /// The key of the sentence in the app's language tables.
    pub key: String,
    pub from: Endpoint,
    pub to: Endpoint,
    /// For files: how many. Their names are not recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u32>,
    /// For files: their total size in bytes (shown with Advanced).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
}

/// The clipboard hub: the latest copy made in any Space or on the Mac, and the paste prompt on
/// screen.
#[derive(Default)]
pub struct Clipboard {
    latest: Option<Copied>,
    /// The latest copy's text. It is dropped whenever `latest` is.
    held: Held,
    seq: u64,
    /// The paste prompt on screen: the copy's number, where the copy is from, and where it would
    /// go.
    asking: Option<(u64, Endpoint, Endpoint)>,
    /// The state of copies out to the Mac's own clipboard.
    pub(crate) mac: crate::to_mac::ToMac,
}

impl Clipboard {
    /// Records that `from` copied something that is offered in these types. It replaces the copy
    /// before.
    pub fn offer(&mut self, from: Endpoint, mime_types: Vec<String>) {
        self.seq += 1;
        self.held = Held::Nothing;
        self.mac.newer_copy();
        self.latest = Some(Copied {
            from,
            mime_types,
            seq: self.seq,
            at: std::time::Instant::now(),
        });
    }

    /// Returns the latest copy if its text must be fetched now: it is text and was made in a Space
    /// that does not block text going out. `settings` are that Space's own, or `None` for the Mac.
    pub fn take(&mut self, settings: Option<Settings>) -> Option<Take> {
        let (c, s) = (self.latest.as_ref()?, settings?);
        if c.from == Endpoint::Mac || s.paste_out == Verdict::Block {
            return None;
        }
        let mime = text_type(c)?.to_string();
        self.held = Held::Coming;
        Some(Take {
            seq: c.seq,
            mime,
            clears_after: s.clipboard_clears_after,
        })
    }

    /// Keeps the text of copy `seq`, which has arrived, or notes that it will not arrive. This is
    /// accepted once, and only for the latest copy.
    pub fn hold(&mut self, seq: u64, text: Held) {
        if self.is_latest(seq) && matches!(self.held, Held::Coming) {
            self.held = text;
        }
    }

    /// Returns the text of copy `seq` as far as it has arrived. A copy that is no longer the latest
    /// has none.
    pub fn held(&self, seq: u64) -> Held {
        if self.is_latest(seq) {
            self.held.clone()
        } else {
            Held::Nothing
        }
    }

    /// Drops copy `seq` if it is still the latest: its time is up, or the user chose to keep it
    /// where it was copied.
    pub fn expire(&mut self, seq: u64) {
        if self.is_latest(seq) {
            self.drop_latest();
            self.asking = None;
        }
    }

    /// Returns whether copy `seq` is the latest.
    pub(crate) fn is_latest(&self, seq: u64) -> bool {
        self.latest.as_ref().is_some_and(|c| c.seq == seq)
    }

    /// Forgets the latest copy and its text.
    fn drop_latest(&mut self) {
        self.latest = None;
        self.held = Held::Nothing;
    }

    /// Drops what was copied in `space`, and a prompt that concerns it. Called when the Space stops
    /// or is deleted.
    pub fn forget(&mut self, space: &Endpoint) {
        self.mac.space_gone(space);
        if self.latest.as_ref().is_some_and(|c| &c.from == space) {
            self.drop_latest();
        }
        if self
            .asking
            .as_ref()
            .is_some_and(|(_, f, t)| f == space || t == space)
        {
            self.asking = None;
        }
    }

    /// Returns the latest copy, if there is one.
    pub fn latest(&self) -> Option<&Copied> {
        self.latest.as_ref()
    }

    /// Decides about a paste into `into`. `settings` gives each Space's settings (`None` for the
    /// Mac). Returns what must happen next and, for a blocked paste, the feed key to record now. An
    /// allowed paste is recorded later, once its text has been given.
    pub fn paste(
        &mut self,
        into: &Endpoint,
        settings: impl Fn(&Endpoint) -> Option<Settings>,
        rules: &Rules,
    ) -> (Paste, Option<&'static str>) {
        let Some(c) = &self.latest else {
            return (Paste::Nothing, None);
        };
        // Leave out what is not a crossing: the same place, a copy whose time is up, and anything
        // that is not text.
        if &c.from == into {
            return (Paste::Local, None);
        }
        if c.is_over(settings(&c.from)) {
            self.drop_latest();
            self.asking = None;
            return (Paste::Nothing, None);
        }
        if text_type(c).is_none() {
            return (Paste::Nothing, None);
        }
        // Ask the policy. A question is remembered, so that its answer can be checked.
        let (fs, ts) = (settings(&c.from), settings(into));
        let d = sealedoff_policy::crossing(
            Kind::Paste,
            (&c.from, fs.as_ref()),
            (into, ts.as_ref()),
            rules,
        );
        let from = c.from.clone();
        match d.verdict {
            Verdict::Allow => (
                Paste::Deliver {
                    from,
                    seq: c.seq,
                    feed: d.feed,
                },
                None,
            ),
            Verdict::Block => (Paste::Refused { from }, Some(d.feed)),
            Verdict::Ask => {
                self.asking = Some((c.seq, from.clone(), into.clone()));
                (Paste::Ask { from, seq: c.seq }, None)
            }
        }
    }

    /// Takes the user's answer to the prompt for copy `seq` into `into`. Returns the feed key and
    /// whether the text is given, or `None` when the prompt is out of date (a newer copy, a Space
    /// stopped meanwhile, the copy's time up) or was about another target. After a yes the policy
    /// is asked again, so that a paste which has been blocked since the prompt appeared stays
    /// blocked.
    pub fn answer(
        &mut self,
        seq: u64,
        into: &Endpoint,
        paste: bool,
        settings: impl Fn(&Endpoint) -> Option<Settings>,
        rules: &Rules,
    ) -> Option<(&'static str, bool)> {
        let (s, from, to) = self.asking.take()?;
        let c = self.latest.as_ref()?;
        let fs = settings(&from);
        if s != seq || c.seq != seq || &to != into || c.is_over(fs) {
            return None;
        }
        if !paste {
            return Some(("feed.paste.askedRefused", false));
        }
        let d = sealedoff_policy::crossing(
            Kind::Paste,
            (&from, fs.as_ref()),
            (into, settings(into).as_ref()),
            rules,
        );
        Some(match d.verdict {
            Verdict::Block => (d.feed, false),
            Verdict::Ask | Verdict::Allow => ("feed.paste.askedAllowed", true),
        })
    }
}

impl Copied {
    /// Returns whether the copy's time is up. `settings` are those of the Space it was made in,
    /// which may limit how long a copy lasts.
    fn is_over(&self, settings: Option<Settings>) -> bool {
        settings
            .and_then(|s| s.clipboard_clears_after)
            .is_some_and(|secs| self.at.elapsed().as_secs() >= u64::from(secs))
    }
}

/// Returns the best text type that a copy is offered in, if there is one.
pub(crate) fn text_type(c: &Copied) -> Option<&'static str> {
    TEXT_TYPES
        .iter()
        .find(|t| c.mime_types.iter().any(|m| m == *t))
        .copied()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sealedoff_policy::Level;

    fn space(id: &str) -> Endpoint {
        Endpoint::Space(id.into())
    }

    fn levels(e: &Endpoint) -> Option<Settings> {
        match e {
            Endpoint::Mac => None,
            Endpoint::Space(id) => Some(
                match id.as_str() {
                    "everyday" => Level::Everyday,
                    "work" | "personal" => Level::AskFirst,
                    _ => Level::LockedDown,
                }
                .settings(),
            ),
        }
    }

    fn text() -> Vec<String> {
        vec!["text/plain;charset=utf-8".into(), "text/html".into()]
    }

    #[test]
    fn nothing_copied_nothing_pasted() {
        let mut c = Clipboard::default();
        assert_eq!(
            c.paste(&space("work"), levels, &Rules::default()).0,
            Paste::Nothing
        );
    }

    #[test]
    fn a_paste_in_the_same_space_never_reaches_the_host() {
        let mut c = Clipboard::default();
        c.offer(space("work"), text());
        assert_eq!(
            c.paste(&space("work"), levels, &Rules::default()),
            (Paste::Local, None)
        );
    }

    #[test]
    fn a_copy_out_of_an_airgapped_space_goes_without_a_question_and_lasts_30_s() {
        // A paste from the Vault into Personal is given at once; 30 seconds later the copy is gone.
        let vault = |e: &Endpoint| match e {
            Endpoint::Space(id) if id == "vault" => Some(Settings::airgapped()),
            other => levels(other),
        };
        let mut c = Clipboard::default();
        c.offer(space("vault"), text());
        assert_eq!(
            c.paste(&space("personal"), vault, &Rules::default()),
            (
                Paste::Deliver {
                    from: space("vault"),
                    seq: 1,
                    feed: "feed.paste.allowed"
                },
                None
            )
        );
        c.latest.as_mut().unwrap().at = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(31))
            .unwrap();
        assert_eq!(
            c.paste(&space("personal"), vault, &Rules::default()),
            (Paste::Nothing, None)
        );
        assert!(c.latest().is_none(), "forgotten");
        // A paste into the Vault asks, and a copy from an ordinary Space does not expire.
        c.offer(space("personal"), text());
        c.latest.as_mut().unwrap().at = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(3600))
            .unwrap();
        assert!(matches!(
            c.paste(&space("vault"), vault, &Rules::default()).0,
            Paste::Ask { .. }
        ));
    }

    #[test]
    fn between_two_spaces_that_ask_it_asks_and_the_answer_is_recorded() {
        // A paste from Work into Personal asks "Paste text from Work?".
        let mut c = Clipboard::default();
        c.offer(space("work"), text());
        let (p, feed) = c.paste(&space("personal"), levels, &Rules::default());
        let Paste::Ask { from, seq } = p else {
            panic!("expected Ask, got {p:?}")
        };
        assert_eq!((from, feed), (space("work"), None));
        let yes =
            |c: &mut Clipboard| c.answer(seq, &space("personal"), true, levels, &Rules::default());
        assert_eq!(yes(&mut c), Some(("feed.paste.askedAllowed", true)));
        assert_eq!(yes(&mut c), None, "one answer per prompt");
    }

    /// A yes counts only for the Space that was asked about, and only if the paste has not been
    /// blocked since.
    #[test]
    fn a_yes_lets_through_what_was_asked_and_is_not_blocked_since() {
        let rules = Rules::default();
        let ask = |c: &mut Clipboard| {
            c.offer(space("work"), text());
            match c.paste(&space("personal"), levels, &rules).0 {
                Paste::Ask { seq, .. } => seq,
                other => panic!("{other:?}"),
            }
        };
        // The answer names another Space than the one that was asked about.
        let mut c = Clipboard::default();
        let seq = ask(&mut c);
        assert_eq!(
            c.answer(seq, &space("everyday"), true, levels, &rules),
            None
        );
        // The user blocks the paste on either side while the prompt is on screen.
        let blocks = |who: &'static str| {
            move |e: &Endpoint| {
                let mut s = levels(e)?;
                if *e == space(who) {
                    (s.paste_out, s.paste_in) = (Verdict::Block, Verdict::Block);
                }
                Some(s)
            }
        };
        for who in ["work", "personal"] {
            let seq = ask(&mut c);
            assert_eq!(
                c.answer(seq, &space("personal"), true, blocks(who), &rules),
                Some(("feed.paste.blocked", false)),
                "{who} blocks it meanwhile"
            );
        }
        // The copy's time runs out while the prompt is on screen.
        let clears = |e: &Endpoint| {
            levels(e).map(|s| Settings {
                clipboard_clears_after: Some(30),
                ..s
            })
        };
        let seq = ask(&mut c);
        c.latest.as_mut().unwrap().at -= std::time::Duration::from_secs(31);
        assert_eq!(
            c.answer(seq, &space("personal"), true, clears, &rules),
            None
        );
    }

    #[test]
    fn a_locked_down_space_never_lets_text_out_and_nothing_is_pulled() {
        let mut c = Clipboard::default();
        c.offer(space("money"), text());
        assert_eq!(
            c.paste(&space("everyday"), levels, &Rules::default()),
            (
                Paste::Refused {
                    from: space("money")
                },
                Some("feed.paste.blocked")
            )
        );
        // A paste into the same Space is allowed.
        c.offer(space("everyday"), text());
        assert!(matches!(
            c.paste(&space("money"), levels, &Rules::default()).0,
            Paste::Deliver { .. }
        ));
    }

    #[test]
    fn always_allow_lifts_an_ask_for_that_direction_only() {
        let mut rules = Rules::default();
        rules.always_allow(Kind::Paste, space("work"), space("personal"));
        let mut c = Clipboard::default();
        c.offer(space("work"), text());
        assert!(matches!(
            c.paste(&space("personal"), levels, &rules).0,
            Paste::Deliver { .. }
        ));
        c.offer(space("personal"), text());
        assert!(matches!(
            c.paste(&space("work"), levels, &rules).0,
            Paste::Ask { .. }
        ));
    }

    #[test]
    fn a_stale_prompt_delivers_nothing() {
        let mut c = Clipboard::default();
        c.offer(space("work"), text());
        let Paste::Ask { seq, .. } = c.paste(&space("personal"), levels, &Rules::default()).0
        else {
            panic!()
        };
        c.offer(space("work"), text()); // The user copied again while the prompt was on screen.
        assert_eq!(
            c.answer(seq, &space("personal"), true, levels, &Rules::default()),
            None
        );
        // When a Space stops, its copy and any open prompt about it are dropped.
        let Paste::Ask { seq, .. } = c.paste(&space("personal"), levels, &Rules::default()).0
        else {
            panic!()
        };
        c.forget(&space("work"));
        assert_eq!(
            c.answer(seq, &space("personal"), true, levels, &Rules::default()),
            None
        );
        assert_eq!(
            c.paste(&space("personal"), levels, &Rules::default()).0,
            Paste::Nothing
        );
    }

    fn text_of(h: Held) -> Option<Vec<u8>> {
        match h {
            Held::Text(t) => Some(t.to_vec()),
            _ => None,
        }
    }

    /// Returns text that has arrived, with `t` as its bytes.
    fn held(t: &[u8]) -> Held {
        Held::Text(Arc::new(Zeroizing::new(t.to_vec())))
    }

    #[test]
    fn what_was_copied_is_what_is_held_whatever_arrives_later() {
        // The text is fetched once, when it is copied.
        let mut c = Clipboard::default();
        c.offer(space("work"), text());
        let take = c.take(levels(&space("work"))).unwrap();
        assert_eq!(
            (take.mime.as_str(), take.clears_after),
            ("text/plain;charset=utf-8", None)
        );
        assert!(matches!(c.held(take.seq), Held::Coming));
        c.hold(take.seq, held(b"pay Marian"));
        c.hold(take.seq, held(b"pay Mallory"));
        assert_eq!(text_of(c.held(take.seq)).unwrap(), b"pay Marian");
        // A newer copy drops the text, and a late answer for the old copy is not taken for the new
        // one.
        c.offer(space("personal"), text());
        c.hold(take.seq, held(b"late"));
        let newer = c.take(levels(&space("personal"))).unwrap();
        assert!(matches!(c.held(take.seq), Held::Nothing));
        assert!(matches!(c.held(newer.seq), Held::Coming));
    }

    #[test]
    fn nothing_is_taken_from_a_space_that_lets_no_text_out() {
        let mut c = Clipboard::default();
        c.offer(space("money"), text());
        assert_eq!(c.take(levels(&space("money"))), None);
        // Nothing is fetched for a copy that is not text, nor for a copy made on the Mac, which is
        // read when it is pasted.
        c.offer(space("work"), vec!["image/png".into()]);
        assert_eq!(c.take(levels(&space("work"))), None);
        c.offer(Endpoint::Mac, text());
        assert_eq!(c.take(None), None);
    }

    #[test]
    fn held_text_goes_with_its_space_and_with_its_time() {
        let mut c = Clipboard::default();
        c.offer(space("vault"), text());
        let take = c.take(Some(Settings::airgapped())).unwrap();
        assert_eq!(take.clears_after, Some(30));
        let kept = held(b"secret");
        let Held::Text(t) = &kept else { unreachable!() };
        let watch = Arc::downgrade(t);
        c.hold(take.seq, kept);
        assert!(watch.upgrade().is_some());
        c.expire(take.seq);
        assert!(watch.upgrade().is_none(), "nobody holds it any more");
        assert!(c.latest().is_none());

        c.offer(space("work"), text());
        let take = c.take(levels(&space("work"))).unwrap();
        c.hold(take.seq, held(b"x"));
        c.expire(take.seq - 1); // The end of an older copy's time does not end this copy.
        assert!(text_of(c.held(take.seq)).is_some());
        c.forget(&space("work"));
        assert!(matches!(c.held(take.seq), Held::Nothing));
    }

    #[test]
    fn only_text_crosses_as_a_paste() {
        let mut c = Clipboard::default();
        c.offer(space("everyday"), vec!["image/png".into()]);
        assert_eq!(
            c.paste(&Endpoint::Mac, levels, &Rules::default()).0,
            Paste::Nothing
        );
    }
}
