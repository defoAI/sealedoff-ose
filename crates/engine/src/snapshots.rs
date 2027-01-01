// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Takes, keeps and restores snapshots of a Space's files.
//!
//! A snapshot is a clone of the Space's encrypted home layer, taken while the Space is locked and
//! its disk closed. It stays encrypted under the Space's key, and nothing here decrypts anything. A
//! Space that forgets has no snapshots.
//!
//! How it works:
//! - `snapshots/<id>/index.json`, a sealed record, lists a Space's snapshots. Each one is the file
//!   `snapshots/<id>/<name>.top`.
//! - [`retain`] decides which are kept: every one of the last hours, then one a day, then one a
//!   week, and every pinned one. The others are deleted after each new snapshot.
//! - Restoring takes a snapshot of the present files first, so that it can be undone.
//!
//! Where it fits:
//! - `stop.rs` takes one each time a Space is locked, `kits.rs` before an assistant may work
//!   without asking, and the app when the user asks (`crates/host/src/engine/snapshots.rs`).

use crate::DAY;
use crate::{EngineError, SpaceManager};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

/// How many snapshots a Space keeps. The default is 24 hours, 7 days and 4 weeks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retention {
    /// Every snapshot from this many past hours is kept.
    pub hours: u32,
    /// Beyond those, the newest of each day is kept for this many days.
    pub days: u32,
    /// Beyond those, the newest of each week is kept for this many weeks.
    pub weeks: u32,
}

impl Default for Retention {
    fn default() -> Self {
        Retention {
            hours: 24,
            days: 7,
            weeks: 4,
        }
    }
}

impl Retention {
    /// Returns the same retention, brought within bounds: 1 to 168 hours, up to 60 days and up to
    /// 52 weeks.
    pub fn clamped(self) -> Retention {
        Retention {
            hours: self.hours.clamp(1, 168),
            days: self.days.min(60),
            weeks: self.weeks.min(52),
        }
    }
}

/// Why a snapshot was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Taken when the Space was locked.
    Lock,
    /// Taken because the user asked for it.
    Manual,
    /// What the Space held just before a restore.
    BeforeRestore,
    /// Taken when the Space started with an assistant that may work without asking, so that
    /// everything the assistant does can be undone ("Go back to before Claude started").
    BeforeAssistant,
}

/// One saved copy of a Space's files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    /// Its name, which is also the name of its file.
    pub name: String,
    /// When it was taken (seconds since 1970).
    pub at: u64,
    /// Why it was taken.
    pub reason: Reason,
    /// Whether the user wants it kept, whatever the retention says.
    #[serde(default)]
    pub pinned: bool,
    /// For a restore's "before" snapshot: when the snapshot it restored was taken.
    #[serde(default)]
    pub restored_to: Option<u64>,
    /// Bytes its file takes on disk (allocated; clones share unchanged blocks).
    pub bytes: u64,
    /// Whether the Space had ended its programs by itself before it was taken. `None` when that is not
    /// known, as in an older record. It is the Space's word, and says something about lost data only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clean: Option<bool>,
}

/// Which rule keeps a snapshot, for the screen: the user pinned it, it is from the last hours, or
/// it is the newest of its day or its week.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kept {
    Pinned,
    Hours,
    Days,
    Weeks,
}

/// A snapshot as the screen shows it.
#[derive(Debug, Clone, Serialize)]
pub struct SnapshotInfo {
    #[serde(flatten)]
    pub snapshot: Snapshot,
    /// Which rule keeps it.
    pub kept: Kept,
}

/// Checks whether `name` can be a snapshot's name as the engine makes it: its time, and perhaps a
/// dash and a number.
pub(crate) fn snapshot_name_ok(name: &str) -> bool {
    !name.is_empty() && name.len() <= 32 && name.bytes().all(|b| b.is_ascii_digit() || b == b'-')
}

/// A week in seconds.
const WEEK: u64 = 7 * DAY;

