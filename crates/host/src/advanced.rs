// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The commands behind the Advanced screens: Rules, Snapshots, Audit log, and Engine & keys.
//!
//! Each command reads something from the engine, or asks it to change one thing. The engine's lines
//! are handed over as keys, ids and numbers, and the page puts them into words. Only the copy of
//! the Audit log that the user saves is put into words here.
//!
//! Where it fits:
//! - Called by the page. `engine/mod.rs` lists the commands.
//! - The rules, the log and the checks themselves are in `crates/engine` (`rules.rs`, `audit.rs`,
//!   `report.rs`).

use crate::engine::{csv, downloads_file, engine, Refused, Res};
use crate::shell::Shared;
use crate::spaces::{endpoint, endpoint_id, parse_crossing};
use sealedoff_command::command;
use sealedoff_desktop_macos::Strings;
use sealedoff_engine::audit::Seal;
use sealedoff_engine::snapshots::{Retention, SnapshotInfo};
use sealedoff_policy::{Endpoint, Kind as Crossing};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Returns the word the page knows a kind of crossing by.
fn kind_name(k: Crossing) -> &'static str {
    match k {
        Crossing::Paste => "paste",
        Crossing::File => "file",
    }
}

/// One *always allow*: the kind of crossing, and the two ends it holds for.
#[derive(Serialize)]
pub struct AlwaysRule {
    /// The kind of crossing: `paste` or `file`.
    kind: &'static str,
    from: String,
    to: String,
}

/// One cell of a grid on the Rules screen: what happens to a crossing from one end to another.
#[derive(Serialize)]
pub struct Cell {
    from: String,
    to: String,
    /// How the policy would decide this crossing now: `allow`, `ask` or `block`.
    verdict: &'static str,
}

/// Everything the Rules screen shows.
#[derive(Serialize)]
pub struct RulesView {
    always: Vec<AlwaysRule>,
    /// Every *Always use this device in this Space*.
    devices: Vec<DeviceRule>,
    /// Pasting text between every two Spaces and the Mac. The Spaces come first, then `mac`.
    paste: Vec<Cell>,
    /// Sending files between the same ends.
    files: Vec<Cell>,
}

/// Returns the Rules screen: the two grids of crossings, and every rule the user made.
#[command]
pub async fn rules_view(app: Shared<'_>) -> Res<RulesView> {
    engine(app, |m| {
        // The ends of the grids: every Space that is not a throwaway, and the Mac.
        let mut ends: Vec<Endpoint> = m
            .spaces()
            .filter(|r| !r.throwaway)
            .map(|r| Endpoint::Space(r.id.clone()))
            .collect();
        ends.push(Endpoint::Mac);
        let cells = |k| {
            m.crossing_grid(k, &ends)
                .into_iter()
                .map(|(f, t, v)| Cell {
                    from: endpoint_id(&f),
                    to: endpoint_id(&t),
                    verdict: crate::spaces::verdict_key(v),
                })
                .collect()
        };
        Ok(RulesView {
            always: m
                .always_rules()
                .into_iter()
                .map(|(k, f, t)| AlwaysRule {
                    kind: kind_name(k),
                    from: endpoint_id(&f),
                    to: endpoint_id(&t),
                })
                .collect(),
            devices: m
                .device_rules()
                .iter()
                .map(|r| DeviceRule {
                    space: r.space.clone(),
                    name: r.name.clone(),
                    vendor: r.vendor,
                    product: r.product,
                    serial: r.serial.clone(),
                })
                .collect(),
            paste: cells(Crossing::Paste),
            files: cells(Crossing::File),
        })
    })
    .await
}

/// A device that always goes to one Space when both are there (DV-9).
#[derive(Serialize)]
pub struct DeviceRule {
    space: String,
    /// The name the device gave itself when the rule was made. It is untrusted, so it is shown as
    /// plain text only.
    name: String,
    vendor: u16,
    product: u16,
    serial: String,
}

/// Takes an *Always use* back: the user is asked about the device again.
#[command]
pub async fn device_rule_stop(
    app: Shared<'_>,
    space: String,
    vendor: u16,
    product: u16,
    serial: String,
) -> Res<()> {
    engine(app, move |m| {
        let rule = m
            .device_rules()
            .iter()
            .find(|r| {
                r.space == space && r.vendor == vendor && r.product == product && r.serial == serial
            })
            .cloned();
        match rule {
            Some(r) => m.device_rule_stop(&r).map(|_| ()),
            None => Ok(()),
        }
    })
    .await
}

