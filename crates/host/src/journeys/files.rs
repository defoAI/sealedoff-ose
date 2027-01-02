// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Sends, saves and looks for files, for the journeys about files.
//!
//! The Mac's side of these journeys is in the state folder of the run: `Downloads` stands for the
//! user's Downloads folder, and `mac-files` holds the files that are sent from the Mac. The names
//! and contents come from `crates/guest-check`, which the check app inside the Spaces shares.
//!
//! Where it fits:
//! - The commands are called by the journeys about sending, throwaways, templates and Space files
//!   (the Mac app's journeys).
//! - [`pretend_space_file`] is asked by `../spacefile.rs` before it opens the Mac's save panel.

use super::enabled;
use crate::shell::{Handle, Shared};
use sealedoff_command::command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// Sends files from the Mac, as Finder's *Send to a Space…* does, and returns the path of the last
/// one.
///
/// It sends the check file; or with `folder` the check folder; or with `named` the files whose
/// names are in other scripts. `mode` is `move`, or anything else for a copy.
#[command]
pub fn test_finder_send(
    app: Shared<'_>,
    mode: String,
    folder: Option<bool>,
    named: Option<bool>,
) -> Result<String, String> {
    let dir = crate::engine::state_dir().join("mac-files");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let files = if named == Some(true) {
        let mut all = Vec::new();
        for (name, text) in sealedoff_guest_check::NAMED_FILES {
            let f = dir.join(name);
            std::fs::write(&f, text).map_err(|e| e.to_string())?;
            all.push(f);
        }
        all
    } else if folder == Some(true) {
        let top = dir.join("sealedoff-check-folder");
        for (name, text) in sealedoff_guest_check::CHECK_FOLDER_FILES {
            let f = top.join(name);
            std::fs::create_dir_all(f.parent().unwrap()).map_err(|e| e.to_string())?;
            std::fs::write(f, text).map_err(|e| e.to_string())?;
        }
        vec![top]
    } else {
        let file = dir.join(CHECK_FILE_NAME);
        std::fs::write(&file, sealedoff_guest_check::CHECK_FILE_TEXT).map_err(|e| e.to_string())?;
        vec![file]
    };
    let last = files.last().map(|f| f.to_string_lossy().into_owned());
    let mode = match mode.as_str() {
        "move" => sealedoff_protocol::SendMode::Move,
        _ => sealedoff_protocol::SendMode::Copy,
    };
    app.desktop
        .send_from_mac(files, mode)
        .map_err(|e| e.to_string())?;
    Ok(last.unwrap_or_default())
}

/// Returns what files sent to the Mac have left in the run's Downloads folder: all names there, the
/// check file's text if it is there, and whether the Mac file `path` still exists.
#[command]
pub fn test_downloads(path: Option<String>) -> (Vec<String>, Option<String>, bool) {
    let dir = crate::engine::state_dir().join("Downloads");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    let text = std::fs::read_to_string(dir.join(CHECK_FILE_NAME)).ok();
    (
        names,
        text,
        path.is_some_and(|p| std::path::Path::new(&p).exists()),
    )
}

/// Returns whether the whole check folder is in the run's Downloads folder, each file with the
/// right text.
#[command]
pub fn test_folder_arrived() -> bool {
    let top = crate::engine::state_dir().join("Downloads/sealedoff-check-folder");
    sealedoff_guest_check::CHECK_FOLDER_FILES
        .iter()
        .all(|(name, text)| std::fs::read_to_string(top.join(name)).is_ok_and(|t| t == *text))
}

/// Makes a send from a Space wait `ms` milliseconds after each piece, so that a journey can cancel
/// it halfway. 0 means no wait.
#[command]
pub fn test_send_pace(app: Shared<'_>, ms: u64) {
    app.desktop
        .set_send_pace(std::time::Duration::from_millis(ms));
}

/// Opens Files in Space `id` at `path`, which starts at its home folder. A file is shown selected.
#[command]
pub fn test_open_files_at(app: Shared<'_>, id: String, path: Vec<String>) -> Result<(), String> {
    app.desktop
        .open_files_at(&id, &path)
        .map_err(|e| e.to_string())
}

/// Returns how many bytes are free in the home of Space `id`. After a cancelled send it must be as
/// many as before.
#[command]
pub fn test_room(app: Shared<'_>, id: String) -> Result<u64, String> {
    app.desktop.room(&id).map_err(|e| e.to_string())
}

/// Returns how many of the files with names in other scripts are in the run's Downloads folder,
/// whole and under their own names.
#[command]
pub fn test_named_arrived() -> usize {
    let dir = crate::engine::state_dir().join("Downloads");
    sealedoff_guest_check::NAMED_FILES
        .iter()
        .filter(|(name, text)| std::fs::read_to_string(dir.join(name)).is_ok_and(|t| t == *text))
        .count()
}

