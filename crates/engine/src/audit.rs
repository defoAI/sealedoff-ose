// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps the Audit log: every line of the activity feed, for as many days as the user picks (30 by
//! default).
//!
//! The log is there to be trusted later, so each line is chained to the one before it.
//! `activity.jsonl` holds one [`FeedEntry`] on each line together with its `seal`: a tag over the
//! previous seal and this entry, made with the integrity key, which only the Secure Enclave can
//! compute. The *head*, the sealed record `audit.json`, holds how many sealed lines there are, the
//! last seal, and the days kept. A line that anything but the engine changed, removed or added
//! therefore no longer fits, also at the end of the file.
//!
//! How it works:
//! 1. `note` takes one event. An event with a throwaway leaves no line, and an event with a Space
//!    that forgets is kept in memory only, until that Space stops. Any other goes to
//!    `append_sealed`.
//! 2. `append_sealed` writes the line first and then the head. A crash between the two leaves one
//!    line that the head does not count. That line is accepted only if its seal follows from the
//!    head's last seal. An unfinished line, left by a power cut, is removed by the next write.
//! 3. `drop_old_lines` replaces the log with a new one without the old lines. Until that is done,
//!    the head describes both logs.
//! 4. `walk` reads the whole log and checks each line, for the page *Audit log*.
//!
//! What the log cannot show:
//! - Someone without the key can put back a line that the engine sealed for that very place, or
//!   remove a line that the head never counted.
//! - In a build that may keep nothing outside the folder (`sealed.rs`), someone can put back
//!   `state.root`, `audit.json` and `activity.jsonl` together as they were at an earlier time; the
//!   newest lines are then gone, and the log looks whole.
//! - Lines written before the chain existed have no seal. They are shown as *from before sealing*,
//!   and a change among them is not noticed.
//!
//! Where it fits:
//! - Nearly every module of the engine notes what it did through `note`, `note_or_say`,
//!   `note_of_space` or `note_of_mac`.
//! - The app shows `audit` on the page *Audit log* and `activity` on the page *Activity*.
//! - The seal of the head, and the key, are in `sealed.rs`.

use crate::crossings::FeedEntry;
use crate::DAY;
use crate::{sealed, EngineError, SpaceManager};
use sealedoff_policy::Endpoint;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::OpenOptionsExt;

/// The name of the log in the state folder.
pub const LOG: &str = "activity.jsonl";
/// The name of the log's head in the state folder.
const HEAD: &str = "audit.json";

/// Returns how the log's files are opened: only this user can read and write them.
fn private_file() -> fs::OpenOptions {
    let mut o = fs::OpenOptions::new();
    o.mode(0o600);
    o
}

/// The namespace of a line's seal, so that a seal made for something else never fits a line.
const NS: &str = "sealedoff audit v1";
/// How many days are kept unless the user picks another number.
pub const DEFAULT_KEEP_DAYS: u32 = 30;
/// The numbers of days the user can pick. 0 keeps everything.
pub const KEEP_CHOICES: [u32; 5] = [7, 30, 90, 365, 0];
/// The most lines handed to the screen at once (the newest).
const MAX_SHOWN: usize = 20_000;
/// The most bytes a line can have. A line holds a key, two Spaces' ids and three numbers, so this
/// is far more than it needs.
const LONGEST_LINE: u64 = 16 * 1024;

/// The sealed lines of a log: how many there are, and the seal of the last.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
struct Chain {
    count: u64,
    /// The seal of the last sealed line. Empty when there is none.
    last: String,
}

/// The content of the sealed record `audit.json`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct Head {
    #[serde(flatten)]
    chain: Chain,
    /// How many days the log keeps; 0 for everything.
    keep_days: u32,
    /// Set while old lines are being dropped: the chain of the new log that replaces the present
    /// one. The log on the disk is then one of the two.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pruned: Option<Chain>,
}

impl Default for Head {
    fn default() -> Self {
        Head {
            chain: Chain::default(),
            keep_days: DEFAULT_KEEP_DAYS,
            pruned: None,
        }
    }
}

/// A line as stored: the entry and its seal.
#[derive(Serialize, Deserialize)]
struct Line {
    #[serde(flatten)]
    entry: FeedEntry,
    /// `None` for a line from before sealing, or without an integrity key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    seal: Option<String>,
}

