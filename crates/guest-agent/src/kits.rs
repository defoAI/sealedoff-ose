// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Writes a kit's files and downloads its programs, in a builder VM.
//!
//! A kit is a ready set of apps and tools that is added to a template. This code runs as root, on
//! paths and addresses the host sent. Each is checked against the protocol's rules again before the
//! disk is touched, and nothing is written through a link. Outside a builder everything here is
//! refused, because a Space's root disk is thrown away at every start and is not for a kit to
//! change.
//!
//! How it works:
//! 1. [`files`] writes and removes a kit's small files, whose contents come in the message.
//! 2. [`fetch`] downloads the larger ones. Each is checked by size and SHA-256 before it is opened,
//!    then unpacked into its own folder under [`KIT_FETCH_DIR`].
//!
//! Where it fits:
//! - Called by `agent.rs` for `KitFiles` and `KitFetch`, which the engine sends while it builds a
//!   template.
//! - What a kit holds is decided in `crates/engine/src/kits.rs`. Its packages are installed by
//!   `packages.rs`.

use crate::children::Start;
use crate::sys::{Done, PATH};
use sealedoff_protocol::{
    kit_fetch_name_ok, kit_path_ok, FetchForm, KitFetch, KitFile, KIT_FETCH_DIR,
};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};

/// The file in each download's folder that holds the SHA-256 of the archive it was made from.
const MADE_FROM: &str = ".sealedoff-sha256";

/// Carries out `KitFiles`: writes a kit's files (its repository, its key, its settings, the entry
/// that opens it), and removes the files of kits that were taken out.
pub fn files(write: &[KitFile], remove: &[String]) -> Done {
    if crate::user::has_home() {
        return Err("kit files are a builder's".into());
    }
    files_under(Path::new("/"), write, remove)?;
    crate::sys::sync();
    Ok("changed".into())
}

/// Does the work of [`files`] in the system whose root is `root`. A test gives a folder of its own.
fn files_under(root: &Path, write: &[KitFile], remove: &[String]) -> Result<(), String> {
    let place = |path: &str| root.join(path.trim_start_matches('/'));
    for p in remove {
        if !kit_path_ok(p) {
            return Err(format!("not a kit file: {p}"));
        }
        gone(fs::remove_file(place(p))).map_err(|e| format!("could not remove {p}: {e}"))?;
    }
    for f in write {
        if !f.ok() {
            return Err(format!("not a kit file: {}", f.path));
        }
        let path = place(&f.path);
        let dir = path.parent().unwrap_or(root);
        // A package may have left a link in the last folder's place, or in the file's own. Neither
        // is followed: the folder has to be a real one, and the file is written beside its final
        // name and moved over it. The folders above belong to the system.
        let link = |p: &Path| fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink());
        if link(dir) || link(&path) {
            return Err(format!("{} is a link", f.path));
        }
        let tmp = dir.join(".sealedoff-kit.tmp");
        fs::create_dir_all(dir)
            .and_then(|_| fs::write(&tmp, &f.data))
            .and_then(|_| fs::set_permissions(&tmp, fs::Permissions::from_mode(f.mode)))
            .and_then(|_| fs::rename(&tmp, path))
            .map_err(|e| {
                // Delete the half-written file. The error below says why it could not be finished.
                let _ = fs::remove_file(&tmp);
                format!("could not write {}: {e}", f.path)
            })?;
    }
    Ok(())
}

