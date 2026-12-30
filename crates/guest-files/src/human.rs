// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Writes when a file was last changed, as the Space's language and region write it.
//!
//! The month names and the order of a date are lines of the language's table, because Files has no
//! library for dates. Sizes are written by `crates/words`.
//!
//! Where it fits:
//! - Called by `view.rs` for the list's *Modified* column.
//! - `language.rs` decides between the 12-hour and the 24-hour clock.

use sealedoff_words::Words;

/// Returns "Today 14:05", "Yesterday 2:05 pm" or "8 Nov 2026" for the time `t`.
///
/// `t` and `now` are Unix seconds; `offset` is how far local time is ahead of UTC, in seconds.
pub fn modified(w: &Words, t: i64, now: i64, offset: i64) -> String {
    // Any time can stand on a disk, so the sum must not overflow.
    let local = t.saturating_add(offset);
    let day = local.div_euclid(86_400);
    let today = (now + offset).div_euclid(86_400);
    if day == today || day == today - 1 {
        let time = clock(w, local.rem_euclid(86_400));
        let key = if day == today {
            "filesApp.today"
        } else {
            "filesApp.yesterday"
        };
        return w.t(key, &[("time", &time)]);
    }
    let (y, month, d) = civil_from_days(day);
    let month = w.t(&format!("filesApp.month.{month}"), &[]);
    w.t(
        "filesApp.date",
        &[
            ("d", &d.to_string()),
            ("month", &month),
            ("y", &y.to_string()),
        ],
    )
}

/// Returns the time of day, `secs` seconds after midnight, on the region's clock.
fn clock(w: &Words, secs: i64) -> String {
    let (h, m) = (secs / 3600, secs % 3600 / 60);
    let mm = format!("{m:02}");
    let time = |h: String| w.t("filesApp.time", &[("h", &h), ("mm", &mm)]);
    if w.region().hour24 {
        return time(format!("{h:02}"));
    }
    let half = if h < 12 {
        "filesApp.time.am"
    } else {
        "filesApp.time.pm"
    };
    let twelve = if h % 12 == 0 { 12 } else { h % 12 };
    w.t(half, &[("time", &time(twelve.to_string()))])
}

/// Turns days since 1970-01-01 into a date: year, month (1–12) and day (1–31). The Gregorian
/// calendar is used for all years. This is Howard Hinnant's `civil_from_days`.
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::language::Language;
    use std::collections::HashMap;

    // The time that the tests take as now: 2026-11-08 14:05:00 UTC.
    const NOW: i64 = 1_794_146_700;

    /// Today and yesterday are days of local time, and any time on a disk is accepted.
    #[test]
    fn dates() {
        let w = &Language::of("en-GB", None).words;
        let at = |t, offset| modified(w, t, NOW, offset);
        assert_eq!(at(NOW, 0), "Today 14:05");
        assert_eq!(at(NOW - 86_400, 0), "Yesterday 14:05");
        assert_eq!(at(NOW - 2 * 86_400, 0), "6 Nov 2026");
        // An hour east of UTC: 15:05 local.
        assert_eq!(at(NOW, 3600), "Today 15:05");
        // 23:30 UTC on the 7th is 00:30 on the 8th in UTC+1: today by that clock, yesterday in UTC.
        let late = NOW - (14 * 3600 + 5 * 60) - 1800;
        assert_eq!(at(late, 0), "Yesterday 23:30");
        assert_eq!(at(late, 3600), "Today 00:30");
        assert_eq!(at(0, 0), "1 Jan 1970");
        assert_eq!(at(-86_400, 0), "31 Dec 1969");
        // A disk can hold any time at all.
        at(i64::MAX, 3600);
        at(i64::MIN, -3600);
        assert_eq!(civil_from_days(20_513), (2026, 3, 1));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
    }

    /// The region chooses the clock, and the language the order of a date.
    #[test]
    fn the_regions_clock_and_the_languages_order() {
        let us = &Language::of("en-GB", Some("en-AU")).words;
        assert_eq!(modified(us, NOW, NOW, 0), "Today 2:05 pm");
        let midnight = NOW - (14 * 3600 + 5 * 60);
        assert_eq!(modified(us, midnight, NOW, 0), "Today 12:00 am");
        assert_eq!(modified(us, midnight + 12 * 3600, NOW, 0), "Today 12:00 pm");
        let lines = [
            ("filesApp.date", "{y}年{month}{d}日"),
            ("filesApp.month.11", "11月"),
            ("filesApp.today", "今日 {time}"),
        ];
        let own: HashMap<_, _> = lines
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let ja = &Language::with("ja", false, own, None).words;
        assert_eq!(modified(ja, NOW, NOW, 0), "今日 14:05");
        assert_eq!(modified(ja, NOW - 2 * 86_400, NOW, 0), "2026年11月6日");
    }
}