/// Returns what a line is about, for the log's filter: `crossing`, `internet`, `opening` (starting
/// and stopping), `safety`, or `change` for every other key. A new key needs a line here only if it
/// is one of the first four.
pub fn kind_of(key: &str) -> &'static str {
    if key.starts_with("feed.safety.")
        || key.starts_with("feed.own.tries")
        || key == "feed.own.restarted"
        || key == "feed.own.fingerprints"
    {
        "safety"
    } else if key.starts_with("feed.paste.")
        || key.starts_with("feed.file.")
        || key.starts_with("feed.files.")
        || key == "feed.project"
        || key == "feed.projectEnded"
        || key == "feed.sameSpace"
        || key.starts_with("feed.mic.")
        || key == "feed.cameraMic"
        || key == "feed.usb"
    {
        "crossing"
    } else if key.starts_with("feed.net.") {
        "internet"
    } else if key.starts_with("feed.open.") {
        "opening"
    } else {
        "change"
    }
}

/// What checking one line has shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Seal {
    /// The seal holds and follows from the line before.
    Sealed,
    /// The line was written before the chain existed, or without an integrity key, so it cannot be
    /// checked.
    Before,
    /// This line, or a line before it, was changed, removed or added by something other than the
    /// engine.
    Broken,
    /// The line is about a Space that forgets. It is kept in memory only, and gone when the Space
    /// stops.
    Memory,
}

/// One line of the log for the screen.
#[derive(Debug, Clone, Serialize)]
pub struct AuditEntry {
    #[serde(flatten)]
    pub entry: FeedEntry,
    pub kind: &'static str,
    pub seal: Seal,
}

/// What checking the whole log has shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LogState {
    /// Every sealed line is as it was written, and none is missing.
    Sealed,
    /// A line was changed, or some are missing.
    Broken,
    /// There is no integrity key, so nothing can be checked.
    Unsealed,
}

/// The result of checking the whole log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AuditCheck {
    pub state: LogState,
    /// How many lines the file has.
    pub total: usize,
    /// How many of them have a seal that holds.
    pub sealed: usize,
    /// How many of them are from before sealing.
    pub before: usize,
    /// How many of them do not hold.
    pub broken: usize,
    /// The time given by the first broken line that can be read, if there is one.
    pub broken_at: Option<u64>,
    /// Every line in the file is as it was written, but they are not the lines the head counts:
    /// sealed lines are missing from the end, or the head itself can't be trusted.
    pub missing_end: bool,
}

/// The log as the screen gets it.
#[derive(Debug, Clone, Serialize)]
pub struct AuditLog {
    /// The lines, oldest first.
    pub entries: Vec<AuditEntry>,
    pub check: AuditCheck,
    pub keep_days: u32,
    pub keep_choices: Vec<u32>,
}

/// Returns what a line's seal is computed over: the seal before it, and the entry.
fn chained(prev: &str, e: &FeedEntry) -> Vec<u8> {
    let mut b = prev.as_bytes().to_vec();
    b.push(b'\n');
    b.extend(serde_json::to_vec(e).expect("an entry is plain data"));
    b
}

/// A log that was read and checked from its first line.
struct Walked {
    lines: Vec<(Option<FeedEntry>, Seal)>,
    check: AuditCheck,
    /// The sealed lines that are as they were written, counted as the head counts them.
    chain: Chain,
}

/// What a write finds at the end of the log.
struct End {
    /// The seal of a last line that the head does not count yet, if there is one.
    uncounted: Option<String>,
    /// Whether the file does not end with a line break.
    open: bool,
}

impl SpaceManager {
    /// Reads the log's head. Returns it with whether it can be trusted.
    fn audit_head(&self) -> (Head, bool) {
        // The number of days is only a preference, so it is taken even from a head that cannot be
        // trusted.
        let only_days = |b: Option<Vec<u8>>| Head {
            keep_days: b
                .and_then(|b| serde_json::from_slice::<Head>(&b).ok())
                .map_or(DEFAULT_KEEP_DAYS, |h| h.keep_days),
            ..Head::default()
        };
        match self.root.read(HEAD) {
            sealed::Record::Trusted(b) => match serde_json::from_slice(&b) {
                Ok(head) => (head, true),
                Err(_) => (Head::default(), false),
            },
            sealed::Record::Missing => (Head::default(), true),
            sealed::Record::Untrusted(b) => (only_days(b), false),
        }
    }