/// Returns the names of the snapshots that `r` keeps at `now`, each with the reason: pinned ones;
/// every one from the last `hours`; the newest of each of the last `days` days; the newest of each
/// of the last `weeks` weeks. Days and weeks are whole ones in UTC, counted back from now.
pub fn retain(list: &[Snapshot], r: Retention, now: u64) -> Vec<(String, Kept)> {
    let mut keep: Vec<(String, Kept)> = Vec::new();
    let mut taken: BTreeSet<&str> = BTreeSet::new();
    let mut newest_first: Vec<&Snapshot> = list.iter().collect();
    newest_first.sort_by(|a, b| b.at.cmp(&a.at).then(b.name.cmp(&a.name)));
    // Pinned ones first: they are always kept.
    for s in &newest_first {
        if s.pinned {
            keep.push((s.name.clone(), Kept::Pinned));
            taken.insert(&s.name);
        }
    }
    for s in &newest_first {
        if !taken.contains(s.name.as_str()) && now.saturating_sub(s.at) < r.hours as u64 * 3600 {
            keep.push((s.name.clone(), Kept::Hours));
            taken.insert(&s.name);
        }
    }
    // The newest of each day counts for that day, even if it is kept for another reason already.
    let mut days_seen = BTreeSet::new();
    for s in &newest_first {
        let back = now / DAY - s.at.min(now) / DAY;
        if back < r.days as u64 && days_seen.insert(back) && !taken.contains(s.name.as_str()) {
            keep.push((s.name.clone(), Kept::Days));
            taken.insert(&s.name);
        }
    }
    // The same for each week.
    let mut weeks_seen = BTreeSet::new();
    for s in &newest_first {
        let back = now / WEEK - s.at.min(now) / WEEK;
        if back < r.weeks as u64 && weeks_seen.insert(back) && !taken.contains(s.name.as_str()) {
            keep.push((s.name.clone(), Kept::Weeks));
            taken.insert(&s.name);
        }
    }
    keep
}

impl SpaceManager {
    /// Returns the folder with Space `id`'s snapshots.
    fn snapshots_dir(&self, id: &str) -> PathBuf {
        self.dir().join("snapshots").join(id)
    }

    /// Returns the file of snapshot `s` of Space `id`.
    pub(crate) fn snapshot_path(&self, id: &str, s: &Snapshot) -> PathBuf {
        self.snapshots_dir(id).join(format!("{}.top", s.name))
    }

    /// Returns the record that lists Space `id`'s snapshots, as a path under the sealed root.
    fn snapshot_record(id: &str) -> String {
        format!("snapshots/{id}/index.json")
    }

    /// Checks every list of snapshots at start. If this version can't read all of one, its file is
    /// kept aside and the snapshots that could be read go into a new list. The files of the others
    /// stay on the disk.
    pub(crate) fn check_snapshot_lists(&mut self) {
        let ids: Vec<String> = self.spaces().map(|r| r.id.clone()).collect();
        for id in ids {
            let rel = Self::snapshot_record(&id);
            let crate::sealed::Record::Trusted(b) = self.root.read(&rel) else {
                continue;
            };
            let Err(why) = serde_json::from_slice::<Vec<Snapshot>>(&b) else {
                continue;
            };
            let list: Vec<serde_json::Value> = serde_json::from_slice(&b).unwrap_or_default();
            let read: Vec<Snapshot> = list
                .into_iter()
                .filter_map(|s| serde_json::from_value(s).ok())
                .collect();
            self.keep_aside(&rel, "feed.safety.unreadable.snapshots", &why);
            if let Err(e) = self.save_snapshots(&id, &read) {
                crate::error::say(format_args!(
                    "{id}: its list of snapshots was not written: {}",
                    e.for_log()
                ));
            }
        }
    }

    /// Returns Space `id`'s list of snapshots. Only a list whose seal holds is used: an untrusted
    /// one counts as empty, and its snapshots' files stay. Only names that the engine makes (digits
    /// and dashes) are used in a path.
    fn load_snapshots(&self, id: &str) -> Vec<Snapshot> {
        let list: Vec<Snapshot> = match self.root.read(&Self::snapshot_record(id)) {
            crate::sealed::Record::Trusted(b) => serde_json::from_slice(&b).unwrap_or_default(),
            _ => Vec::new(),
        };
        list.into_iter()
            .filter(|s| snapshot_name_ok(&s.name))
            .collect()
    }

    /// Writes Space `id`'s list of snapshots.
    fn save_snapshots(&self, id: &str, list: &[Snapshot]) -> Result<(), EngineError> {
        self.root
            .write(&Self::snapshot_record(id), &serde_json::to_vec(list)?)?;
        Ok(())
    }

    /// Takes a snapshot of Space `id`'s home now. The Space must be locked (its disk closed). A
    /// Space that forgets has no snapshots.
    pub fn take_snapshot(&mut self, id: &str, reason: Reason) -> Result<Snapshot, EngineError> {
        let taken = self.snapshot_with(id, reason, None)?;
        self.tidy_snapshots(id)?;
        Ok(taken)
    }

