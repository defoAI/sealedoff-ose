// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Writes a project that the user brings from the Mac into this Space's `projects` folder.
//!
//! A project arrives whole or not at all. The Mac has left out what a project may not hold, but it is
//! not believed: every path and every link is checked again here, and a project with more
//! files or bytes than the user agreed to is refused, and so is one that came only in part.
//!
//! How it works:
//! 1. [`Arriving`] passes the packed bytes, which come in messages, through a pipe to a thread that
//!    unpacks them.
//! 2. [`receive`] is that thread's work. It unpacks into a hidden folder in `projects`, and gives it
//!    its name at the end. A name that is taken gets a number.
//! 3. When the connection ends in the middle, the pipe ends, and the hidden folder is deleted. After a
//!    crash, `files.rs` deletes it at the next start.
//!
//! Where it fits:
//! - Called by `agent.rs`, which runs [`receive`] with the rights of the Space's user.
//! - The unpacker is `sealedoff_spacefile::archive`, and the rules are in `crates/protocol`.

use crate::files::{place, FreeBytes, RESERVE, STAGING};
use crate::sys::pipe;
use sealedoff_protocol::{file_name_ok, project_entry_ok, ProjectEnd, PROJECTS};
use sealedoff_spacefile::{archive, Code};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread::JoinHandle;

/// How much room each file may take on the disk beside its bytes.
const EACH: u64 = 4096;

/// A project whose bytes are coming in.
pub struct Arriving {
    /// `None` once the thread takes no more.
    to: Option<File>,
    /// Tells the thread how many entries and bytes were sent.
    sent: Sender<(u64, u64)>,
    work: JoinHandle<ProjectEnd>,
}

impl Arriving {
    /// Begins. `work` runs on a thread of its own and reads the packed project from the file it gets.
    /// At the end it is told how much there was.
    pub fn begin(
        work: impl FnOnce(File, Receiver<(u64, u64)>) -> ProjectEnd + Send + 'static,
    ) -> std::io::Result<Self> {
        let (from, to) = pipe()?;
        let (sent, all) = channel();
        let work = std::thread::Builder::new().spawn(move || work(from, all))?;
        Ok(Arriving {
            to: Some(to),
            sent,
            work,
        })
    }

    /// Takes the next bytes. After the project was refused, the rest is thrown away.
    pub fn bytes(&mut self, data: &[u8]) {
        if self
            .to
            .as_mut()
            .is_some_and(|to| to.write_all(data).is_err())
        {
            self.to = None;
        }
    }

    /// Ends the project, of which `entries` entries and `bytes` bytes were sent, and returns what became
    /// of it.
    pub fn end(mut self, entries: u64, bytes: u64) -> ProjectEnd {
        // A thread that has ended already needs no numbers.
        let _ = self.sent.send((entries, bytes));
        self.to = None;
        self.work.join().unwrap_or(ProjectEnd::Failed)
    }
}

/// The packed project on its way to the unpacker. It ends the copy before the disk is so full that the
/// Space could not work any more: other programs may fill it meanwhile.
struct Roomy<'a> {
    from: File,
    home: &'a Path,
    free: FreeBytes,
    /// How many bytes were read since the room was last looked at.
    unchecked: usize,
}

/// After how many bytes the room is looked at again.
const LOOK_EVERY: usize = 4 << 20;

impl Read for Roomy<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.unchecked >= LOOK_EVERY {
            self.unchecked = 0;
            if (self.free)(self.home).unwrap_or(0) < RESERVE {
                return Err(std::io::Error::from_raw_os_error(libc::ENOSPC));
            }
        }
        let n = self.from.read(buf)?;
        self.unchecked += n;
        Ok(n)
    }
}