    /// Returns the head that the next write follows. If the engine stopped while it was dropping
    /// old lines, that is settled first: the log on the disk shows which of the two chains is the
    /// right one. The caller must hold the log's lock.
    fn head_to_follow(&self) -> Result<Head, EngineError> {
        let (mut head, _) = self.audit_head();
        if let Some(pruned) = head.pruned.take() {
            if self.walk().chain == pruned {
                head.chain = pruned;
            }
            self.root.write(HEAD, &serde_json::to_vec(&head)?)?;
        }
        Ok(head)
    }

    /// Returns whether `e` is a Space that forgets, whose lines stay in memory.
    fn forgetful_endpoint(&self, e: &Endpoint) -> bool {
        matches!(e, Endpoint::Space(id) if self.spaces.get(id).is_some_and(|r| r.disposable && !r.throwaway))
    }

    /// Notes an event in the log. A throwaway on either side leaves nothing. With a Space that
    /// forgets on either side, the line stays in memory only. Any other line is sealed onto the
    /// chain. `count` and `bytes` are for files.
    pub(crate) fn note(
        &self,
        key: &str,
        from: Endpoint,
        to: Endpoint,
        count: Option<u32>,
        bytes: Option<u64>,
    ) -> Result<(), EngineError> {
        if self.is_shut() || self.unrecorded(&from, &to) {
            return Ok(());
        }
        // Every decision and change that SealedOff notes passes here, so it also goes to the
        // development log.
        let named = |e: &Endpoint| match e {
            Endpoint::Mac => "mac".to_string(),
            Endpoint::Space(id) => id.clone(),
        };
        sealedoff_devlog::event!(Info, "feed", &named(&from), "{key} to={}", named(&to));
        let entry = FeedEntry {
            at: crate::now(),
            key: key.into(),
            from,
            to,
            count,
            bytes,
        };
        if self.forgetful_endpoint(&entry.from) || self.forgetful_endpoint(&entry.to) {
            self.forgetful.lock().unwrap().push(entry);
            return Ok(());
        }
        self.append_sealed(entry)
    }

    /// Notes an event that has already happened. If the line cannot be written, that is printed on
    /// stderr instead of returned, so that the action does not look as if it had failed.
    pub(crate) fn note_or_say(
        &self,
        key: &str,
        from: Endpoint,
        to: Endpoint,
        count: Option<u32>,
        bytes: Option<u64>,
    ) {
        if let Err(e) = self.note(key, from, to, count, bytes) {
            crate::error::say(format_args!(
                "{key} is not in the Audit log: {}",
                e.for_log()
            ));
        }
    }

    /// Notes an event about Space `id` alone, as [`Self::note_or_say`] does.
    pub(crate) fn note_of_space(&self, key: &str, id: &str) {
        let me = Endpoint::Space(id.into());
        self.note_or_say(key, me.clone(), me, None, None);
    }

    /// Notes an event about SealedOff itself, as [`Self::note_or_say`] does.
    pub(crate) fn note_of_mac(&self, key: &str) {
        self.note_or_say(key, Endpoint::Mac, Endpoint::Mac, None, None);
    }

    /// Writes `entry` to the end of the log, sealed onto the chain, and then the head that counts
    /// it.
    fn append_sealed(&self, entry: FeedEntry) -> Result<(), EngineError> {
        let _one = self.audit_lock.lock().unwrap();
        self.drop_old_lines()?;
        let mut head = self.head_to_follow()?;
        let mut log = private_file()
            .create(true)
            .read(true)
            .append(true)
            .open(self.dir.join(LOG))?;
        // A line that an earlier crash left uncounted is counted now.
        let end = self.end_of(&mut log, &head.chain)?;
        if let Some(uncounted) = end.uncounted {
            head.chain.count += 1;
            head.chain.last = uncounted;
        }
        // Seal the entry and put the line together.
        let seal = self.root.tag(NS, &chained(&head.chain.last, &entry));
        let mut line = Vec::new();
        if end.open {
            line.push(b'\n');
        }
        line.extend(self.locked(&Line {
            entry,
            seal: seal.clone(),
        })?);
        line.push(b'\n');
        let whole = log.metadata()?.len();
        // The line must be on the disk before the head that counts it. If it was only partly
        // written, that part is removed again.
        let written = log
            .write_all(&line)
            .and_then(|()| sealed::settle(&log, sealed::Settled::InOrder));
        if let Err(e) = written {
            let _ = log.set_len(whole);
            return Err(e.into());
        }
        if let Some(seal) = seal {
            head.chain.count += 1;
            head.chain.last = seal;
            self.root
                .write_in_order(HEAD, &serde_json::to_vec(&head)?)?;
        }
        // Until here everything was only put in order. This has the disk write all of it now, so that
        // a power cut takes no line that was noted. It takes about 5 ms (measured on a Mac16,1,
        // 2026-12-30), and there is one line for each thing that happened, not many a second.
        sealed::settle(&log, sealed::Settled::Now)?;
        self.root.count();
        Ok(())
    }