    /// Takes a snapshot without removing any other. The caller removes those that are no longer
    /// kept.
    fn snapshot_with(
        &mut self,
        id: &str,
        reason: Reason,
        restored_to: Option<u64>,
    ) -> Result<Snapshot, EngineError> {
        // Only a Space that keeps its files, and whose disk is closed, can be copied.
        let r = self.record(id)?.clone();
        if r.disposable {
            return Err(EngineError::Throwaway(r.name));
        }
        if self.is_running(id) {
            return Err(EngineError::Running(r.name));
        }
        let src = self.top_path(id);
        if !src.exists() {
            return Err(EngineError::NoSuchSpace(id.into()));
        }
        // Name the snapshot by its time, with a number if that name is taken.
        let mut list = self.load_snapshots(id);
        let at = crate::now();
        let name = (0..)
            .map(|n| {
                if n == 0 {
                    format!("{at}")
                } else {
                    format!("{at}-{n}")
                }
            })
            .find(|n| !list.iter().any(|s| s.name == *n))
            .expect("a free name");
        let dir = self.snapshots_dir(id);
        fs::create_dir_all(&dir)?;
        let dest = dir.join(format!("{name}.top"));
        // On APFS this is a clone: nothing is copied until one side changes. It stays encrypted.
        fs::copy(&src, &dest)?;
        let snap = Snapshot {
            name,
            at,
            reason,
            pinned: false,
            restored_to,
            bytes: allocated(&dest),
            clean: self.ended_clean.get(id).copied(),
        };
        list.push(snap.clone());
        self.save_snapshots(id, &list)?;
        Ok(snap)
    }

    /// Returns Space `id`'s snapshots, newest first, each with why it is kept.
    pub fn snapshots(&self, id: &str) -> Vec<SnapshotInfo> {
        let list = self.load_snapshots(id);
        let retention = self
            .space(id)
            .map(|r| r.retention.unwrap_or_default())
            .unwrap_or_default();
        let kept = retain(&list, retention, crate::now());
        let mut out: Vec<SnapshotInfo> = list
            .into_iter()
            .filter_map(|s| {
                let why = kept.iter().find(|(n, _)| *n == s.name)?.1;
                Some(SnapshotInfo {
                    snapshot: s,
                    kept: why,
                })
            })
            .collect();
        out.sort_by(|a, b| {
            b.snapshot
                .at
                .cmp(&a.snapshot.at)
                .then(b.snapshot.name.cmp(&a.snapshot.name))
        });
        out
    }

    /// Deletes the snapshots that the Space's retention no longer keeps.
    pub fn tidy_snapshots(&mut self, id: &str) -> Result<(), EngineError> {
        let retention = self.record(id)?.retention.unwrap_or_default();
        let list = self.load_snapshots(id);
        let kept = retain(&list, retention, crate::now());
        let (keep, gone): (Vec<Snapshot>, Vec<Snapshot>) = list
            .into_iter()
            .partition(|s| kept.iter().any(|(n, _)| *n == s.name));
        if gone.is_empty() {
            return Ok(());
        }
        self.save_snapshots(id, &keep)?;
        for s in gone {
            let _ = fs::remove_file(self.snapshots_dir(id).join(format!("{}.top", s.name)));
        }
        Ok(())
    }

    /// Pins a snapshot, so that it is always kept, or unpins it.
    pub fn pin_snapshot(&mut self, id: &str, name: &str, pinned: bool) -> Result<(), EngineError> {
        let mut list = self.load_snapshots(id);
        let s = list
            .iter_mut()
            .find(|s| s.name == name)
            .ok_or_else(|| EngineError::NoSuchSnapshot(name.into()))?;
        s.pinned = pinned;
        self.save_snapshots(id, &list)?;
        self.tidy_snapshots(id)
    }

    /// Sets how many snapshots Space `id` keeps, and at once deletes those no longer kept.
    pub fn set_retention(&mut self, id: &str, r: Retention) -> Result<(), EngineError> {
        let rec = self
            .spaces_mut()
            .get_mut(id)
            .ok_or_else(|| EngineError::NoSuchSpace(id.into()))?;
        let before = rec.clone();
        rec.retention = Some(r.clamped());
        self.save_change(id, before)?;
        self.tidy_snapshots(id)
    }

    /// Puts snapshot `name` back as Space `id`'s home, and returns the snapshot of what was there
    /// before. The Space must be locked.
    pub fn restore_snapshot(&mut self, id: &str, name: &str) -> Result<Snapshot, EngineError> {
        let target = self
            .load_snapshots(id)
            .into_iter()
            .find(|s| s.name == name)
            .ok_or_else(|| EngineError::NoSuchSnapshot(name.into()))?;
        self.not_paused(id)?;
        // Save the present files, then put the snapshot's copy in their place with one rename.
        let before = self.snapshot_with(id, Reason::BeforeRestore, Some(target.at))?;
        let src = self.snapshots_dir(id).join(format!("{}.top", target.name));
        let top = self.top_path(id);
        let tmp = top.with_extension("restore.tmp");
        let began = std::time::Instant::now();
        fs::copy(&src, &tmp)?;
        fs::rename(&tmp, &top)?;
        // Older snapshots are deleted only now: the one just taken may have pushed `target` out of
        // the ones that are kept.
        crate::error::said(
            format_args!("{id}: its snapshots were not tidied"),
            self.tidy_snapshots(id),
        );
        sealedoff_devlog::took("disk", id, began, std::time::Duration::ZERO, || {
            "snapshot restored".into()
        });
        Ok(before)
    }

