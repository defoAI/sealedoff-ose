// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Logs what comes from the VMs: what a VM's process prints, and what its guest writes on its
//! console.
//!
//! A guest's lines are only worth something beside what the Mac did at the same moment, so they go
//! into the same log. A guest that belongs to a Space that forgets is left out, because nothing of
//! such a Space may be kept.
//!
//! How it works:
//! 1. [`process_output`] reads the pipe of one VM process on a thread of its own, until the process
//!    ends.
//! 2. [`follow_consoles`] looks at the console logs in a folder four times a second, and logs what
//!    was added.
//! 3. [`private`] names a Space that forgets; its consoles are then skipped.
//!
//! Where it fits:
//! - The hypervisor crate passes each VM process's output to [`process_output`]. The app and the
//!   CLI call [`follow_consoles`], and the engine calls [`private`] when it starts a Space.
//! - The console logs are written by `crates/hypervisor/src/caplog.rs`.

use super::{lock, LOG};
use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// Logs what one of SealedOff's own processes (a Space's VMM) prints, line by line, on a thread
/// that lives until the output ends.
pub fn process_output(area: &'static str, space: &str, from: impl Read + Send + 'static) {
    let space = space.to_string();
    let _ = std::thread::Builder::new()
        .name("so-devlog-child".into())
        .spawn(move || {
            let mut from = BufReader::new(from);
            let mut l = Vec::new();
            loop {
                l.clear();
                // At most 64 KiB at a time: an attacker may control the process at the other end.
                match (&mut from).take(64 << 10).read_until(b'\n', &mut l) {
                    Ok(1..) => {}
                    _ => return,
                }
                let l = String::from_utf8_lossy(&l);
                if !l.trim().is_empty() {
                    crate::event!(Warn, area, &space, "{l}");
                }
            }
        });
}

/// Returns the ids of the Spaces that forget.
fn privates() -> &'static Mutex<HashSet<String>> {
    static P: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    P.get_or_init(Mutex::default)
}

/// Marks the Space `id` as one that forgets: the consoles of its guest and of its appliances (named
/// `<id>-…`) are not logged.
pub fn private(id: &str) {
    lock(privates()).insert(id.to_string());
}

/// Returns whether the VM `name` belongs to a Space that forgets: its name is the Space's id, alone
/// or followed by a separator and more.
fn is_private(name: &str) -> bool {
    lock(privates()).iter().any(|p| {
        name.strip_prefix(p.as_str())
            .is_some_and(|r| !r.starts_with(|c: char| c.is_ascii_alphanumeric()))
    })
}

/// Follows every guest's console log in `dir` (`<vm>.console.log`) from now on, so that what a
/// guest says stands beside what the Mac did at that moment.
pub fn follow_consoles(dir: &Path) {
    if LOG.get().is_none() {
        return;
    }
    let dir = dir.to_path_buf();
    // What is in the files already comes from earlier runs, and is skipped.
    let mut read: HashMap<PathBuf, u64> = consoles(&dir).into_iter().collect();
    let _ = std::thread::Builder::new()
        .name("so-devlog-guests".into())
        .spawn(move || loop {
            std::thread::sleep(Duration::from_millis(250));
            for (path, len) in consoles(&dir) {
                let at = read.entry(path.clone()).or_insert(0);
                // The file is shorter than before: it reached its size limit and was started over.
                if len < *at {
                    *at = 0;
                }
                if len > *at {
                    *at = console(&path, *at).unwrap_or(len);
                }
            }
        });
}

/// Lists the console logs in `dir`, each with its size.
fn consoles(dir: &Path) -> Vec<(PathBuf, u64)> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().ends_with(".console.log"))
        .filter_map(|e| Some((e.path(), e.metadata().ok()?.len())))
        .collect()
}

/// Logs the whole lines of `path` from offset `at` on. Returns the offset to read from next time.
fn console(path: &Path, at: u64) -> std::io::Result<u64> {
    use std::io::{Seek, SeekFrom};
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name = name.trim_end_matches(".console.log");
    let mut f = File::open(path)?;
    f.seek(SeekFrom::Start(at))?;
    let mut new = Vec::new();
    f.take(1 << 20).read_to_end(&mut new)?;
    let whole = match new.iter().rposition(|b| *b == b'\n') {
        Some(i) => i + 1,
        // A line that is still unfinished after a megabyte is logged as it is.
        None if new.len() == 1 << 20 => new.len(),
        None => return Ok(at),
    };
    if !is_private(name) {
        for l in String::from_utf8_lossy(&new[..whole]).lines() {
            if !l.trim().is_empty() {
                crate::event!(Info, "guest", name, "{l}");
            }
        }
    }
    Ok(at + whole as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_space_that_forgets_and_its_appliances_are_private_and_no_other() {
        private("t_1");
        assert!(is_private("t_1") && is_private("t_1-tor"));
        assert!(!is_private("t_10") && !is_private("work"));
    }
}
