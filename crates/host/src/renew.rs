// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Gets a newer SealedOff, makes sure that it is ours, and puts it in the place of this one.
//!
//! How it works:
//! 1. [`place`] says where this app is, if it can be replaced there.
//! 2. [`get`] downloads the disk image that a signed release note names. Its size and SHA-256 must
//!    be the note's, and it must be signed by DefoAI and notarised by Apple, before it is opened.
//! 3. The app in it is copied beside SealedOff's own files. The copy must be whole, signed by
//!    DefoAI and of the note's version.
//! 4. [`put`] exchanges the two apps in one step. So there is always a whole app in the place, also
//!    if the power fails. It runs when every Space is closed, as SealedOff ends.
//!
//! A download that fails any check is deleted, and there is no way round the checks. SealedOff never
//! asks for the Mac's password: where it may not replace itself, the user is told where to get the
//! new version.
//!
//! Where it fits:
//! - `newer.rs` reads the note and decides when these run.

use sealedoff_image::release::{version, Note, Version, MOST};
use std::ffi::{CString, OsStr};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard};

/// Where the disk images of the releases are.
const DOWNLOADS: &str = "https://downloads.sealedoff.app/";
/// The Apple team that signs every release.
const TEAM: &str = "94T9KTR22C";
/// The free room that an update needs, in bytes: the download, two copies of the app of about
/// 200 MB, and as much again so that the disk is not filled to the end.
const ROOM: u64 = 1 << 30;
/// The name of the folder where the disk image is opened.
const VOLUME: &str = "volume";
/// How much is copied at a time.
const PIECE: usize = 1 << 20;

/// Why there is no update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Why {
    /// It did not work this time, for example without the internet. It is tried again.
    Later(String),
    /// It arrived, but something on this Mac is in the way. It is not fetched again for a day.
    Stuck(String),
    /// What arrived is not what we released.
    NotOurs(String),
}

/// An app that was checked and can take this one's place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Renewal {
    /// The checked copy.
    app: PathBuf,
    /// Everything in it when it was checked.
    holds: Vec<Entry>,
}

/// Makes the reason for trying again out of any error.
fn later(e: impl std::fmt::Display) -> Why {
    Why::Later(e.to_string())
}