    /// Deletes all of a Space's snapshots, when the Space is deleted.
    pub(crate) fn delete_snapshots(&self, id: &str) {
        let _ = self.root.remove(&Self::snapshot_record(id));
        let _ = fs::remove_dir_all(self.snapshots_dir(id));
    }
}

/// Returns how many bytes a file takes on the disk.
fn allocated(p: &std::path::Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(p).map(|m| m.blocks() * 512).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(name: &str, at: u64) -> Snapshot {
        Snapshot {
            name: name.into(),
            at,
            reason: Reason::Lock,
            pinned: false,
            restored_to: None,
            bytes: 0,
            clean: None,
        }
    }

    /// The snapshot being restored must exist until it is restored, even though the one taken first
    /// replaces it as the newest of its day.
    #[test]
    fn restoring_does_not_delete_what_it_restores() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = crate::testkit::manager(dir.path());
        m.create(crate::kinds::Kind::Work, None).unwrap();
        let few = Retention {
            hours: 1,
            days: 1,
            weeks: 1,
        };
        m.set_retention("work", few).unwrap();
        let then = crate::testkit::content(&m.top_path("work"));
        let taken = m.take_snapshot("work", Reason::Lock).unwrap();
        // Put the older snapshot two hours back, at the start of today or of this week at the
        // earliest. It may then be from yesterday, but no other is newer.
        let mut list = m.load_snapshots("work");
        list[0].at -= 2 * 3600;
        m.save_snapshots("work", &list).unwrap();
        crate::testkit::change_disk(&m.top_path("work"));
        assert_ne!(crate::testkit::content(&m.top_path("work")), then);
        m.restore_snapshot("work", &taken.name).unwrap();
        assert_eq!(crate::testkit::content(&m.top_path("work")), then);
    }

    /// Goes through one list of snapshots with three retentions, and checks which stay and why.
    #[test]
    fn retention_keeps_the_last_hours_then_one_a_day_then_one_a_week() {
        let now = 100 * WEEK + 3 * DAY + 13 * 3600; // a fixed moment, 13:00 UTC
        let h = 3600;
        let list = vec![
            snap("a", now - h),            // within 24 h
            snap("b", now - 5 * h),        // within 24 h
            snap("c", now - 26 * h),       // yesterday: the day's newest
            snap("d", now - 30 * h),       // yesterday, older: goes
            snap("e", now - 3 * DAY),      // 3 days back: kept as its day's
            snap("f", now - 10 * DAY),     // 10 days back: its week's newest
            snap("g", now - 10 * DAY - h), // same week, older: goes
            snap("h", now - 40 * DAY),     // beyond 4 weeks: goes
            Snapshot {
                pinned: true,
                ..snap("p", now - 200 * DAY)
            },
        ];
        let kept = retain(&list, Retention::default(), now);
        let names: BTreeSet<&str> = kept.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["a", "b", "c", "e", "f", "p"].into_iter().collect());
        let why = |n: &str| kept.iter().find(|(x, _)| x == n).unwrap().1;
        assert_eq!(
            [why("a"), why("c"), why("e"), why("f"), why("p")],
            [
                Kept::Hours,
                Kept::Days,
                Kept::Days,
                Kept::Weeks,
                Kept::Pinned
            ]
        );
        // With fewer days kept, the snapshot from three days ago goes; this week's newest is kept
        // already.
        let tight = Retention {
            hours: 24,
            days: 2,
            weeks: 4,
        };
        let kept = retain(&list, tight, now);
        assert!(!kept.iter().any(|(n, _)| n == "e"));
        // With one hour, no days and no weeks, only the last hour and pinned snapshots are kept.
        let bare = Retention {
            hours: 1,
            days: 0,
            weeks: 0,
        };
        let names: Vec<String> = retain(&list, bare, now).into_iter().map(|x| x.0).collect();
        assert_eq!(names, ["p"], "a is exactly an hour old");
    }

    #[test]
    fn retention_is_kept_within_bounds() {
        let r = Retention {
            hours: 0,
            days: 999,
            weeks: 999,
        }
        .clamped();
        assert_eq!((r.hours, r.days, r.weeks), (1, 60, 52));
    }
}