/// Takes an *always allow* back: that crossing is asked about again. Fails if `kind` is not a kind
/// of crossing.
#[command]
pub async fn remove_always_allow(
    app: Shared<'_>,
    kind: String,
    from: String,
    to: String,
) -> Res<()> {
    let kind = parse_crossing(&kind).ok_or("unknown crossing")?;
    engine(app, move |m| {
        m.remove_always_allow(kind, endpoint(from), endpoint(to))
    })
    .await
}

/// One Space's snapshots, and the rule for how long they are kept.
#[derive(Serialize)]
pub struct SpaceSnapshots {
    id: String,
    retention: Retention,
    list: Vec<SnapshotInfo>,
}

/// Returns every Space's snapshots, newest first. Throwaways have none and are left out.
#[command]
pub async fn all_snapshots(app: Shared<'_>) -> Res<Vec<SpaceSnapshots>> {
    engine(app, |m| {
        let ids: Vec<(String, Retention)> = m
            .spaces()
            .filter(|r| !r.throwaway)
            .map(|r| (r.id.clone(), r.retention.unwrap_or_default()))
            .collect();
        Ok(ids
            .into_iter()
            .map(|(id, retention)| SpaceSnapshots {
                list: m.snapshots(&id),
                id,
                retention,
            })
            .collect())
    })
    .await
}

/// One line of the Audit log, as the page gets it.
#[derive(Serialize)]
pub struct AuditRow {
    at: u64,
    /// The key of the line's sentence in the strings table.
    key: String,
    kind: &'static str,
    /// What checking the line has shown.
    seal: Seal,
    from: String,
    to: String,
    /// How many things the line is about, if it counts them.
    count: Option<u32>,
    bytes: Option<u64>,
    /// What became of it, as [`outcome`] returns it.
    outcome: &'static str,
}

/// Turns the engine's log lines into the page's.
fn rows(entries: Vec<sealedoff_engine::audit::AuditEntry>) -> Vec<AuditRow> {
    let row = |e: sealedoff_engine::audit::AuditEntry| AuditRow {
        at: e.entry.at,
        from: endpoint_id(&e.entry.from),
        to: endpoint_id(&e.entry.to),
        outcome: outcome(&e.entry.key),
        key: e.entry.key,
        kind: e.kind,
        seal: e.seal,
        count: e.entry.count,
        bytes: e.entry.bytes,
    };
    entries.into_iter().map(row).collect()
}

/// Everything the Audit log screen shows.
#[derive(Serialize)]
pub struct AuditView {
    entries: Vec<AuditRow>,
    /// What the check of the log found.
    check: sealedoff_engine::audit::AuditCheck,
    keep_days: u32,
    keep_choices: Vec<u32>,
}

/// Returns every line the Audit log holds, and whether the log is whole.
#[command]
pub async fn audit(app: Shared<'_>) -> Res<AuditView> {
    engine(app, |m| {
        let a = m.audit();
        Ok(AuditView {
            entries: rows(a.entries),
            check: a.check,
            keep_days: a.keep_days,
            keep_choices: a.keep_choices,
        })
    })
    .await
}

/// Sets for how many days the Audit log keeps its lines.
#[command]
pub async fn set_audit_keep(app: Shared<'_>, days: u32) -> Res<()> {
    engine(app, move |m| m.set_audit_keep(days)).await
}

/// Returns what became of the thing a log line is about, as the last part of an `adv.out.` key in
/// words/en.js.
fn outcome(key: &str) -> &'static str {
    match key {
        "feed.paste.allowed" | "feed.file.allowed" | "feed.files.copied" | "feed.files.moved"
        | "feed.sameSpace" => "allowed",
        "feed.paste.askedAllowed"
        | "feed.files.copiedAsked"
        | "feed.files.movedAsked"
        | "feed.project" => "yes",
        "feed.paste.askedRefused" => "no",
        "feed.paste.asked" | "feed.file.asked" => "asked",
        "feed.paste.blocked" | "feed.file.blocked" | "feed.files.refused" => "refused",
        "feed.net.blocked" => "blocked",
        k if k.starts_with("feed.own.tries") => "tries",
        k if k.starts_with("feed.safety.") => "safety",
        _ => "noted",
    }
}