/// Returns the files in the state folder that contain one of `needles`, in their path or in their
/// contents.
///
/// After a throwaway has ended, there must be none with its id or name. Disk images are left out,
/// and of files of 64 MB or more only the path is looked at. All needles are looked for in one pass
/// on several threads, because a run leaves hundreds of megabytes.
#[command]
pub async fn test_state_mentions(needles: Vec<String>) -> Vec<String> {
    // Returns whether `all` contains `part`. This uses the C library's search, because this build
    // is not optimised and has hundreds of megabytes to search.
    fn holds(all: &[u8], part: &[u8]) -> bool {
        // SAFETY: both slices outlive the call, and it is given the length of each.
        let at = unsafe {
            libc::memmem(
                all.as_ptr().cast(),
                all.len(),
                part.as_ptr().cast(),
                part.len(),
            )
        };
        !at.is_null()
    }
    /// Collects every file under `dir` with its size, but no disk images.
    fn walk(dir: &std::path::Path, out: &mut Vec<(std::path::PathBuf, u64)>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            // An image holds gigabytes of a system's own files, and never a record.
            if p.extension().is_some_and(|x| x == "img") {
                continue;
            }
            if p.is_dir() {
                walk(&p, out);
            } else {
                out.push((p, e.metadata().map_or(u64::MAX, |m| m.len())));
            }
        }
    }
    let started = std::time::Instant::now();
    let mut files = Vec::new();
    walk(&crate::engine::state_dir(), &mut files);
    let (count, bytes) = (files.len(), files.iter().map(|f| f.1).sum::<u64>() >> 20);
    let next = AtomicUsize::new(0);
    let found = Mutex::new(Vec::new());
    // Six threads take one file after another from the list.
    std::thread::scope(|t| {
        for _ in 0..6 {
            t.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::SeqCst);
                let Some((p, len)) = files.get(i) else { return };
                let path = p.to_string_lossy();
                // The size is looked at first: a file this large is a Space's disk, which holds no
                // record that could be read.
                let bytes = (*len < 64 << 20).then(|| std::fs::read(p).ok()).flatten();
                let named = needles.iter().any(|n| {
                    path.contains(n.as_str())
                        || bytes.as_ref().is_some_and(|b| holds(b, n.as_bytes()))
                });
                if named {
                    found.lock().unwrap().push(path.into_owned());
                }
            });
        }
    });
    let took = started.elapsed().as_millis();
    if took > 1000 {
        eprintln!("SealedOff: looked through {count} files, {bytes} MB, in {took} ms");
    }
    let mut out = found.into_inner().unwrap();
    out.sort();
    out
}

/// The name of the check file, wherever it lands. The check app writes it in its home folder.
const CHECK_FILE_NAME: &str = "sealedoff-check.txt";

/// Returns the folder that holds the journeys' Space files.
fn space_file_dir() -> std::path::PathBuf {
    crate::engine::state_dir().join("journey-space-file")
}

/// Returns where *Save as a Space file…* saves, in place of the Mac's panel, or `None` if no test
/// runs.
pub fn pretend_space_file() -> Option<std::path::PathBuf> {
    enabled().then(|| space_file_dir().join("Saved.sealedoff"))
}

/// Makes a Space file with two files in it, as a maker's tool does, and offers it to the app as if
/// the user had opened it in Finder.
///
/// With `script` it brings a start-up script too, which takes two seconds and says who it is.
/// The app then shows what is in it. Nothing is added yet.
#[command]
pub fn test_space_file(
    app: Shared<'_>,
    handle: Handle,
    script: Option<bool>,
) -> Result<(), String> {
    use sealedoff_spacefile::source;
    let said = |e: std::io::Error| e.to_string();
    let dir = space_file_dir();
    let _ = std::fs::remove_dir_all(&dir);
    // The maker's folder: a card, and the files for the new Space.
    let folder = dir.join("notes");
    std::fs::create_dir_all(folder.join(source::FILES).join("Documents")).map_err(said)?;
    let card = source::starter("test.sealedoff.journey", "Journey notes")
        .replace("template = \"browser\"", "template = \"empty\"")
        .replace("internet    = \"any\" ", "internet    = \"none\"");
    std::fs::write(folder.join(source::CARD_FILE), card).map_err(said)?;
    std::fs::write(
        folder.join(source::FILES).join("Documents/note.txt"),
        "a note\n",
    )
    .map_err(said)?;
    std::fs::write(folder.join(source::FILES).join("hello.txt"), "hello\n").map_err(said)?;
    if script == Some(true) {
        use std::os::unix::fs::PermissionsExt;
        const RUN: &str =
            "#!/bin/sh\nset -eu\necho \"set up by uid $(id -u)\"\n(setsid sleep 600 &)\nsleep 2\n";
        let startup = folder.join(source::STARTUP);
        let run = startup.join(source::STARTUP_RUN);
        std::fs::create_dir_all(&startup).map_err(said)?;
        std::fs::write(&run, RUN).map_err(said)?;
        std::fs::set_permissions(&run, std::fs::Permissions::from_mode(0o755)).map_err(said)?;
        let names = startup.join(source::STARTUP_NAMES);
        std::fs::write(names, "files.startup.test\n").map_err(said)?;
    }
    // The folder is packed into one file, and the page is told of it.
    let packed =
        source::read_folder(&folder).map_err(|f| format!("the card broke {} rules", f.len()))?;
    let out = dir.join("Journey notes.sealedoff");
    let file = std::fs::File::create(&out).map_err(said)?;
    packed.write(file, None, None).map_err(said)?;
    app.space_files.offer(out);
    handle.emit("space-file", ());
    Ok(())
}

/// Reads the Space file that the journey saved, and returns its Space's name and how many files and
/// folders are in it.
#[command]
pub fn test_space_file_saved() -> Result<(String, u64), String> {
    let path = space_file_dir().join("Saved.sealedoff");
    let read = sealedoff_engine::spacefile::read(&path, None).map_err(|r| r.to_string())?;
    let card = &read.opened.card;
    let entries = card
        .part(sealedoff_spacefile::PartKind::Files)
        .map(|p| p.entries)
        .unwrap_or(0);
    Ok((card.name.clone(), entries))
}
