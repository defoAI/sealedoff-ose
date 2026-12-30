// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Offers text copied in a Space to the Mac's clipboard, and takes it off again (PO-10).
//!
//! Text never reaches the Mac's clipboard by itself. The latest copy is only offered, and goes
//! there after the user says yes to that text, or by a rule that the user gave earlier. This part
//! only keeps the state and decides. The time is passed in as `now`, and the window host does the
//! drawing, writing and clearing.
//!
//! How it works:
//! 1. After a copy in a Space, the menu bar icon shows a dot ([`SpaceManager::mac_now`]).
//! 2. When the user then goes to a Mac app, one line says that there is a copy, without its text
//!    ([`SpaceManager::went_to_mac`]).
//! 3. The user opens the panel, sees the text and says yes ([`SpaceManager::mac_yes`]). The host
//!    writes it and reports that ([`SpaceManager::mac_given`]).
//! 4. After a minute, or when something newer is copied or the Mac locks, the text is cleared from
//!    the Mac's clipboard.
//!
//! Where it fits:
//! - Called by the Mac host session (`crates/desktop-macos/src/to_mac.rs`). The copies themselves
//!   are kept in `crossings.rs`, and rules in `rules.rs`.

use crate::crossings::{text_type, Held, Text};
use crate::{EngineError, SpaceManager};
use sealedoff_policy::{Endpoint, Kind, Settings, Verdict};
use std::time::{Duration, Instant};

/// How long each step waits. The values are choices, not measurements.
pub mod times {
    use super::Duration;
    /// How long after a copy the line still appears when the user goes to a Mac app.
    pub const LINE_WITHIN: Duration = Duration::from_secs(60);
    /// How long the line stays on the screen.
    pub const LINE: Duration = Duration::from_secs(8);
    /// How long a copy can still be taken to the Mac.
    pub const OFFER: Duration = Duration::from_secs(600);
    /// How long the text stays on the Mac's clipboard.
    pub const ON_MAC: Duration = Duration::from_secs(60);
    /// After the line was ignored this many times in a row, it is no longer shown.
    pub const IGNORED: u8 = 3;
}

/// The type by which an app marks a copy as a password (KeePassXC and others on Linux).
const PASSWORD_HINT: &str = "x-kde-passwordManagerHint";

/// How far the latest copies are on their way to the Mac's clipboard. Copies are told apart by
/// their number.
#[derive(Default)]
pub struct ToMac {
    /// The last copy for which the line was shown, or need not be shown any more.
    lined: u64,
    /// The copy for which the line is on the screen, and until when.
    line: Option<(u64, Instant)>,
    /// How many lines were ignored in a row.
    ignored: u8,
    /// The last copy that was given to the Mac or kept in its Space, so that it is not offered
    /// again.
    over: u64,
    /// What a Space has on the Mac's clipboard now.
    on: Option<OnMac>,
}

/// Text from a Space that is on the Mac's clipboard.
struct OnMac {
    /// The Space it was copied in.
    from: Endpoint,
    /// The clipboard's change count after the write. While the count is the same, the text there is
    /// ours.
    count: i64,
    /// When it has to be cleared.
    until: Instant,
}

impl ToMac {
    /// Ends the text on the Mac's clipboard, because something newer was copied and the old text
    /// would be pasted in its place.
    pub(crate) fn newer_copy(&mut self) {
        if let Some(on) = &mut self.on {
            on.until = Instant::now();
        }
    }

    /// Ends the text on the Mac's clipboard if it came from `space`, which is gone.
    pub(crate) fn space_gone(&mut self, space: &Endpoint) {
        if let Some(on) = self.on.as_mut().filter(|o| &o.from == space) {
            // It is due now, so the host clears it the next time it looks.
            on.until = Instant::now();
        }
    }
}

/// What a click on the menu bar icon shows, and how the icon looks: nothing, a copy that is
/// refused, a copy to offer, or a text that is on the Mac's clipboard with the time it has left.
#[derive(Clone)]
pub enum Now {
    Nothing,
    /// The latest copy came from a Space that lets no text out.
    Blocked {
        from: Endpoint,
    },
    Offer(Offer),
    OnMac {
        from: Endpoint,
        left: Duration,
    },
}