    /// Looks at the end of the log before the next line is written. If a power cut left only the
    /// beginning of a line there, that is removed, but only if the rest of the log ends as `head`
    /// says. Otherwise the log may have been tampered with, and is kept unchanged as evidence.
    fn end_of(&self, log: &mut fs::File, head: &Chain) -> std::io::Result<End> {
        let len = log.metadata()?.len();
        log.seek(SeekFrom::Start(len.saturating_sub(LONGEST_LINE)))?;
        let mut bytes = Vec::new();
        log.read_to_end(&mut bytes)?;
        // Split the text after the last line break from the whole lines before it.
        let read = |l: &[u8]| self.unlocked(l);
        let after_break = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        let (whole, rest) = bytes.split_at(after_break);
        let unbroken = read(rest);
        let open = !rest.is_empty();
        let half = open && unbroken.is_none();
        // Find the last whole line, and whether the head counts it or it follows from the head.
        let last = unbroken.or_else(|| {
            let last = whole.trim_ascii_end().rsplit(|b| *b == b'\n').next();
            last.and_then(read)
        });
        let (seal, entry) = match last {
            Some(l) => (l.seal, Some(l.entry)),
            None => (None, None),
        };
        let counted = seal.as_deref().unwrap_or_default() == head.last;
        let uncounted = seal.zip(entry).and_then(|(seal, e)| {
            let follows = self.root.tag_holds(NS, &chained(&head.last, &e), &seal);
            follows.then_some(seal)
        });
        if half && (counted || uncounted.is_some()) {
            log.set_len(len - rest.len() as u64)?;
            return Ok(End {
                uncounted,
                open: false,
            });
        }
        Ok(End { uncounted, open })
    }

    /// Returns `line` as it is written: encrypted, so that another app can't read where things went.
    fn locked(&self, line: &Line) -> Result<Vec<u8>, EngineError> {
        Ok(self.root.lock_line(LOG, &serde_json::to_vec(line)?)?)
    }

    /// Reads a line as it was written. An unfinished one is `None`.
    fn unlocked(&self, line: &[u8]) -> Option<Line> {
        serde_json::from_slice(&self.root.open_line(LOG, line)?).ok()
    }

    /// Drops the lines about Space `id` from memory. Called when a Space that forgets has stopped.
    pub(crate) fn forget_feed(&self, id: &str) {
        let me = Endpoint::Space(id.into());
        self.forgetful
            .lock()
            .unwrap()
            .retain(|e| e.from != me && e.to != me);
    }

    /// Reads every line of the log. The result has `None` for a line that cannot be read.
    /// Unreadable text after the last line break is an unfinished line and is left out.
    fn read_lines(&self) -> Vec<Option<Line>> {
        let bytes = fs::read(self.dir.join(LOG)).unwrap_or_default();
        let mut lines: Vec<Option<Line>> = Vec::new();
        for l in bytes.split_inclusive(|b| *b == b'\n') {
            let line = self.unlocked(l);
            let half = line.is_none() && l.last() != Some(&b'\n');
            if !half && !l.trim_ascii().is_empty() {
                lines.push(line);
            }
        }
        lines
    }

