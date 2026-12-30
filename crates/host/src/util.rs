// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs work on the right thread, reads the Mac's clock, and names temporary files.
//!
//! A command from the page must not hold up the threads that serve the page, and the Mac's own
//! panels work only on the main thread. `blocking` and `on_main` are the two ways to respect that.
//!
//! Where it fits:
//! - Used by most of the app's modules; nothing here knows about Spaces.

use crate::engine::{App, Res};

/// Runs `f` on a thread that may wait, and returns its result. Commands that may wait for a lock, a
/// disk or a VM use it, so that the page's own threads stay free.
pub(crate) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Res<T> + Send + 'static,
) -> Res<T> {
    crate::shell::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
}

/// Runs `f` on the main thread, where the Mac's panels must run, and waits for its result.
pub(crate) async fn on_main<T: Send + 'static>(
    app: &App,
    f: impl FnOnce() -> T + Send + 'static,
) -> Res<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    app.handle.run_on_main_thread(move || {
        // Sending fails only when the command was dropped, and then nobody needs the answer.
        let _ = tx.send(f());
    });
    blocking(move || rx.recv().map_err(|e| e.to_string().into())).await
}

/// Returns a new, random name for a file in the same folder as `file`.
///
/// The caller writes the whole new file under that name and then renames it to `file`, so that a
/// write that fails leaves the older file as it was.
pub(crate) fn beside(file: &std::path::Path) -> std::io::Result<std::path::PathBuf> {
    let mut mark = [0u8; 8];
    getrandom::fill(&mut mark).map_err(|e| std::io::Error::other(e.to_string()))?;
    let name = format!(".sealedoff-{:016x}", u64::from_le_bytes(mark));
    Ok(file.with_file_name(name))
}

/// Returns the seconds since 1970, or 0 if the Mac's clock is set to before then.
pub(crate) fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// A moment in the Mac's own time zone, as its calendar and clock show it.
pub(crate) struct Local {
    pub year: i32,
    pub month: i32,
    pub day: i32,
    pub hour: i32,
    pub minute: i32,
    pub second: i32,
}

/// Converts `at`, in seconds since 1970, to the Mac's local time. Returns `None` if the time is out
/// of the calendar's range.
pub(crate) fn local(at: u64) -> Option<Local> {
    let at = libc::time_t::try_from(at).ok()?;
    // SAFETY: `tm` holds plain numbers and a pointer that may be null, so all zeros is a valid
    // value.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: both pointers are to local variables that live for the whole call.
    if unsafe { libc::localtime_r(&at, &mut tm) }.is_null() {
        return None;
    }
    Some(Local {
        year: tm.tm_year + 1900,
        month: tm.tm_mon + 1,
        day: tm.tm_mday,
        hour: tm.tm_hour,
        minute: tm.tm_min,
        second: tm.tm_sec,
    })
}

/// Returns when the day that contains `now` began by the Mac's own calendar. Both are in seconds
/// since 1970. If the Mac can't tell, it returns `now`.
pub(crate) fn day_start(now: u64) -> u64 {
    // SAFETY: `tm` holds plain numbers and a pointer that may be null, so all zeros is a valid
    // value.
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let at = now as libc::time_t;
    // SAFETY: both pointers are to local variables that live for the whole call.
    if unsafe { libc::localtime_r(&at, &mut tm) }.is_null() {
        return now;
    }
    (tm.tm_hour, tm.tm_min, tm.tm_sec) = (0, 0, 0);
    // -1 leaves it to the Mac whether summer time was in force at midnight.
    tm.tm_isdst = -1;
    // SAFETY: `tm` is a local variable, and `mktime` may correct its fields.
    let began = unsafe { libc::mktime(&mut tm) };
    u64::try_from(began).unwrap_or(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn today_began_at_the_macs_own_midnight() {
        let (now, began) = (unix_now(), day_start(unix_now()));
        // A day on which the clock goes back has 25 hours.
        assert!(began <= now && now - began < 25 * 3600);
        let (then, today) = (local(began).unwrap(), local(now).unwrap());
        assert_eq!((then.day, then.month), (today.day, today.month));
        // Where the clock goes forward at midnight, the day begins at one o'clock.
        assert!(then.hour <= 1 && then.minute == 0 && then.second == 0);
    }
}