/// The latest copy, which the user may take to the Mac.
#[derive(Clone)]
pub struct Offer {
    /// The copy's number, which the user's yes has to name.
    pub seq: u64,
    /// The Space it was copied in.
    pub from: Endpoint,
    /// The text; `None` if it is longer than a paste may be.
    pub text: Option<Text>,
    /// The text is shown as dots until the user asks to see it, because it comes from an airgapped
    /// Space or is marked as a password.
    pub secret: bool,
    /// A yes counts for good, because the Space's setting is *Allow*: it becomes a rule, and the
    /// panel says so.
    pub for_good: bool,
    /// How long the text would stay on the Mac's clipboard.
    pub stays: Duration,
}

/// What to do now that the user went to a Mac app.
#[derive(Clone)]
pub enum Went {
    Nothing,
    /// Show the line, which says that there is a copy but never what it is.
    Line {
        from: Endpoint,
    },
    /// A rule allows it: put the text on the Mac's clipboard now, then call
    /// [`SpaceManager::mac_given`].
    Put {
        seq: u64,
        text: Text,
    },
}

impl SpaceManager {
    /// Checks whether every copy from `from` to `to` has to be asked about, so that there can be no
    /// "always allow".
    pub fn asks_every_time(&self, from: &Endpoint, to: &Endpoint) -> bool {
        to == &Endpoint::Mac && self.settings_of(from).is_some_and(|s| s.mac_asks)
    }

    /// Returns the settings of the Space at this end; `None` for the Mac.
    fn settings_of(&self, e: &Endpoint) -> Option<Settings> {
        match e {
            Endpoint::Mac => None,
            Endpoint::Space(id) => self.spaces.get(id).map(|r| r.settings()),
        }
    }

    /// Returns what a paste from `from` to the Mac gets, by settings and rules.
    fn to_mac_verdict(&self, from: &Endpoint) -> Verdict {
        sealedoff_policy::crossing(
            Kind::Paste,
            (from, self.settings_of(from).as_ref()),
            (&Endpoint::Mac, None),
            &self.rules,
        )
        .verdict
    }

    /// Returns what the menu bar icon and its panel show now.
    pub fn mac_now(&self, now: Instant) -> Now {
        let c = &self.clipboard;
        // A copy that was just refused comes first, then one that can be offered, then the text
        // that is on the Mac.
        let latest = c.latest().filter(|l| l.from != Endpoint::Mac);
        if let Some(l) = latest.filter(|l| text_type(l).is_some()) {
            if self.to_mac_verdict(&l.from) == Verdict::Block
                && now.saturating_duration_since(l.at) < times::LINE_WITHIN
            {
                return Now::Blocked {
                    from: l.from.clone(),
                };
            }
            if let Some(o) = self.offer(now) {
                return Now::Offer(o);
            }
        }
        match &c.mac.on {
            Some(on) if on.until > now => Now::OnMac {
                from: on.from.clone(),
                left: on.until - now,
            },
            _ => Now::Nothing,
        }
    }

    /// Checks whether copy `seq` is shown as dots until the user asks to see it.
    pub fn copy_is_secret(&self, seq: u64) -> bool {
        self.clipboard.latest().is_some_and(|l| {
            l.seq == seq
                && (l.mime_types.iter().any(|m| m == PASSWORD_HINT)
                    || self
                        .settings_of(&l.from)
                        .is_some_and(|s| s.clipboard_clears_after.is_some()))
        })
    }