/// Turns "not found" into success, for something that was to be removed.
fn gone(r: std::io::Result<()>) -> std::io::Result<()> {
    match r {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Carries out `KitFetch`: downloads each file a kit names, and removes the folders of kits that
/// were taken out.
///
/// The download uses curl, which the kit installs first, over HTTPS only, for redirects too. Its
/// size and SHA-256 are checked against those the signed app holds. It is then unpacked into its
/// own folder under [`KIT_FETCH_DIR`], which belongs to root. The folder records the hash it was
/// made from, so that a later build of the same template skips the download.
pub fn fetch(fetch: &[KitFetch], remove: &[String]) -> Done {
    if crate::user::has_home() {
        return Err("kit downloads are a builder's".into());
    }
    let base = Path::new(KIT_FETCH_DIR);
    for n in remove {
        if !kit_fetch_name_ok(n) {
            return Err(format!("not a kit download: {n}"));
        }
        gone(fs::remove_dir_all(base.join(n))).map_err(|e| format!("could not remove {n}: {e}"))?;
    }
    fs::create_dir_all(base).map_err(|e| format!("could not make {}: {e}", base.display()))?;
    for f in fetch {
        if !f.ok() {
            return Err(format!("not a kit download: {}", f.name));
        }
        fetch_one(base, f)?;
    }
    crate::sys::sync();
    Ok("changed".into())
}

/// Downloads, checks and unpacks one file into its folder under `base`. Does nothing when the
/// folder was made from the same file. An older folder is replaced only when the new one is
/// complete.
fn fetch_one(base: &Path, f: &KitFetch) -> Result<(), String> {
    let dir = base.join(&f.name);
    if fs::read_to_string(dir.join(MADE_FROM)).is_ok_and(|h| h.trim() == f.sha256) {
        return Ok(());
    }
    let file = base.join(format!(".{}.download", f.name));
    let new = base.join(format!(".{}.new", f.name));
    let made = download(f, &file)
        .and_then(|()| check(f, &file))
        .and_then(|()| {
            // A build that was cut short may have left this folder.
            gone(fs::remove_dir_all(&new))
                .and_then(|()| fs::create_dir(&new))
                .map_err(|e| e.to_string())
                .and_then(|()| unpack(f, &file, &new))
                .map_err(|e| format!("could not unpack {}: {e}", f.name))
        })
        .and_then(|()| {
            gone(fs::remove_dir_all(&dir))
                .and_then(|()| fs::rename(&new, &dir))
                .map_err(|e| format!("could not put {} in place: {e}", f.name))
        });
    // After a success neither of these exists any more. After a failure, that failure is what is
    // reported.
    let _ = fs::remove_file(&file);
    let _ = fs::remove_dir_all(&new);
    made
}

/// Downloads `f` to the file `to` with curl, which stops at the size `f` should have.
fn download(f: &KitFetch, to: &Path) -> Result<(), String> {
    let failed = |why: &str| format!("could not download {}: {why}", f.name);
    let got = Command::new("curl")
        .env("PATH", PATH)
        .args(["--fail", "--silent", "--show-error", "--location"])
        .args(["--proto", "=https", "--proto-redir", "=https"])
        .args(["--connect-timeout", "30", "--retry", "2"])
        .args(["--speed-limit", "1024", "--speed-time", "120"])
        .args(["--max-filesize", &f.size.to_string()])
        .arg("--output")
        .arg(to)
        .arg(&f.url)
        .stdin(Stdio::null())
        .run_for_output()
        .map_err(|e| failed(&e.to_string()))?;
    if !got.status.success() {
        return Err(failed(String::from_utf8_lossy(&got.stderr).trim()));
    }
    Ok(())
}

/// Checks the size and the SHA-256 of `file`, before anything reads what is in it.
fn check(f: &KitFetch, file: &Path) -> Result<(), String> {
    let hash = || -> std::io::Result<(u64, String)> {
        let mut sha = Sha256::new();
        let mut from = fs::File::open(file)?;
        let mut buf = vec![0u8; 1 << 20];
        let mut size = 0;
        loop {
            let n = from.read(&mut buf)?;
            if n == 0 {
                break;
            }
            size += n as u64;
            sha.update(&buf[..n]);
        }
        let hex = sha.finalize().iter().map(|b| format!("{b:02x}")).collect();
        Ok((size, hex))
    };
    let (size, hex) = hash().map_err(|e| format!("could not read {}: {e}", f.name))?;
    if size != f.size || hex != f.sha256 {
        return Err(format!(
            "{} is not the file SealedOff expects ({size} bytes, sha256 {hex})",
            f.name
        ));
    }
    Ok(())
}

/// Unpacks `file` into the empty folder `new`, and records the hash it was made from.
fn unpack(f: &KitFetch, file: &Path, new: &Path) -> Result<(), String> {
    match f.form {
        FetchForm::Archive => {
            run(Command::new("tar").arg("-xzf").arg(file).arg("-C").arg(new))?;
            // The files belong to root, whoever packed them. The Space's user only reads and runs
            // them.
            run(Command::new("chown").args(["-R", "-h", "0:0"]).arg(new))?;
        }
        // A single program or file is kept under the download's own name.
        FetchForm::Program => keep(file, &new.join(&f.name), 0o755)?,
        FetchForm::Data => keep(file, &new.join(&f.name), 0o644)?,
    }
    fs::write(new.join(MADE_FROM), format!("{}\n", f.sha256)).map_err(|e| e.to_string())
}

/// Moves `file` to `to` and gives it the permissions `mode`.
fn keep(file: &Path, to: &Path, mode: u32) -> Result<(), String> {
    fs::rename(file, to)
        .and_then(|_| fs::set_permissions(to, fs::Permissions::from_mode(mode)))
        .map_err(|e| e.to_string())
}

/// Runs `cmd` to its end. Fails with what it printed as errors.
fn run(cmd: &mut Command) -> Result<(), String> {
    let out = cmd
        .env("PATH", PATH)
        .stdin(Stdio::null())
        .run_for_output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str) -> KitFile {
        KitFile {
            path: path.into(),
            mode: 0o644,
            data: b"line\n".to_vec(),
        }
    }

    #[test]
    fn a_kits_files_are_written_and_removed_in_their_folders_only() {
        let root = tempfile::tempdir().unwrap();
        let entry = "/usr/share/applications/sealedoff-kit-x.desktop";
        let there = root.path().join(&entry[1..]);
        files_under(root.path(), &[file(entry)], &[]).unwrap();
        assert_eq!(fs::read(&there).unwrap(), b"line\n");
        let mode = fs::metadata(&there).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o644);
        let only: Vec<_> = fs::read_dir(there.parent().unwrap()).unwrap().collect();
        assert_eq!(only.len(), 1, "nothing half-written is left");
        for bad in ["/etc/passwd", "/etc/apk/keys/../passwd", "etc/apk/keys/a"] {
            assert!(
                files_under(root.path(), &[file(bad)], &[]).is_err(),
                "{bad}"
            );
            assert!(files_under(root.path(), &[], &[bad.into()]).is_err());
        }
        files_under(root.path(), &[], &[entry.into()]).unwrap();
        assert!(!there.exists());
        files_under(root.path(), &[], &[entry.into()]).unwrap();
    }

    #[test]
    fn nothing_is_written_through_a_link() {
        let (root, other) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let link = |from: &Path, to: &Path| std::os::unix::fs::symlink(to, from).unwrap();
        fs::create_dir_all(root.path().join("etc/apk/keys")).unwrap();
        // One of these has a link as its folder, the other as the file itself.
        let folder = root.path().join("etc/apk/repositories.d");
        link(&folder, other.path());
        link(
            &root.path().join("etc/apk/keys/a.pub"),
            &other.path().join("a"),
        );
        for path in ["/etc/apk/repositories.d/x.list", "/etc/apk/keys/a.pub"] {
            let e = files_under(root.path(), &[file(path)], &[]).unwrap_err();
            assert!(e.ends_with("is a link"), "{e}");
        }
        assert_eq!(fs::read_dir(other.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_download_is_known_by_its_size_and_its_hash() {
        let dir = tempfile::tempdir().unwrap();
        let got = dir.path().join("got");
        fs::write(&got, b"abc").unwrap();
        // The SHA-256 of "abc", which is the example in FIPS 180-4.
        let pinned = KitFetch {
            name: "tool".into(),
            url: "https://example.org/tool".into(),
            sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
            size: 3,
            form: FetchForm::Program,
        };
        assert_eq!(check(&pinned, &got), Ok(()));
        let longer = KitFetch {
            size: 4,
            ..pinned.clone()
        };
        assert!(check(&longer, &got).is_err());
        fs::write(&got, b"abd").unwrap();
        assert!(check(&pinned, &got).is_err());
        // A single program is kept, with the hash it was made from beside it.
        fs::write(&got, b"abc").unwrap();
        let new = dir.path().join("new");
        fs::create_dir(&new).unwrap();
        unpack(&pinned, &got, &new).unwrap();
        let mode = fs::metadata(new.join("tool")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
        let made_from = fs::read_to_string(new.join(MADE_FROM)).unwrap();
        assert_eq!(made_from.trim(), pinned.sha256);
    }
}