/// Returns a line of the log as a sentence, worded as `said` in words/en.js words it.
///
/// A line with a count uses the sentence's counted form if it has one. A crossing that was asked
/// about (its key ends in `Asked`) shares that form with one that was not.
fn sentence(s: &Strings, e: &AuditRow, from: &str, to: &str) -> String {
    let vars = [("from", from), ("to", to)];
    let (key, one) = match e.key.strip_suffix(".one") {
        Some(k) => (k, true),
        None => (e.key.strip_suffix(".many").unwrap_or(&e.key), false),
    };
    let base = key.strip_suffix("Asked").unwrap_or(key);
    match e.count.or(one.then_some(1)) {
        Some(n) if s.has(&format!("{base}.many")) => s.plural(base, n.into(), &vars),
        _ => s.t(&e.key, &vars),
    }
}

/// Returns the time `at`, in seconds since 1970, as `2026-11-08T14:02:00.000Z`.
fn utc(at: u64) -> String {
    // SAFETY: `tm` is plain integers and a pointer, so all zeroes is a valid value, and both
    // arguments outlive the call.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::gmtime_r(&(at as libc::time_t), &mut tm);
        tm
    };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.000Z",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}

/// Returns when the log's range `range` begins, seen from `now`: at the start of the Mac's own day,
/// a number of days ago, or at the very beginning. `None` for a word that is no range.
fn since(range: &str, now: u64) -> Option<u64> {
    // The length of a day, in seconds.
    const DAY: u64 = 86_400;
    match range {
        "today" => Some(crate::util::day_start(now)),
        "week" => Some(now.saturating_sub(7 * DAY)),
        "month" => Some(now.saturating_sub(30 * DAY)),
        "all" => Some(0),
        _ => None,
    }
}

/// Returns a copy of `entries` as text, oldest first, with each line's sentence and outcome.
///
/// The copy says no more than the log holds, which never has a file's name. Unlike the log, it is
/// not sealed. `name` turns an end's id into the name the user knows.
fn copy_of(
    entries: &[AuditRow],
    name: impl Fn(&str) -> String,
    s: &Strings,
    format: Format,
) -> String {
    #[derive(Serialize)]
    // One line of the copy. Its fields are the columns of the CSV and the keys of the JSON.
    struct Line<'a> {
        at: String,
        kind: &'a str,
        key: &'a str,
        from: &'a str,
        to: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        count: Option<u32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        bytes: Option<u64>,
        text: String,
        seal: Seal,
    }
    let mut out = String::new();
    if format == Format::Csv {
        out += &s.t("adv.audit.csvHead", &[]);
        out.push('\n');
    }
    for e in entries {
        let (from, to) = (name(&e.from), name(&e.to));
        let line = Line {
            at: utc(e.at),
            kind: e.kind,
            key: &e.key,
            from: &e.from,
            to: &e.to,
            count: e.count,
            bytes: e.bytes,
            text: sentence(s, e, &from, &to),
            seal: e.seal,
        };
        let json = serde_json::to_value(&line).unwrap_or_default();
        out += &match format {
            Format::Json => serde_json::to_string(&line).unwrap_or_default(),
            Format::Csv => [
                &line.at,
                line.kind,
                &from,
                &to,
                &line.text,
                &s.t(&format!("adv.out.{}", e.outcome), &[]),
                json["seal"].as_str().unwrap_or_default(),
            ]
            .map(csv)
            .join(","),
        };
        out.push('\n');
    }
    out
}

/// The kinds of file a copy of the log can be saved as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Csv,
    Json,
}

/// Saves a copy of the log's lines of `range` in Downloads, and returns the file's name.
///
/// The copy is made from the engine's own record, never from what the page shows. Saving it is
/// itself noted in the log.
#[command]
pub async fn save_audit_copy(app: Shared<'_>, format: Format, range: String) -> Res<String> {
    let from = since(&range, crate::util::unix_now()).ok_or("no such range")?;
    // The lines and the Spaces' names are read under the engine's lock.
    let (rows, names) = engine(app, move |m| {
        let mut rows = rows(m.audit().entries);
        rows.retain(|e| e.at >= from);
        let names: HashMap<String, String> =
            m.spaces().map(|r| (r.id.clone(), r.name.clone())).collect();
        Ok((rows, names))
    })
    .await?;
    // The copy is made and written without the lock: the log may hold 20,000 lines.
    let path = crate::shell::spawn_blocking(move || {
        let s = Strings::load();
        let name = |id: &str| match id {
            "mac" => s.t("feed.mac", &[]),
            _ => names.get(id).cloned().unwrap_or_else(|| id.into()),
        };
        let extension = match format {
            Format::Csv => "csv",
            Format::Json => "json",
        };
        let path = downloads_file("sealedoff-log", extension);
        std::fs::write(&path, copy_of(&rows, name, &s, format)).map(|()| path)
    })
    .await
    .map_err(Refused::other)?
    .map_err(Refused::other)?;
    engine(app, |m| m.note_audit_saved()).await?;
    let file = path.file_name().unwrap_or_default();
    Ok(file.to_string_lossy().into_owned())
}