    /// Returns the latest copy as it can be offered now. Returns `None` when it is too old, was
    /// given or kept already, has no text yet, or may not leave its Space.
    fn offer(&self, now: Instant) -> Option<Offer> {
        // Only the latest copy counts, and only one from a Space.
        let c = &self.clipboard;
        let l = c.latest().filter(|l| l.from != Endpoint::Mac)?;
        let s = self.settings_of(&l.from)?;
        // A copy from an airgapped Space can be offered only for a short time.
        let clears = s
            .clipboard_clears_after
            .map(|secs| Duration::from_secs(secs.into()));
        if c.mac.over == l.seq
            || now.saturating_duration_since(l.at) >= clears.unwrap_or(times::OFFER)
        {
            return None;
        }
        // The text must have arrived, and the copy must be one that may leave.
        let text = match c.held(l.seq) {
            Held::Text(t) => Some(t),
            Held::TooLong => None,
            Held::Nothing | Held::Coming => return None,
        };
        let verdict = self.to_mac_verdict(&l.from);
        if verdict == Verdict::Block {
            return None;
        }
        // A yes becomes a rule only if the Space allows copies out, and leaves records.
        Some(Offer {
            seq: l.seq,
            from: l.from.clone(),
            text,
            secret: self.copy_is_secret(l.seq),
            for_good: verdict == Verdict::Ask
                && s.paste_out == Verdict::Allow
                && !s.mac_asks
                && !self.unrecorded(&l.from, &Endpoint::Mac),
            stays: clears.unwrap_or(times::ON_MAC),
        })
    }

    /// Decides what happens when the user goes from a Space to a Mac app, or is in one when the
    /// copy's text arrives. With `quiet`, details are hidden, so no line is shown.
    pub fn went_to_mac(&mut self, now: Instant, quiet: bool) -> Went {
        let Some(o) = self.offer(now) else {
            return Went::Nothing;
        };
        // A rule allows it, so nothing is asked.
        if self.to_mac_verdict(&o.from) == Verdict::Allow {
            if let Some(text) = o.text {
                return Went::Put { seq: o.seq, text };
            }
        }
        // The line comes once for a copy, soon after it, and not if the user keeps ignoring it.
        let age = self
            .clipboard
            .latest()
            .map(|l| now.saturating_duration_since(l.at));
        let m = &mut self.clipboard.mac;
        if quiet
            || m.lined == o.seq
            || m.ignored >= times::IGNORED
            || age.is_none_or(|a| a > times::LINE_WITHIN)
        {
            return Went::Nothing;
        }
        // Show the line, and remember until when.
        m.lined = o.seq;
        m.line = Some((o.seq, now + times::LINE));
        Went::Line { from: o.from }
    }

    /// Checks whether the line may stay on the screen. A line that nobody answered in time counts
    /// as ignored.
    pub fn mac_line_stays(&mut self, now: Instant) -> bool {
        let Some((seq, until)) = self.clipboard.mac.line else {
            return false;
        };
        if !self.clipboard.is_latest(seq) || self.offer(now).is_none() {
            self.clipboard.mac.line = None;
            return false;
        }
        if now >= until {
            self.clipboard.mac.line = None;
            self.clipboard.mac.ignored = self.clipboard.mac.ignored.saturating_add(1);
            return false;
        }
        true
    }

    /// Takes note that the line went for another reason, such as going back to a Space. It does not
    /// count as ignored.
    pub fn mac_line_gone(&mut self) {
        self.clipboard.mac.line = None;
    }

    /// Takes note that the user opened the panel, from the line or from the icon, so lines are
    /// shown again.
    pub fn mac_opened(&mut self) {
        self.clipboard.mac.line = None;
        self.clipboard.mac.ignored = 0;
        if let Some(l) = self.clipboard.latest() {
            self.clipboard.mac.lined = l.seq;
        }
    }

    /// Returns the text of copy `seq`, to which the user said yes in the panel, if it is still the
    /// latest copy and may still go.
    pub fn mac_yes(&self, seq: u64, now: Instant) -> Option<Text> {
        self.offer(now).filter(|o| o.seq == seq)?.text
    }