/// Returns the version of this Mac's macOS, such as "27.0".
pub(crate) fn macos() -> Option<String> {
    let mut said = [0u8; 32];
    let mut size = said.len();
    // SAFETY: the name ends in a zero byte, and at most `size` bytes are written to `said`.
    let rc = unsafe {
        libc::sysctlbyname(
            c"kern.osproductversion".as_ptr(),
            said.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    let text = std::ffi::CStr::from_bytes_until_nul(&said).ok()?;
    (rc == 0).then(|| text.to_str().ok().map(Into::into))?
}

/// Returns the engine inside the app `app`.
fn engine_in(app: &Path) -> PathBuf {
    app.join("Contents/Resources/SealedOff Engine.app")
}

/// Fetches a file from our website with the Mac's own curl, which gets no settings and nothing of
/// ours in its environment. No redirect is followed.
fn curl(most: u64, seconds: &str, more: &[&OsStr]) -> Option<Vec<u8>> {
    let child = Command::new("/usr/bin/curl")
        .env_clear()
        .args(["-q", "--silent", "--fail", "--proto", "=https"])
        .args(["--connect-timeout", "20", "--max-time", seconds])
        .args(["--max-filesize", &most.to_string()])
        .args(["--user-agent", "SealedOff"])
        .args(more)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut said = child_running().insert(child).stdout.take()?;
    let mut bytes = Vec::new();
    // It says nothing more once it has ended, or was stopped.
    let read = said.read_to_end(&mut bytes);
    let ended = child_running().take()?.wait().ok()?;
    (read.is_ok() && ended.success()).then_some(bytes)
}

/// Returns the curl that runs now, if one does.
fn child_running() -> MutexGuard<'static, Option<Child>> {
    static CURL: Mutex<Option<Child>> = Mutex::new(None);
    CURL.lock().unwrap_or_else(|e| e.into_inner())
}

/// Ends a download that is under way, because the program ends.
pub(crate) fn stop() {
    if let Some(c) = child_running().as_mut() {
        let _ = c.kill();
    }
}

/// Fetches the release note at `address`. Returns `None` if it can't be had.
pub(crate) fn note(address: &str) -> Option<Vec<u8>> {
    curl(MOST as u64, "20", &[OsStr::new(address)]).filter(|b| b.len() <= MOST)
}

/// Returns the rule that macOS checks a signature by: Apple's own word that DefoAI signed it.
fn by_us() -> String {
    format!(
        "=anchor apple generic \
         and certificate 1[field.1.2.840.113635.100.6.2.6] exists \
         and certificate leaf[field.1.2.840.113635.100.6.1.13] exists \
         and certificate leaf[subject.OU] = \"{TEAM}\""
    )
}

/// Returns the rule for one of our programs: also its bundle id and its version.
fn program(id: &str, version: &str) -> String {
    format!(
        "{} and identifier \"{id}\" and info[CFBundleShortVersionString] = \"{version}\"",
        by_us()
    )
}

/// Checks the signature of `at` by `rule`. `how` says how much of it is read.
fn signed(at: &Path, how: &[&str], rule: &str) -> Result<(), String> {
    let out = Command::new("/usr/bin/codesign")
        .env_clear()
        .arg("--verify")
        .args(how)
        .args(["-R", rule])
        .arg(at)
        .output()
        .map_err(|e| e.to_string())?;
    match out.status.success() {
        true => Ok(()),
        false => Err(String::from_utf8_lossy(&out.stderr).trim().into()),
    }
}

/// One thing in a bundle: its path in it, its rights, and what it holds.
type Entry = (PathBuf, u32, String);

/// Lists everything in the bundle `app` with its hash, to compare it later. This takes less than a
/// second, where reading the signature of everything takes many.
///
/// The two disks of the Space image are listed by size alone, as they are most of the bytes. The
/// engine checks them against the image's signed list before it starts a Space, and the key for that
/// list is among what is hashed here.
fn listed(app: &Path) -> Result<Vec<Entry>, String> {
    fn walk(top: &Path, at: &Path, out: &mut Vec<Entry>) -> std::io::Result<()> {
        let kind = std::fs::symlink_metadata(at)?;
        let holds = if kind.is_symlink() {
            format!("link {}", std::fs::read_link(at)?.display())
        } else if kind.is_dir() {
            for e in std::fs::read_dir(at)? {
                walk(top, &e?.path(), out)?;
            }
            "folder".into()
        } else if !kind.is_file() || kind.nlink() != 1 {
            // Under a second name somebody could go on changing it.
            return Err(std::io::Error::other("a file with a second name"));
        } else if at.extension() == Some(OsStr::new("img")) {
            format!("disk {}", kind.len())
        } else {
            let m = sealedoff_image::Manifest::describe("", "", &[at])
                .map_err(std::io::Error::other)?;
            m.files.into_iter().map(|f| f.sha256).collect()
        };
        let path = at.strip_prefix(top).unwrap_or(at).to_owned();
        out.push((path, kind.permissions().mode(), holds));
        Ok(())
    }
    let mut all = Vec::new();
    walk(app, app, &mut all).map_err(|e| e.to_string())?;
    all.sort();
    Ok(all)
}

/// Returns where this app is, if a newer one can take its place there. `work` is the folder in which
/// the newer one is made.
///
/// It can't if this is a development build, if another version stands there by now, if the user may not change the app or its folder, or
/// if the app runs from its disk image or from another disk than SealedOff's files.
pub(crate) fn place(work: &Path) -> Option<PathBuf> {
    // <app>/Contents/Resources/SealedOff Engine.app/Contents/MacOS/sealedoff-engine
    let app = std::env::current_exe().ok()?.ancestors().nth(6)?.to_owned();
    if app.extension() != Some(OsStr::new("app")) || !can_replace(&app, work) {
        return None;
    }
    signed(
        &app,
        &["--ignore-resources"],
        &program(sealedoff_api::APP_ID, crate::shell::VERSION),
    )
    .ok()
    .map(|()| app)
}

/// Returns whether the user may exchange `app` with something in `work`, in one step.
fn can_replace(app: &Path, work: &Path) -> bool {
    let may_write = |p: &Path| {
        CString::new(p.as_os_str().as_bytes()).is_ok_and(|c| {
            // SAFETY: the C string outlives the call, which only asks about a path.
            unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
        })
    };
    let disk = |p: &Path| std::fs::metadata(p).map(|m| m.dev()).ok();
    let Some(folder) = app.parent() else {
        return false;
    };
    may_write(app) && may_write(folder) && disk(app).is_some() && disk(app) == disk(work)
}

/// Makes the empty folder `dir`, which only the user can read. What was in it is deleted.
fn fresh(dir: &Path) -> std::io::Result<()> {
    clear(dir)?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

/// Deletes the folder `dir` and what is in it. A disk image that is still open there, because
/// SealedOff ended meanwhile, is closed first.
pub(crate) fn clear(dir: &Path) -> std::io::Result<()> {
    if dir.join(VOLUME).exists() {
        drop(Volume(dir.join(VOLUME)));
    }
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Gets the version that `note` names into the folder `dir`, and checks it. This takes a minute or
/// more, so no lock may be held.
///
/// If it fails, nothing of it is left.
pub(crate) fn get(note: &Note, dir: &Path) -> Result<Renewal, Why> {
    let got = fresh(dir).map_err(later).and_then(|()| {
        if sealedoff_engine::free_bytes(dir).is_some_and(|b| b < ROOM + note.size) {
            return Err(later("there is too little room on the disk"));
        }
        let dmg = dir.join(note.file_name());
        download(note, &dmg)?;
        open(note, &dmg, dir).map_err(|e| match e {
            Why::Later(why) => Why::Stuck(why),
            e => e,
        })
    });
    if got.is_err() {
        let _ = clear(dir);
    }
    got
}

/// Where the download under way goes, and how large it will be.
static COMING: Mutex<Option<(PathBuf, u64)>> = Mutex::new(None);

/// Returns how many percent of the download have arrived, or `None` if none is under way.
pub(crate) fn arrived() -> Option<u8> {
    let coming = COMING.lock().unwrap_or_else(|e| e.into_inner());
    let (at, size) = coming.as_ref()?;
    Some(percent(std::fs::metadata(at).map_or(0, |m| m.len()), *size))
}

/// Returns how many percent of `all` `some` is, from 0 to 100.
fn percent(some: u64, all: u64) -> u8 {
    (some.saturating_mul(100) / all.max(1)).min(100) as u8
}

/// Downloads the disk image to `to`, and checks that it is the one `note` names.
fn download(note: &Note, to: &Path) -> Result<(), Why> {
    let address = format!("{DOWNLOADS}{}", note.file_name());
    // A download that has nearly stopped is given up, and so is one that takes longer than an hour.
    let slow = ["--speed-limit", "1000", "--speed-time", "60", "--output"].map(OsStr::new);
    let more = [&slow[..], &[to.as_os_str(), OsStr::new(&address)]].concat();
    let coming = |is| *COMING.lock().unwrap_or_else(|e| e.into_inner()) = is;
    coming(Some((to.into(), note.size)));
    let got = curl(note.size, "3600", &more);
    coming(None);
    got.ok_or_else(|| later("the download did not arrive"))?;
    is_the_one(note, to)
}

/// Checks the size and the hash of the disk image at `at`.
fn is_the_one(note: &Note, at: &Path) -> Result<(), Why> {
    let size = std::fs::metadata(at).map_err(later)?.len();
    if size < note.size {
        return Err(later("the download was cut short"));
    }
    let entry = sealedoff_image::FileEntry {
        name: note.file_name(),
        sha256: note.sha256.clone(),
        size: note.size,
    };
    entry
        .check(at.parent().unwrap_or(Path::new("/")))
        .map_err(|e| Why::NotOurs(e.to_string()))
}

/// A disk image that is open. It is closed when this is dropped.
struct Volume(PathBuf);

impl Volume {
    /// Opens `dmg` read-only at the new folder `at`, without showing it in Finder.
    fn open(dmg: &Path, at: PathBuf) -> Result<Volume, Why> {
        std::fs::create_dir(&at).map_err(later)?;
        let out = Command::new("/usr/bin/hdiutil")
            .env_clear()
            .args(["attach", "-quiet", "-readonly", "-nobrowse", "-noautoopen"])
            .arg("-mountpoint")
            .args([&at, dmg])
            .output()
            .map_err(later)?;
        match out.status.success() {
            true => Ok(Volume(at)),
            false => Err(later(String::from_utf8_lossy(&out.stderr))),
        }
    }
}

impl Drop for Volume {
    fn drop(&mut self) {
        let _ = Command::new("/usr/bin/hdiutil")
            .env_clear()
            .args(["detach", "-quiet", "-force"])
            .arg(&self.0)
            .status();
        let _ = std::fs::remove_dir(&self.0);
    }
}

/// Takes the app out of the disk image `dmg` into `dir`, and checks it.
fn open(note: &Note, dmg: &Path, dir: &Path) -> Result<Renewal, Why> {
    // Apple's ticket is on the disk image, and covers everything in it.
    let notarised = format!("{} and notarized", by_us());
    signed(dmg, &["--strict"], &notarised).map_err(Why::NotOurs)?;
    let app = dir.join("SealedOff.app");
    {
        let volume = Volume::open(dmg, dir.join(VOLUME))?;
        copy(&volume.0.join("SealedOff.app"), &app).map_err(later)?;
    }
    let new = check(note, &app)?;
    // Last, because it says that the copy is complete (`kept`).
    std::fs::remove_file(dmg).map_err(later)?;
    Ok(new)
}

/// Returns the version of `note` if an earlier run of SealedOff left it in `dir`, checked anew.
pub(crate) fn kept(note: &Note, dir: &Path) -> Option<Renewal> {
    let app = dir.join("SealedOff.app");
    if !app.exists() || dir.join(note.file_name()).exists() {
        return None;
    }
    let notarised = format!("{} and notarized", by_us());
    signed(&app, &["--ignore-resources"], &notarised).ok()?;
    check(note, &app).ok()
}

/// Deletes what is in the folder `all`, but for the versions that are higher than `here`.
pub(crate) fn tidy(all: &Path, here: Version) -> std::io::Result<()> {
    let inside = match std::fs::read_dir(all) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        inside => inside?,
    };
    for e in inside {
        let e = e?;
        let higher = e.file_name().to_str().and_then(version) > Some(here);
        if e.file_type()?.is_dir() {
            if !higher {
                clear(&e.path())?;
            }
        } else {
            std::fs::remove_file(e.path())?;
        }
    }
    Ok(())
}

/// Checks that the copy at `app` is whole, is ours, and has the version of the note.
fn check(note: &Note, app: &Path) -> Result<Renewal, Why> {
    let v = note.version.as_str();
    let outer = program(sealedoff_api::APP_ID, v);
    let inner = program(sealedoff_api::ENGINE_ID, v);
    // Whose it is, before anything in it is read.
    signed(app, &["--ignore-resources"], &outer).map_err(Why::NotOurs)?;
    // Listed before the full check: what is changed during the check is then found when it is put in place.
    let holds = listed(app).map_err(later)?;
    // The first check reads every file, also those of the engine.
    signed(app, &["--deep", "--strict"], &outer).map_err(Why::NotOurs)?;
    signed(&engine_in(app), &["--ignore-resources"], &inner).map_err(Why::NotOurs)?;
    start_once(app);
    Ok(Renewal {
        app: app.into(),
        holds,
    })
}

/// Starts a small program of the checked app, which connects to nothing and ends at once.
///
/// macOS reads a whole bundle when something in it first starts, which took 8 seconds when it was
/// measured. It remembers that when the bundle is moved. So the wait is now, and not when the user has
/// pressed *Restart to update*. From then on macOS also keeps other programs from changing the app.
fn start_once(app: &Path) {
    let _ = Command::new(engine_in(app).join("Contents/Resources/sealedoff-ask"))
        .env_clear()
        .args(["explain", "AS-501"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Copies the bundle `from` to `to`.
///
/// The two disks of the Space image are files of 8 GB that are nearly empty, and the disk image has
/// them in full. So what is only zeros is left out, and takes no room.
fn copy(from: &Path, to: &Path) -> std::io::Result<()> {
    let kind = std::fs::symlink_metadata(from)?;
    if kind.is_symlink() {
        return std::os::unix::fs::symlink(std::fs::read_link(from)?, to);
    }
    if kind.is_dir() {
        std::fs::create_dir(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            copy(&e.path(), &to.join(e.file_name()))?;
        }
    } else {
        let mut input = std::fs::File::open(from)?;
        let mut output = std::fs::File::create_new(to)?;
        let (mut piece, mut at) = (vec![0u8; PIECE], 0u64);
        loop {
            let n = input.read(&mut piece)?;
            if n == 0 {
                break;
            }
            if piece[..n].iter().any(|b| *b != 0) {
                output.seek(SeekFrom::Start(at))?;
                output.write_all(&piece[..n])?;
            }
            at += n as u64;
        }
        output.set_len(at)?;
        // The exchange must not reach the disk before what it puts in place.
        output.sync_all()?;
    }
    std::fs::set_permissions(
        to,
        std::fs::Permissions::from_mode(kind.permissions().mode() & 0o755),
    )
}

/// Puts the checked app in the place of the one at `place`, which is then where the new one was.
///
/// Days can have passed since the check, and other programs of the user can write to the folder. So
/// everything is compared with what was checked, before the exchange and once more after it. If it
/// differs then, the old app is put back.
pub(crate) fn put(new: &Renewal, place: &Path) -> Result<(), Why> {
    let same = |at: &Path| match listed(at).map_err(later)? == new.holds {
        true => Ok(()),
        false => Err(Why::NotOurs(
            "the new app was changed after it was checked".into(),
        )),
    };
    same(&new.app)?;
    exchange(&new.app, place).map_err(|e| Why::Stuck(e.to_string()))?;
    same(place).inspect_err(|_| {
        if let Err(e) = exchange(&new.app, place) {
            eprintln!("SealedOff: the old app was not put back: {e}");
        }
    })
}

/// Returns an app that does not exist, for the journeys.
#[cfg(feature = "ui-test")]
pub(crate) fn nothing() -> Renewal {
    Renewal {
        app: PathBuf::from("/nonexistent/SealedOff.app"),
        holds: Default::default(),
    }
}

/// Exchanges two folders on the same disk in one step.
fn exchange(a: &Path, b: &Path) -> std::io::Result<()> {
    let [a, b] = [a, b].map(|p| CString::new(p.as_os_str().as_bytes()));
    let (a, b) = (a?, b?);
    // SAFETY: both C strings outlive the call, which keeps no pointer.
    match unsafe { libc::renamex_np(a.as_ptr(), b.as_ptr(), libc::RENAME_SWAP) } {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(version: &str, bytes: &[u8]) -> Note {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("x");
        std::fs::write(&f, bytes).unwrap();
        let m = sealedoff_image::Manifest::describe("", "", &[&f]).unwrap();
        Note {
            version: version.into(),
            size: bytes.len() as u64,
            sha256: m.files[0].sha256.clone(),
            macos: "27.0".into(),
            terms: false,
            issued: 1,
            ends: 2,
        }
    }

    #[test]
    fn a_download_is_never_said_to_be_more_than_whole() {
        assert_eq!(percent(0, 90_000_000), 0);
        assert_eq!(percent(36_900_000, 90_000_000), 41);
        assert_eq!(percent(89_999_999, 90_000_000), 99);
        assert_eq!(percent(91_000_000, 90_000_000), 100);
        assert_eq!(percent(0, 0), 0);
    }

    #[test]
    fn only_the_very_file_of_the_note_is_opened() {
        let dir = tempfile::tempdir().unwrap();
        let n = note("9.9.9", b"the image");
        let at = dir.path().join(n.file_name());
        let try_it = |b: &[u8]| {
            std::fs::write(&at, b).unwrap();
            is_the_one(&n, &at)
        };
        assert_eq!(try_it(b"the image"), Ok(()));
        assert!(matches!(try_it(b"the imagX"), Err(Why::NotOurs(_))));
        assert!(matches!(
            try_it(b"the image and more"),
            Err(Why::NotOurs(_))
        ));
        assert!(matches!(try_it(b"the im"), Err(Why::Later(_))), "cut short");
    }

    /// A disk image that has the right hash but no signature of ours is not opened, and nothing of
    /// it stays.
    #[test]
    fn a_download_without_our_signature_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let n = note("9.9.9", b"the image");
        let at = dir.path().join(n.file_name());
        std::fs::write(&at, b"the image").unwrap();
        assert!(matches!(open(&n, &at, dir.path()), Err(Why::NotOurs(_))));
        assert!(!dir.path().join("SealedOff.app").exists());
    }

    /// Apple's own app is genuine, but it is not ours.
    #[test]
    fn an_app_of_another_team_is_refused() {
        let other = Path::new("/System/Applications/Calculator.app");
        assert!(signed(other, &["--ignore-resources"], "=anchor apple").is_ok());
        assert!(signed(other, &["--ignore-resources"], &by_us()).is_err());
        assert!(matches!(
            check(&note("9.9.9", b"x"), other),
            Err(Why::NotOurs(_))
        ));
    }

    #[test]
    fn a_copy_is_the_same_and_its_zeros_take_no_room() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a"), dir.path().join("b"));
        std::fs::create_dir_all(a.join("in")).unwrap();
        let mut big = vec![0u8; 40 * PIECE + 7];
        big[20 * PIECE + 3] = 1;
        std::fs::write(a.join("in/big"), &big).unwrap();
        std::fs::write(a.join("run"), b"#!").unwrap();
        std::fs::set_permissions(a.join("run"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::os::unix::fs::symlink("run", a.join("link")).unwrap();
        copy(&a, &b).unwrap();
        assert_eq!(std::fs::read(b.join("in/big")).unwrap(), big);
        let took = std::fs::metadata(b.join("in/big")).unwrap().blocks() * 512;
        assert!(took < 4 * PIECE as u64, "{took}");
        assert_eq!(
            std::fs::read_link(b.join("link")).unwrap(),
            Path::new("run")
        );
        let mode = std::fs::metadata(b.join("run"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o755);
    }

    #[test]
    fn two_apps_change_places_in_one_step() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("new.app"), dir.path().join("old.app"));
        for (p, what) in [(&a, "new"), (&b, "old")] {
            std::fs::create_dir(p).unwrap();
            std::fs::write(p.join("is"), what).unwrap();
        }
        assert!(can_replace(&b, dir.path()));
        exchange(&a, &b).unwrap();
        assert_eq!(std::fs::read(b.join("is")).unwrap(), b"new");
        assert_eq!(std::fs::read(a.join("is")).unwrap(), b"old");
        assert!(exchange(&dir.path().join("none"), &b).is_err());
        assert_eq!(std::fs::read(b.join("is")).unwrap(), b"new", "left alone");
    }

    /// Whatever is changed, added, taken away or given a second name after the check is found, and the
    /// old app stays.
    #[test]
    fn an_app_that_was_changed_after_the_check_is_not_put_in_place() {
        type Change = fn(&Path);
        let changes: [Change; 6] = [
            |a| std::fs::write(a.join("run"), "bad").unwrap(),
            |a| std::fs::write(a.join("more"), "").unwrap(),
            |a| std::fs::remove_file(a.join("run")).unwrap(),
            |a| std::fs::hard_link(a.join("run"), a.with_extension("other")).unwrap(),
            |a| std::fs::set_permissions(a.join("run"), PermissionsExt::from_mode(0o777)).unwrap(),
            |a| std::fs::write(a.join("base.img"), "longer than it was").unwrap(),
        ];
        for (n, change) in changes.iter().enumerate() {
            let dir = tempfile::tempdir().unwrap();
            let (new, old) = (dir.path().join("new.app"), dir.path().join("old.app"));
            for p in [&new, &old] {
                std::fs::create_dir(p).unwrap();
            }
            std::fs::write(new.join("run"), "good").unwrap();
            std::fs::write(new.join("base.img"), "disk").unwrap();
            std::fs::write(old.join("is old"), "").unwrap();
            let r = Renewal {
                app: new.clone(),
                holds: listed(&new).unwrap(),
            };
            change(&new);
            assert!(put(&r, &old).is_err(), "change {n}");
            assert!(old.join("is old").exists(), "change {n}");
        }
    }

    /// What a start of SealedOff keeps: only higher versions, which are waiting to be put in place.
    #[test]
    fn only_a_version_that_waits_outlives_a_start() {
        let dir = tempfile::tempdir().unwrap();
        for d in ["0.8.0", "0.8.1", "0.10.0", "SealedOff.app", "volume"] {
            std::fs::create_dir(dir.path().join(d)).unwrap();
        }
        std::fs::write(dir.path().join("a file"), "").unwrap();
        tidy(dir.path(), [0, 8, 1]).unwrap();
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().flatten().collect();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].file_name(), "0.10.0");
        assert!(tidy(&dir.path().join("none"), [0, 8, 1]).is_ok());
        assert_eq!(
            kept(&note("0.10.0", b"x"), &dir.path().join("0.10.0")),
            None
        );
    }

    #[test]
    fn this_mac_names_its_macos() {
        assert!(sealedoff_image::release::macos_is_enough(
            &macos().unwrap(),
            "11.0"
        ));
    }

    #[test]
    fn an_app_that_may_not_be_changed_is_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let system = Path::new("/System/Applications/Calculator.app");
        assert!(!can_replace(system, dir.path()));
        assert_eq!(place(dir.path()), None, "a test is no app");
    }

    /// The whole way with a real release, from our download server to the exchange, in a folder of
    /// its own. It needs the internet and downloads 90 MB, so it is started by hand:
    /// `cargo test -p sealedoff-host a_real_release -- --ignored --nocapture`.
    #[test]
    #[ignore = "downloads a real release"]
    fn a_real_release_is_fetched_checked_and_put_in_place() {
        let n = Note {
            version: "0.7.0".into(),
            size: 92_013_044,
            sha256: "f474d0a374952e10b36fcbba813b7b1049a7c946479336c8437895fcdcc5fa45".into(),
            ..note("0.7.0", b"")
        };
        let dir = tempfile::tempdir().unwrap();
        let (work, there) = (dir.path().join("update"), dir.path().join("SealedOff.app"));
        let began = std::time::Instant::now();
        let new = get(&n, &work).unwrap();
        println!("fetched and checked in {:?}", began.elapsed());
        assert!(!work.join(n.file_name()).exists() && !work.join("volume").exists());
        // The next start of SealedOff finds it, and need not fetch it again.
        assert_eq!(kept(&n, &work).as_ref(), Some(&new));
        // The right app, but not of the version that a note names.
        let other = Note {
            version: "0.7.1".into(),
            ..n.clone()
        };
        assert!(matches!(check(&other, &new.app), Err(Why::NotOurs(_))));
        std::fs::create_dir(&there).unwrap();
        std::fs::write(there.join("old"), "").unwrap();
        let began = std::time::Instant::now();
        put(&new, &there).unwrap();
        println!("put in place in {:?}", began.elapsed());
        assert!(signed(&there, &["--deep", "--strict"], &by_us()).is_ok());
        assert!(new.app.join("old").exists());
        // What stands there now is another app than the one that was checked.
        assert!(put(&new, &there).is_err());
        assert!(signed(&there, &["--ignore-resources"], &by_us()).is_ok());
        // A helper program that is exchanged after the check is found, though the code of the app and
        // of the engine is untouched. This is tried on a copy that never ran: macOS lets no other program
        // change an app that did.
        let other = dir.path().join("other.app");
        copy(&there, &other).unwrap();
        let new = Renewal {
            app: other.clone(),
            holds: listed(&other).unwrap(),
        };
        let resources = engine_in(&other).join("Contents/Resources");
        let vmm = resources.join("sealedoff-vmm");
        let was = std::fs::read(&vmm).unwrap();
        std::fs::write(&vmm, b"another program").unwrap();
        assert!(put(&new, &work.join("SealedOff.app")).is_err());
        assert!(work.join("SealedOff.app/old").exists(), "nothing moved");
        std::fs::write(&vmm, was).unwrap();
        // One changed byte in any file is found.
        std::fs::write(resources.join("NOTICE.md"), "changed").unwrap();
        assert!(matches!(check(&n, &other), Err(Why::NotOurs(_))));
    }
}