/// Unpacks a project from `from` into the folder `projects` of `home`, as `name` or under the first
/// free name after it. It may have at most the given numbers of entries and bytes, and must have as
/// many as `sent` says at the end. `tag` keeps two arrivals apart, and `free` says how much room there
/// is.
pub fn receive(
    from: File,
    sent: Receiver<(u64, u64)>,
    home: &Path,
    tag: u64,
    name: &str,
    (entries, bytes): (u64, u64),
    free: FreeBytes,
) -> ProjectEnd {
    if !file_name_ok(name) {
        return ProjectEnd::Failed;
    }
    let need = bytes.saturating_add(entries.saturating_mul(EACH));
    if free(home).unwrap_or(0) < need.saturating_add(RESERVE) {
        return ProjectEnd::NoRoom;
    }
    let dir = home.join(PROJECTS);
    let staging = dir.join(format!("{STAGING}{tag}"));
    let done = (|| {
        fs::create_dir_all(&dir).map_err(|_| ProjectEnd::Failed)?;
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&staging)
            .map_err(|_| ProjectEnd::Failed)?;
        let from = Roomy {
            from,
            home,
            free,
            unchecked: 0,
        };
        let got = archive::unpack_project(from, entries, bytes, &staging, project_entry_ok);
        let got = got.map_err(|r| {
            // The log gets the rule that was broken, never a file's name.
            eprintln!(
                "sealedoff-agent: a project was refused: {}",
                r.code.as_str()
            );
            match r.code {
                Code::NoRoomHere => ProjectEnd::NoRoom,
                _ => ProjectEnd::Failed,
            }
        })?;
        // Without the numbers the connection ended before all was said.
        if sent.recv().ok() != Some((got.entries, got.bytes)) {
            return Err(ProjectEnd::Failed);
        }
        // The files are on the disk before they have their name.
        crate::sys::sync();
        let _ = fs::set_permissions(&staging, fs::Permissions::from_mode(0o755));
        let (name, _) = place(&staging, &dir, name, true).map_err(|_| ProjectEnd::Failed)?;
        // And the name is on the disk before the user is told, or a Space that ends now would lose it.
        crate::sys::sync();
        Ok(ProjectEnd::There { name })
    })();
    done.unwrap_or_else(|end| {
        let _ = fs::remove_dir_all(&staging);
        end
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sealedoff_spacefile::archive::Packer;

    /// What a test packs: a path, and what is there.
    enum Is {
        Folder,
        File(&'static [u8], u32),
        Link(&'static str),
    }

    fn packed(all: &[(&str, Is)]) -> (Vec<u8>, u64, u64) {
        let mut p = Packer::for_project(Vec::new()).unwrap();
        for (path, is) in all {
            let path = path.as_bytes();
            match is {
                Is::Folder => p.folder(path, 0o755, 1).unwrap(),
                Is::File(b, mode) => p.file(path, *mode, 1, b.len() as u64, &mut &**b).unwrap(),
                Is::Link(to) => p.link(path, 1, to.as_bytes()).unwrap(),
            }
        }
        let (out, n) = p.finish().unwrap();
        (out, n.entries, n.bytes)
    }

    fn plenty(_: &Path) -> Option<u64> {
        Some(1 << 40)
    }

    /// Brings `data` in, in two parts, as the messages do. `n` and `b` are the limits, and are what was
    /// sent too.
    fn bring(home: &Path, data: &[u8], n: u64, b: u64, free: FreeBytes) -> ProjectEnd {
        within(home, data, (n, b), (n, b), free)
    }

    /// The same with other limits than what was sent.
    fn within(
        home: &Path,
        data: &[u8],
        most: (u64, u64),
        sent: (u64, u64),
        free: FreeBytes,
    ) -> ProjectEnd {
        let at = home.to_path_buf();
        let mut a =
            Arriving::begin(move |f, all| receive(f, all, &at, 7, "shop", most, free)).unwrap();
        let (one, two) = data.split_at(data.len() / 2);
        a.bytes(one);
        a.bytes(two);
        a.end(sent.0, sent.1)
    }

    fn there(name: &str) -> ProjectEnd {
        ProjectEnd::There { name: name.into() }
    }

    fn names(home: &Path) -> Vec<String> {
        let dir = fs::read_dir(home.join(PROJECTS)).into_iter().flatten();
        let mut all: Vec<_> = dir
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        all.sort();
        all
    }

    #[test]
    fn a_project_arrives_whole_and_never_over_another() {
        let d = tempfile::tempdir().unwrap();
        let (data, n, b) = packed(&[
            (".git", Is::Folder),
            (".git/HEAD", Is::File(b"ref", 0o644)),
            ("run.sh", Is::File(b"#!", 0o755)),
            ("go", Is::Link("run.sh")),
        ]);
        assert_eq!(bring(d.path(), &data, n, b, plenty), there("shop"));
        fs::write(d.path().join("projects/shop/mine"), "x").unwrap();
        assert_eq!(bring(d.path(), &data, n, b, plenty), there("shop 2"));
        assert_eq!(names(d.path()), ["shop", "shop 2"]);
        let shop = d.path().join("projects/shop");
        assert!(shop.join("mine").exists());
        let mode = |f: &str| fs::metadata(shop.join(f)).unwrap().permissions().mode() & 0o7777;
        assert_eq!((mode("run.sh"), mode(".git/HEAD")), (0o755, 0o644));
        assert_eq!(fs::read_link(shop.join("go")).unwrap(), Path::new("run.sh"));
    }

    /// More or less than the user agreed to, a stream that ends early, and what no project may hold:
    /// nothing of it is left.
    #[test]
    fn what_was_not_agreed_to_leaves_nothing() {
        let d = tempfile::tempdir().unwrap();
        let good = || {
            packed(&[
                ("a", Is::File(b"12345", 0o644)),
                ("b", Is::File(b"", 0o644)),
            ])
        };
        let (data, n, b) = good();
        for (n, b) in [(n - 1, b), (n + 1, b), (n, b - 1), (n, b + 1), (0, 0)] {
            assert_eq!(bring(d.path(), &data, n, b, plenty), ProjectEnd::Failed);
        }
        // Within the limits, but another number than was sent; and above a limit.
        let two = d.path().join("two");
        fs::create_dir(&two).unwrap();
        let more = (n + 5, b + 5);
        for (most, sent) in [
            (more, (n, b + 1)),
            ((n - 1, b), (n, b)),
            ((n, b - 1), (n, b)),
        ] {
            assert_eq!(within(&two, &data, most, sent, plenty), ProjectEnd::Failed);
        }
        assert_eq!(names(&two), [""; 0]);
        assert_eq!(within(&two, &data, more, (n, b), plenty), there("shop"));
        for cut in 0..data.len() {
            assert_eq!(
                bring(d.path(), &data[..cut], n, b, plenty),
                ProjectEnd::Failed
            );
        }
        let more = [&data[..], b"x"].concat();
        assert_eq!(bring(d.path(), &more, n, b, plenty), ProjectEnd::Failed);
        for bad in [
            ("out", Is::Link("../x")),
            ("abs", Is::Link("/etc/passwd")),
            ("un\u{202E}seen", Is::File(b"", 0o644)),
        ] {
            let (data, n, b) = packed(&[bad]);
            assert_eq!(bring(d.path(), &data, n, b, plenty), ProjectEnd::Failed);
        }
        assert_eq!(names(d.path()), [""; 0]);
    }

    /// Linux keeps two names apart that differ in capitals, so both arrive.
    #[test]
    fn names_that_differ_in_capitals_both_arrive() {
        let d = tempfile::tempdir().unwrap();
        let (data, n, b) = packed(&[
            ("README", Is::File(b"1", 0o644)),
            ("readme", Is::File(b"2", 0o644)),
        ]);
        let end = bring(d.path(), &data, n, b, plenty);
        match cfg!(target_os = "linux") {
            true => assert_eq!(end, there("shop")),
            // The Mac's disk takes them for one, and then nothing may be left.
            false => assert_eq!((end, names(d.path()).len()), (ProjectEnd::Failed, 0)),
        }
    }

    #[test]
    fn without_room_nothing_is_begun() {
        let d = tempfile::tempdir().unwrap();
        let (data, n, b) = packed(&[("a", Is::File(b"1", 0o644))]);
        fn little(_: &Path) -> Option<u64> {
            Some(RESERVE + EACH)
        }
        assert_eq!(bring(d.path(), &data, n, b, little), ProjectEnd::NoRoom);
        assert!(!d.path().join(PROJECTS).exists());
    }

    /// Another program fills the disk while the project comes in: the copy ends at the reserve.
    #[test]
    fn a_disk_that_fills_up_ends_the_copy_at_the_reserve() {
        use std::sync::atomic::{AtomicU32, Ordering};
        static LOOKS: AtomicU32 = AtomicU32::new(0);
        fn filling(_: &Path) -> Option<u64> {
            Some(match LOOKS.fetch_add(1, Ordering::SeqCst) {
                0 | 1 => 1 << 40,
                _ => RESERVE - 1,
            })
        }
        static BIG: [u8; 3 * LOOK_EVERY] = [7; 3 * LOOK_EVERY];
        let d = tempfile::tempdir().unwrap();
        let (data, n, b) = packed(&[("a", Is::File(&BIG, 0o644))]);
        assert_eq!(bring(d.path(), &data, n, b, filling), ProjectEnd::NoRoom);
        assert_eq!(
            LOOKS.load(Ordering::SeqCst),
            3,
            "ended at the first look below it"
        );
        assert_eq!(names(d.path()), [""; 0]);
    }

    /// The connection ends in the middle: the pipe ends, and the thread clears up after itself.
    #[test]
    fn an_arrival_that_is_given_up_leaves_nothing() {
        let d = tempfile::tempdir().unwrap();
        let (data, n, b) = packed(&[("a", Is::File(b"12345", 0o644))]);
        let at = d.path().to_path_buf();
        let mut a =
            Arriving::begin(move |f, all| receive(f, all, &at, 1, "shop", (n, b), plenty)).unwrap();
        a.bytes(&data[..data.len() - 3]);
        let Arriving { to, sent, work } = a;
        drop((to, sent));
        assert_eq!(work.join().unwrap(), ProjectEnd::Failed);
        assert_eq!(names(d.path()), [""; 0]);
    }

    /// What a crash left is deleted at the next start, and a project is not.
    #[test]
    fn a_crash_leaves_nothing_after_the_next_start() {
        let d = tempfile::tempdir().unwrap();
        for p in [".sealedoff-incoming-3/a", "shop"] {
            fs::create_dir_all(d.path().join(PROJECTS).join(p)).unwrap();
        }
        assert_eq!(crate::files::clean_leftovers(d.path()), 1);
        assert_eq!(names(d.path()), ["shop"]);
    }
}
