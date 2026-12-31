// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Unpacks the files of a Space file into this Space's home, and packs a home into them.
//!
//! Both happen in a VM that was started for the job and has no network device. What may be in the
//! files' part is decided by the format's own rules ([`sealedoff_spacefile::archive`]), in the same
//! code that the maker's tool checks with. Nothing here follows a link or writes outside the home.
//!
//! How it works:
//! - The archive code reads or writes a stream, while the bytes come and go in messages. So each
//!   job runs on a thread of its own, with a pipe between it and the messages: [`Unpacking`] for
//!   one direction, [`Packing`] for the other.
//!
//! Where it fits:
//! - Called by `agent.rs` for `HomeUnpack`, `HomeBytes`, `HomePack` and `HomePull`, which
//!   `crates/engine/src/session.rs` sends when a Space file is opened or saved.

use crate::sys::pipe;
use sealedoff_spacefile::archive::{self, Times, Unpack};
use sealedoff_spacefile::card::{Part, PartKind};
use sealedoff_spacefile::Code;
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::thread::JoinHandle;

/// What in a home is not a file of its owner, and is not packed. What Docker and PostgreSQL keep
/// belongs to accounts that a Space file can't name, and would not open elsewhere.
const NOT_FILES: &[&str] = &[
    "lost+found",
    ".cache",
    crate::elsewhere::DOCKER_DATA,
    crate::elsewhere::POSTGRES_DATA,
];

/// Returns the code to report when the work never began, or stopped before its end: the part could
/// not be read.
pub fn not_read() -> String {
    Code::Packed.as_str().into()
}

/// A part that is arriving. Its bytes go through a pipe to a thread that unpacks them.
pub struct Unpacking {
    to: Option<File>,
    work: JoinHandle<String>,
}

impl Unpacking {
    /// Begins to unpack a part of `size` bytes into `home`. The files will belong to `owner`. The
    /// part may hold `entries` entries and `bytes` bytes of files, as its card says.
    pub fn begin(
        home: &'static str,
        owner: (u32, u32),
        size: u64,
        entries: u64,
        bytes: u64,
    ) -> std::io::Result<Self> {
        let (from, to) = pipe()?;
        let part = Part {
            kind: PartKind::Files,
            size,
            sha256: String::new(),
            entries,
            bytes,
        };
        let work = std::thread::spawn(move || {
            let into = Unpack {
                owner: Some(owner),
                over: true,
            };
            let code = match archive::unpack_into(from, &part, Path::new(home), into) {
                Ok(_) => String::new(),
                // Report the code of the broken rule alone, never a file's name.
                Err(r) => r.code.as_str().to_string(),
            };
            // The files are on the disk before the host is told that they are.
            crate::sys::sync();
            code
        });
        Ok(Unpacking { to: Some(to), work })
    }

    /// Takes the next bytes of the part. After the unpacker has refused it, the rest is taken and
    /// thrown away.
    pub fn bytes(&mut self, data: &[u8]) {
        if let Some(to) = self.to.as_mut() {
            if to.write_all(data).is_err() {
                self.to = None;
            }
        }
    }

    /// Ends the part. Returns the code of the rule it broke, or an empty text when it broke none.
    pub fn end(mut self) -> String {
        self.to = None;
        self.work.join().unwrap_or_else(|_| not_read())
    }
}

/// The home being packed. A thread packs it into a pipe, and each pull takes a piece from there.
pub struct Packing {
    from: File,
    work: Option<JoinHandle<(String, u64, u64, u64)>>,
}

impl Packing {
    /// Starts to pack `home` on a thread of its own.
    pub fn begin(home: &'static str) -> std::io::Result<Self> {
        let (from, to) = pipe()?;
        let work = std::thread::spawn(move || {
            match archive::pack_dir(Path::new(home), to, PartKind::Files, Times::Kept, NOT_FILES) {
                Ok((_, p)) => (String::new(), p.entries, p.bytes, p.left_out),
                Err(r) => (r.code.as_str().to_string(), 0, 0, 0),
            }
        });
        Ok(Packing {
            from,
            work: Some(work),
        })
    }