/// Everything the Engine & keys screen shows.
#[derive(Serialize)]
pub struct EngineView {
    #[serde(flatten)]
    report: sealedoff_engine::report::Report,
    /// Whether the private half of the image signing key is on this Mac, as it is in development. A
    /// release is signed with another key.
    dev_signing_key: bool,
    version: &'static str,
    /// The names of the Spaces that the master password doesn't open yet.
    waiting: Vec<String>,
    /// Which version of the terms was agreed to, as recorded.
    terms: sealedoff_engine::terms::Standing,
}

/// Runs every check of Engine & keys now, and returns the results.
#[command]
pub async fn engine_report(app: Shared<'_>) -> Res<EngineView> {
    let dev = crate::engine::image_key_path()
        .map(|p| p.with_file_name("image.key").exists())
        .unwrap_or(false);
    engine(app, move |m| {
        let waiting = m
            .without_fallback()
            .iter()
            .filter_map(|id| m.space(id).map(|r| r.name.clone()))
            .collect();
        Ok(EngineView {
            report: m.engine_report(),
            dev_signing_key: dev,
            version: env!("CARGO_PKG_VERSION"),
            waiting,
            terms: m.terms_standing(),
        })
    })
    .await
}

/// Shows SealedOff's folder in Finder.
#[command]
pub fn show_state_folder() -> Res<()> {
    sealedoff_platform_macos::files::open([crate::engine::state_dir()]).map_err(Refused::other)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The length of a day, in seconds.
    const DAY: u64 = 86_400;
    /// The moment the tests take for now, in seconds since 1970.
    const NOW: u64 = 1_794_200_000;

    /// Returns a line of the log for the tests.
    fn line(at: u64, key: &str, from: &str, to: &str, count: Option<u32>) -> AuditRow {
        AuditRow {
            at,
            key: key.into(),
            kind: sealedoff_engine::audit::kind_of(key),
            seal: Seal::Sealed,
            from: from.into(),
            to: to.into(),
            count,
            bytes: count.map(|n| u64::from(n) * 1000),
            outcome: outcome(key),
        }
    }

    /// Returns the copy of `entries` for the tests, with English words.
    fn copy(entries: &[AuditRow], format: Format) -> String {
        let name = |id: &str| match id {
            "mac" => "your Mac".to_string(),
            "odd" => "Odd, \"quoted\"".to_string(),
            _ => "Work".to_string(),
        };
        copy_of(entries, name, &Strings::of("en", None), format)
    }

    #[test]
    fn a_copy_holds_sentences_and_outcomes_and_no_more_than_the_log() {
        let entries = [
            line(NOW - DAY, "feed.files.copiedAsked", "work", "mac", Some(3)),
            line(NOW - 60, "feed.paste.blocked", "odd", "work", None),
        ];
        let text = sealedoff_words::plain(&copy(&entries, Format::Csv));
        let csv: Vec<&str> = text.lines().collect();
        assert_eq!(csv[0], "time,kind,space,to,what,outcome,seal");
        assert_eq!(csv[1], "2026-11-08T04:53:20.000Z,crossing,Work,your Mac,Copied 3 files from Work to your Mac.,Asked · yes,sealed");
        assert!(
            csv[2].contains(",\"Odd, \"\"quoted\"\"\",Work,"),
            "{}",
            csv[2]
        );
        assert_eq!(csv.len(), 3);

        let json = copy(&entries, Format::Json);
        let lines: Vec<serde_json::Value> = json
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(
            (&lines[0]["count"], &lines[0]["bytes"]),
            (&3.into(), &3000.into())
        );
        assert_eq!(lines[0]["seal"], "sealed");
        assert!(lines[1].get("count").is_none());
        assert_eq!(copy(&[], Format::Json), "");
    }

    #[test]
    fn a_range_begins_where_the_screen_says() {
        assert_eq!(since("all", NOW), Some(0));
        assert_eq!(since("week", NOW), Some(NOW - 7 * DAY));
        assert_eq!(since("month", NOW), Some(NOW - 30 * DAY));
        assert_eq!(since("ever", NOW), None);
        let today = since("today", NOW).unwrap();
        assert!(today <= NOW && NOW - today < 25 * 3600);
        assert_eq!(since("today", today), Some(today));
        assert!(since("today", today - 1).unwrap() < today);
    }
}