    /// Reads the whole log and checks each line against the one before it, and the end against the
    /// head.
    fn walk(&self) -> Walked {
        let lines = self.read_lines();
        let (head, head_ok) = self.audit_head();
        let keyed = self.root.tag(NS, b"").is_some();
        let mut chain = Chain::default();
        // The seal of the line before the last one.
        let mut before_last = String::new();
        let mut broken_from: Option<usize> = None;
        let mut out = Vec::with_capacity(lines.len());
        for (i, line) in lines.into_iter().enumerate() {
            let Some(line) = line else {
                broken_from.get_or_insert(i);
                out.push((None, Seal::Broken));
                continue;
            };
            let standing = match (&line.seal, broken_from) {
                (_, Some(_)) => Seal::Broken,
                (None, None) if chain.count == 0 => Seal::Before,
                (None, None) => {
                    broken_from = Some(i);
                    Seal::Broken
                }
                (Some(tag), None) => {
                    if self
                        .root
                        .tag_holds(NS, &chained(&chain.last, &line.entry), tag)
                    {
                        before_last = std::mem::replace(&mut chain.last, tag.clone());
                        chain.count += 1;
                        Seal::Sealed
                    } else {
                        broken_from = Some(i);
                        Seal::Broken
                    }
                }
            };
            out.push((Some(line.entry), standing));
        }
        // Compare the end with the head. One more line than the head counts is the trace of a
        // crash.
        let counted = head.chain == chain || head.pruned.as_ref() == Some(&chain);
        let one_more = head.chain.count + 1 == chain.count && head.chain.last == before_last;
        let missing_end = broken_from.is_none() && keyed && !(head_ok && (counted || one_more));
        let broken = out.iter().filter(|(_, s)| *s == Seal::Broken).count();
        let check = AuditCheck {
            state: if !keyed {
                LogState::Unsealed
            } else if broken > 0 || missing_end {
                LogState::Broken
            } else {
                LogState::Sealed
            },
            total: out.len(),
            sealed: chain.count as usize,
            before: out.iter().filter(|(_, s)| *s == Seal::Before).count(),
            broken,
            broken_at: broken_from
                .and_then(|i| out[i..].iter().find_map(|(e, _)| e.as_ref().map(|e| e.at))),
            missing_end,
        };
        Walked {
            lines: out,
            check,
            chain,
        }
    }

    /// Returns the time before which lines are older than `keep_days`, or `None` when everything is
    /// kept.
    fn audit_cutoff(&self, keep_days: u32) -> Option<u64> {
        let kept = u64::from(keep_days) * DAY;
        (kept > 0).then(|| (crate::now() + self.audit_skew).saturating_sub(kept))
    }

    /// Drops the lines older than the number of days kept, and seals the remaining ones again from
    /// the start. A log with a broken chain is not rewritten: it is kept whole as evidence.
    pub(crate) fn prune_audit(&self) -> Result<(), EngineError> {
        let _one = self.audit_lock.lock().unwrap();
        self.drop_old_lines()
    }

    /// Does the work of [`Self::prune_audit`]. The caller must hold the log's lock.
    fn drop_old_lines(&self) -> Result<(), EngineError> {
        let Some(cutoff) = self.audit_cutoff(self.audit_keep()) else {
            return Ok(());
        };
        // The first line is the oldest, so on most writes it is enough to look at that one.
        if self.first_line_at()?.is_some_and(|at| at >= cutoff) {
            return Ok(());
        }
        let mut head = self.head_to_follow()?;
        let Walked { lines, check, .. } = self.walk();
        let old = |e: &FeedEntry| e.at < cutoff;
        if check.state == LogState::Broken
            || !lines.iter().any(|(e, _)| e.as_ref().is_some_and(old))
        {
            return Ok(());
        }
        // Put the new log together, with new seals.
        let mut kept = Chain::default();
        let mut text = Vec::new();
        for (e, seal) in lines {
            let Some(entry) = e.filter(|e| !old(e)) else {
                continue;
            };
            // A line from before sealing stays without a seal, because sealing it now would vouch
            // for something that was never checked.
            let seal = match seal {
                Seal::Before => None,
                _ => self.root.tag(NS, &chained(&kept.last, &entry)),
            };
            if let Some(t) = &seal {
                kept.last = t.clone();
                kept.count += 1;
            }
            text.extend(self.locked(&Line { entry, seal })?);
            text.push(b'\n');
        }
        // Write it beside the old log.
        let path = self.dir.join(LOG);
        let tmp = self.dir.join(format!("{LOG}.tmp"));
        let _ = fs::remove_file(&tmp);
        let mut new = private_file().write(true).create_new(true).open(&tmp)?;
        new.write_all(&text)?;
        new.sync_all()?;
        // The head describes the new log before that log is in place, so that a crash between the
        // two steps does not look like tampering.
        head.pruned = Some(kept.clone());
        self.root.write(HEAD, &serde_json::to_vec(&head)?)?;
        fs::rename(&tmp, &path)?;
        head.chain = kept;
        head.pruned = None;
        self.root.write(HEAD, &serde_json::to_vec(&head)?)?;
        Ok(())
    }