    /// Records that copy `seq` is on the Mac's clipboard, whose change count is now `count`. The
    /// feed gets a line and, if the Space's setting is *Allow*, the first yes becomes a rule.
    /// `asked`: the user said yes to it just now.
    pub fn mac_given(
        &mut self,
        seq: u64,
        count: i64,
        asked: bool,
        now: Instant,
    ) -> Result<(), EngineError> {
        let Some(o) = self.offer(now).filter(|o| o.seq == seq) else {
            // The copy was withdrawn while it was being written, so whatever is there must be
            // cleared.
            self.clipboard.mac.on = Some(OnMac {
                from: Endpoint::Mac,
                count,
                until: now,
            });
            return Ok(());
        };
        // The copy is dealt with, and is on the Mac until its time is up.
        let m = &mut self.clipboard.mac;
        (m.over, m.lined, m.line, m.ignored) = (seq, seq, None, 0);
        m.on = Some(OnMac {
            from: o.from.clone(),
            count,
            until: now + o.stays,
        });
        // Write it in the feed, and make the first yes a rule if it counts for good.
        let key = if asked {
            "feed.paste.macAsked"
        } else {
            "feed.paste.mac"
        };
        self.note_or_say(key, o.from.clone(), Endpoint::Mac, None, None);
        if asked && o.for_good {
            self.always_allow(Kind::Paste, o.from, Endpoint::Mac)?;
        }
        Ok(())
    }

    /// Keeps copy `seq` in its Space, as the user chose. The host forgets it.
    pub fn mac_keep(&mut self, seq: u64) -> Result<(), EngineError> {
        let Some(from) = self
            .clipboard
            .latest()
            .filter(|l| l.seq == seq)
            .map(|l| l.from.clone())
        else {
            return Ok(());
        };
        self.clipboard.expire(seq);
        self.note_or_say("feed.paste.macKept", from, Endpoint::Mac, None, None);
        Ok(())
    }

    /// Returns the change count of our text on the Mac's clipboard, if there is any.
    pub fn mac_count(&self) -> Option<i64> {
        self.clipboard.mac.on.as_ref().map(|o| o.count)
    }

    /// Ends our text on the Mac's clipboard at once (*Clear now*, a lock, quitting). Returns the
    /// change count at which the text would still be ours.
    pub fn mac_clear(&mut self) -> Option<i64> {
        self.clipboard.mac.on.take().map(|o| o.count)
    }

    /// Ends our text on the Mac's clipboard if its time is up or its Space is gone. Returns the
    /// change count as [`Self::mac_clear`] does.
    pub fn mac_due(&mut self, now: Instant) -> Option<i64> {
        self.clipboard.mac.on.as_ref().filter(|o| o.until <= now)?;
        self.mac_clear()
    }

    /// Does what has to happen when the Mac locks, sleeps or changes user: no Space hears the
    /// microphone any more, and an earlier copy brings no line. The microphone belongs to another
    /// module, but is ended here so that a lock has only one function to call.
    pub fn mac_locked(&mut self) {
        // Listening ends in every Space, also in one that stays open.
        self.listening_ends();
        self.clipboard.mac.line = None;
        if let Some(l) = self.clipboard.latest() {
            self.clipboard.mac.lined = l.seq;
        }
    }
}

/// Returns a copy as the panel shows it, never shortened: its line breaks are marked, and every
/// character that would hide or turn something is shown as U+FFFD.
pub fn shown_whole(text: &str) -> String {
    let text = sealedoff_protocol::shown(text).replace("\r\n", "\n");
    text.chars()
        .flat_map(|c| {
            let mark = c == '\n';
            let c = match c {
                '\n' | '\t' => c,
                '\r' | '\u{2028}' | '\u{2029}' | '\u{0085}' => '\u{FFFD}',
                c if c.is_control() => '\u{FFFD}',
                c => c,
            };
            mark.then_some('↵').into_iter().chain([c])
        })
        .collect()
}

/// Checks whether the text ends in a line break. A command with one, pasted into a terminal, runs
/// at once.
pub fn ends_in_a_break(text: &str) -> bool {
    text.ends_with([
        '\n', '\r', '\u{000B}', '\u{000C}', '\u{0085}', '\u{2028}', '\u{2029}',
    ])
}
