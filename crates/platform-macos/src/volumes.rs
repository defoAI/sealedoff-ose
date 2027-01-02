// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes, opens and closes the encrypted volumes that paused Spaces are kept in.
//!
//! macOS's own `diskutil` does it: the volume is encrypted with AES-256, and its file takes only as
//! much room as was written to it. The secret is given to `diskutil` on its standard input, because
//! other programs can see a program's arguments.
//!
//! Where it fits:
//! - `crates/host/src/engine/paths.rs` gives [`DiskImages`] to the engine.
//! - `crates/engine/src/pause.rs` decides when a volume is made and opened, and makes its secret.

use sealedoff_hypervisor::{PlatformError, SealedVolumes};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The program that does the work.
const DISKUTIL: &str = "/usr/sbin/diskutil";
/// How long one call may take. Each takes about a second, so after this time something is wrong
/// with the disk.
const LONGEST: Duration = Duration::from_secs(60);

/// The encrypted volumes of this Mac.
pub struct DiskImages;

/// Runs `diskutil` with `args`, with `secret` on its standard input. Returns an error with what it
/// said if it fails or takes longer than [`LONGEST`].
fn run(secret: Option<&str>, args: &[&std::ffi::OsStr]) -> Result<(), PlatformError> {
    let failed = |e: String| PlatformError::Backend(format!("the encrypted volume: {e}"));
    let mut child = Command::new(DISKUTIL)
        .args(args)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| failed(e.to_string()))?;
    if let (Some(mut to), Some(s)) = (child.stdin.take(), secret) {
        to.write_all(s.as_bytes())
            .map_err(|e| failed(e.to_string()))?;
    }
    let until = Instant::now() + LONGEST;
    loop {
        match child.try_wait().map_err(|e| failed(e.to_string()))? {
            Some(s) if s.success() => return Ok(()),
            Some(_) => {
                let mut says = String::new();
                if let Some(mut e) = child.stderr.take() {
                    let _ = std::io::Read::read_to_string(&mut e, &mut says);
                }
                return Err(failed(says.trim().to_string()));
            }
            None if Instant::now() >= until => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(failed("no answer from the disk".into()));
            }
            None => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

/// Makes a list of arguments from texts and paths.
macro_rules! args {
    ($($a:expr),* $(,)?) => { &[$(std::ffi::OsStr::new($a)),*] };
}

/// Returns whether a volume is open at `at`. The folder is then on another disk than the folder it
/// is in.
fn is_open(at: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (std::fs::metadata(at), at.parent().map(std::fs::metadata)) {
        (Ok(a), Some(Ok(p))) => a.dev() != p.dev(),
        _ => false,
    }
}

impl SealedVolumes for DiskImages {
    fn locked(&self) -> bool {
        crate::screen_is_locked()
    }

    fn create(
        &self,
        file: &Path,
        bytes: u64,
        secret: &str,
        at: &Path,
    ) -> Result<(), PlatformError> {
        let size = bytes.div_ceil(1 << 20).to_string() + "m";
        run(
            Some(secret),
            args![
                "image",
                "create",
                "blank",
                "--encrypt",
                "--stdinpassphrase",
                "--format",
                "RAW",
                "--fs",
                "APFS",
                "--volumeName",
                "Paused",
                "--size",
                &size,
                file,
            ],
        )?;
        // Only this user may read the file.
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| PlatformError::Backend(e.to_string()))?;
        self.open(file, secret, at)
    }

    fn open(&self, file: &Path, secret: &str, at: &Path) -> Result<(), PlatformError> {
        run(
            Some(secret),
            args![
                "image",
                "attach",
                "--stdinpassphrase",
                "--nobrowse",
                "--mountPoint",
                at,
                file,
            ],
        )?;
        // If the volume is not there, the Space's memory would be written into a plain folder. That
        // must not happen.
        match is_open(at) {
            true => Ok(()),
            false => Err(PlatformError::Backend(
                "the encrypted volume did not open where it should".into(),
            )),
        }
    }

    fn close(&self, at: &Path) -> Result<(), PlatformError> {
        if !is_open(at) {
            return Ok(());
        }
        if run(None, args!["eject", at]).is_err() && is_open(at) {
            // Another program still has a file of it open, for example a backup or a virus scanner.
            // The volume is closed all the same, and the disk it is on after it.
            let disk = disk_of(at);
            run(None, args!["unmount", "force", at])?;
            if let Some(d) = disk {
                run(None, args!["eject", &d])?;
            }
        }
        Ok(())
    }
}

/// Returns the name of the disk that the volume at `at` is on, such as `/dev/disk7s1`.
fn disk_of(at: &Path) -> Option<String> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(at.as_os_str().as_bytes()).ok()?;
    // SAFETY: `statfs` has only numbers and arrays of bytes, for which all zeros is a valid value.
    let mut s: libc::statfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` ends in a NUL, `s` is ours, and both live until the call returns.
    if unsafe { libc::statfs(path.as_ptr(), &mut s) } != 0 {
        return None;
    }
    // SAFETY: the call succeeded, so the kernel has filled in the name and ended it with a NUL.
    let name = unsafe { std::ffi::CStr::from_ptr(s.f_mntfromname.as_ptr()) };
    Some(name.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On a real volume: what was written can't be found in the file, another secret does not open
    /// it, the right one does, and nothing stays open.
    #[test]
    fn a_volume_keeps_what_is_in_it_to_whoever_has_its_secret() {
        let dir = std::env::temp_dir().join(format!("sealedoff-volume-{}", std::process::id()));
        let (file, at) = (dir.join("a.dmg"), dir.join("open"));
        std::fs::create_dir_all(&at).unwrap();
        let marker = "a password held in memory ".repeat(400);
        DiskImages.create(&file, 64 << 20, "one", &at).unwrap();
        std::fs::write(at.join("memory"), &marker).unwrap();
        // What was written is not readable in the file, and another secret does not open it.
        DiskImages.close(&at).unwrap();
        assert!(!is_open(&at) && !at.join("memory").exists());
        let raw = std::fs::read(&file).unwrap();
        let word = b"a password held";
        assert!(!raw.windows(word.len()).any(|w| w == word));
        assert!(DiskImages.open(&file, "two", &at).is_err());
        assert!(!is_open(&at));
        // The right secret does.
        DiskImages.open(&file, "one", &at).unwrap();
        assert_eq!(std::fs::read_to_string(at.join("memory")).unwrap(), marker);
        DiskImages.close(&at).unwrap();
        // Closing a volume that is closed already is no error.
        DiskImages.close(&at).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