    /// Returns when the log's first line was written, if there is one that can be read.
    fn first_line_at(&self) -> std::io::Result<Option<u64>> {
        let log = match fs::File::open(self.dir.join(LOG)) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let mut first = Vec::new();
        BufReader::new(log.take(LONGEST_LINE)).read_until(b'\n', &mut first)?;
        Ok(self.unlocked(&first).map(|l| l.entry.at))
    }

    /// Sets how many days the log keeps, and applies it at once. `days` must be one of
    /// [`KEEP_CHOICES`]; 0 keeps everything.
    pub fn set_audit_keep(&mut self, days: u32) -> Result<(), EngineError> {
        if !KEEP_CHOICES.contains(&days) {
            return Err(EngineError::NotAChoice(format!("{days} days")));
        }
        {
            let _one = self.audit_lock.lock().unwrap();
            if self.audit_keep() == days {
                return Ok(());
            }
            let mut head = self.head_to_follow()?;
            head.keep_days = days;
            self.root.write(HEAD, &serde_json::to_vec(&head)?)?;
        }
        self.note_of_mac(&format!("feed.audit.keep.{days}"));
        self.prune_audit()
    }

    /// Moves the log's clock on by `secs`, so that what was written looks that much older. For
    /// tests.
    #[cfg(feature = "dev-hooks")]
    pub fn skew_audit_clock(&mut self, secs: u64) {
        self.audit_skew = secs;
    }

    /// Returns how many days the log keeps; 0 for everything.
    pub fn audit_keep(&self) -> u32 {
        self.audit_head().0.keep_days
    }

    /// Returns the log, checked, for the screen, together with the lines in memory of Spaces that
    /// forget. At most the newest 20,000 lines are given. Lines older than the days kept are left
    /// out even if they have not been dropped from the file yet, unless the log is broken; then
    /// every line is shown.
    pub fn audit(&self) -> AuditLog {
        // Read the file, and leave out lines that are past their time.
        let (Walked { lines, check, .. }, keep_days) = {
            let _one = self.audit_lock.lock().unwrap();
            (self.walk(), self.audit_keep())
        };
        let cutoff = match check.state {
            LogState::Broken => 0,
            _ => self.audit_cutoff(keep_days).unwrap_or(0),
        };
        // Add the lines that are only in memory, and sort them all by time.
        let mut entries: Vec<AuditEntry> = lines
            .into_iter()
            .filter_map(|(e, seal)| {
                e.map(|entry| AuditEntry {
                    kind: kind_of(&entry.key),
                    entry,
                    seal,
                })
            })
            .chain(
                self.forgetful
                    .lock()
                    .unwrap()
                    .iter()
                    .cloned()
                    .map(|entry| AuditEntry {
                        kind: kind_of(&entry.key),
                        entry,
                        seal: Seal::Memory,
                    }),
            )
            .filter(|e| e.entry.at >= cutoff)
            .collect();
        entries.sort_by_key(|e| e.entry.at);
        if entries.len() > MAX_SHOWN {
            entries.drain(..entries.len() - MAX_SHOWN);
        }
        AuditLog {
            entries,
            check,
            keep_days,
            keep_choices: KEEP_CHOICES.to_vec(),
        }
    }

    /// Returns the activity feed since `since` (seconds since 1970), oldest first: crossings, the
    /// internet, safety and changes. Starting and stopping are shown in the Audit log only.
    pub fn activity(&self, since: u64) -> Vec<FeedEntry> {
        let mut out: Vec<FeedEntry> = self
            .read_lines()
            .into_iter()
            .filter_map(|l| l.map(|l| l.entry))
            .chain(self.forgetful.lock().unwrap().iter().cloned())
            .filter(|e| e.at >= since && kind_of(&e.key) != "opening")
            .collect();
        out.sort_by_key(|e| e.at);
        out
    }

    /// Notes in the log that a copy of it was saved to the Mac.
    pub fn note_audit_saved(&self) -> Result<(), EngineError> {
        self.note("feed.audit.saved", Endpoint::Mac, Endpoint::Mac, None, None)
    }
}