    /// Returns the next piece, of at most `most` bytes. It is empty at the end.
    pub fn pull(&mut self, most: usize) -> Vec<u8> {
        let mut data = vec![0u8; most];
        let mut n = 0;
        while n < most {
            match self.from.read(&mut data[n..]) {
                Ok(0) | Err(_) => break,
                Ok(k) => n += k,
            }
        }
        data.truncate(n);
        data
    }

    /// Returns the result, after the last piece: the code of the rule that stopped the packing
    /// (empty when all was packed), then the number of entries, of bytes, and of things left out.
    pub fn end(&mut self) -> (String, u64, u64, u64) {
        match self.work.take().map(JoinHandle::join) {
            Some(Ok(done)) => done,
            _ => (not_read(), 0, 0, 0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leak(p: &Path) -> &'static str {
        Box::leak(p.to_string_lossy().into_owned().into_boxed_str())
    }

    #[test]
    fn a_home_is_packed_and_unpacked_into_another_that_has_started_once() {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        std::fs::create_dir_all(a.path().join("Documents/deep")).unwrap();
        std::fs::write(a.path().join("Documents/deep/note.txt"), b"a note").unwrap();
        std::fs::write(a.path().join(".profile"), b"export A=1\n").unwrap();
        std::fs::set_permissions(
            a.path().join(".profile"),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();
        std::os::unix::fs::symlink("Documents/deep/note.txt", a.path().join("note")).unwrap();
        std::fs::create_dir(a.path().join(".cache")).unwrap();
        std::fs::write(a.path().join(".cache/big"), vec![0u8; 4096]).unwrap();
        std::fs::create_dir(a.path().join("lost+found")).unwrap();
        for kept in [
            crate::elsewhere::DOCKER_DATA,
            crate::elsewhere::POSTGRES_DATA,
        ] {
            std::fs::create_dir_all(a.path().join(kept).join("in")).unwrap();
        }

        let mut packing = Packing::begin(leak(a.path())).unwrap();
        let mut packed = Vec::new();
        loop {
            let piece = packing.pull(1000);
            if piece.is_empty() {
                break;
            }
            packed.extend_from_slice(&piece);
        }
        let (code, entries, bytes, left_out) = packing.end();
        assert_eq!((code.as_str(), entries, left_out), ("", 7, 0));

        // The other home already has what a first start puts there: its own folder and its own
        // file.
        std::fs::create_dir(b.path().join("Documents")).unwrap();
        std::fs::write(b.path().join(".profile"), b"the new home's own\n").unwrap();
        // SAFETY: neither call takes anything, and neither can fail.
        let me = unsafe { (libc::getuid(), libc::getgid()) };
        let mut un =
            Unpacking::begin(leak(b.path()), me, packed.len() as u64, entries, bytes).unwrap();
        for piece in packed.chunks(700) {
            un.bytes(piece);
        }
        assert_eq!(un.end(), "");
        assert_eq!(
            std::fs::read(b.path().join("Documents/deep/note.txt")).unwrap(),
            b"a note"
        );
        assert_eq!(
            std::fs::read(b.path().join(".profile")).unwrap(),
            b"export A=1\n"
        );
        assert_eq!(
            std::fs::metadata(b.path().join(".profile")).unwrap().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::read_link(b.path().join("note")).unwrap(),
            Path::new("Documents/deep/note.txt")
        );
        assert!(!b.path().join(".cache").exists() && !b.path().join("lost+found").exists());

        // A part with more in it than its card promised is refused, with the code for that.
        let c = tempfile::tempdir().unwrap();
        let mut un =
            Unpacking::begin(leak(c.path()), me, packed.len() as u64, entries - 1, bytes).unwrap();
        un.bytes(&packed);
        assert_eq!(un.end(), "SF-404");
        // A part that is cut short.
        let d = tempfile::tempdir().unwrap();
        let mut un =
            Unpacking::begin(leak(d.path()), me, packed.len() as u64, entries, bytes).unwrap();
        un.bytes(&packed[..packed.len() / 2]);
        assert_ne!(un.end(), "");
    }
}
