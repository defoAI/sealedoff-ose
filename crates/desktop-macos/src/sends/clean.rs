// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Removes the place and time from pictures on their way into a persona.
//!
//! A photo usually says where and when it was taken, which could tie a persona to the user. So a
//! file that is a picture or a video is held until it is whole, cleaned on the host, and only then
//! passed on. If it can't be cleaned, the send fails: nothing arrives with its place and time still
//! in it, unless the user turned the switch off on the sheet.
//!
//! How it works:
//! 1. [`Pictures::entry`] changes the date of a picture, before the target is told of the file.
//! 2. [`Pictures::feed`] looks at a file's name and first bytes. It passes an ordinary file
//!    straight on, and holds a picture until its last piece.
//!
//! Where it fits:
//! - `going.rs` puts every piece of every send through this. For a target that is no persona the
//!   switch counts as off.
//! - Which files are pictures, and how one is cleaned, is in `crates/engine/src/pictures.rs`.

use super::going::{Failure, Sink};
use sealedoff_engine::pictures;
use sealedoff_protocol::{SendEntry, MAX_FILE_CHUNK};

/// Takes the next piece of a file for the target, and whether it is the file's last.
type Out<'a> = dyn FnMut(&[u8], bool) -> Result<(), Failure> + 'a;

/// The cleaning for one send.
pub(crate) struct Pictures {
    /// Whether pictures are to be cleaned.
    pub(crate) clean: bool,
    /// The bytes of the current file so far, if it is to be cleaned.
    pub(crate) held: Option<Vec<u8>>,
    /// Whether it is decided what happens to the current file. Its first piece decides.
    looked: bool,
    /// How many pictures were cleaned.
    pub(crate) cleaned: u32,
    /// How many pictures and videos went as they are, because `clean` is off.
    pub(crate) kept: u32,
}

impl Pictures {
    /// Makes the cleaning for a send. With `clean` off, pictures are only counted.
    pub(crate) fn new(clean: bool) -> Self {
        Pictures {
            clean,
            held: None,
            looked: false,
            cleaned: 0,
            kept: 0,
        }
    }

    /// Returns whether the name of `e` is that of a picture or a video.
    pub(crate) fn named(e: &SendEntry) -> bool {
        e.path.last().is_some_and(|n| pictures::may_carry(n))
    }

    /// Returns the entry that the target gets for `e`. A picture that is to be cleaned is dated
    /// now, since the day a file was last changed is usually the day the picture was taken. Only
    /// the file's name is known here, not its content.
    pub(crate) fn entry(&self, e: &SendEntry) -> SendEntry {
        let mut e = e.clone();
        if self.clean && !e.folder && Self::named(&e) {
            e.modified = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs());
        }
        e
    }

    /// Takes the next piece of file `e`. Passes it to `out`, or holds it until the file is whole
    /// and then passes on the cleaned file. Fails if the file can't be cleaned or is too large for
    /// it.
    pub(crate) fn feed(
        &mut self,
        e: &SendEntry,
        data: &[u8],
        last: bool,
        out: &mut Out<'_>,
    ) -> Result<(), Failure> {
        // The first piece of a file decides whether it is held.
        if !self.looked {
            self.looked = true;
            let picture = Self::named(e) || pictures::format(data).is_some();
            if picture && self.clean {
                if e.bytes > pictures::MAX {
                    return Err(Failure::Key("send.cannotClean", 0));
                }
                self.held = Some(Vec::with_capacity(e.bytes as usize));
            } else if picture {
                self.kept += 1;
            }
        }
        if last {
            self.looked = false;
        }
        // Any other file goes straight on.
        let Some(held) = self.held.as_mut() else {
            return out(data, last);
        };
        held.extend_from_slice(data);
        if !last {
            return Ok(());
        }
        // The file is whole. Clean it, and pass it on in pieces that the protocol allows.
        let whole = self.held.take().expect("held");
        let cleaned = pictures::clean(&whole).map_err(|_| Failure::Key("send.cannotClean", 0))?;
        self.cleaned += 1;
        let mut pieces = cleaned.chunks(MAX_FILE_CHUNK).peekable();
        if pieces.peek().is_none() {
            return out(&[], true);
        }
        while let Some(piece) = pieces.next() {
            out(piece, pieces.peek().is_none())?;
        }
        Ok(())
    }

    /// Takes the next piece of file `e` as [`Self::feed`] does, and writes what comes out to
    /// `sink`.
    pub(crate) fn data(
        &mut self,
        sink: &mut Sink,
        e: &SendEntry,
        data: &[u8],
        last: bool,
    ) -> Result<(), Failure> {
        self.feed(e, data, last, &mut |d, l| {
            sink.data(d, l).map_err(Failure::Other)
        })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn entry(name: &str, bytes: u64) -> SendEntry {
        SendEntry {
            path: vec![name.into()],
            folder: false,
            bytes,
            modified: 1_700_000_000,
        }
    }

    /// Feeds `data` in pieces of `step` bytes, and returns what reaches the target.
    fn through(p: &mut Pictures, e: &SendEntry, data: &[u8], step: usize) -> Result<Vec<u8>, ()> {
        let mut got = Vec::new();
        let mut ended = 0;
        let pieces: Vec<&[u8]> = data.chunks(step).collect();
        for (i, piece) in pieces.iter().enumerate() {
            p.feed(e, piece, i + 1 == pieces.len(), &mut |d, last| {
                got.extend_from_slice(d);
                ended += usize::from(last);
                Ok(())
            })
            .map_err(|_| ())?;
        }
        assert_eq!(ended, 1, "the target is told once that the file ended");
        Ok(got)
    }

    /// A picture for a persona arrives cleaned, or the send fails. With the switch off, everything
    /// goes as it is and is counted.
    #[test]
    fn a_picture_for_a_persona_arrives_cleaned_or_not_at_all() {
        let jpg: &[u8] = include_bytes!("../../../engine/tests/pictures/meta.jpg");
        let cleaned = pictures::clean(jpg).unwrap();
        assert_ne!(cleaned, jpg);
        let text = b"just words, nothing to clean".to_vec();

        let mut p = Pictures::new(true);
        let e = entry("IMG_2041.jpg", jpg.len() as u64);
        assert_eq!(through(&mut p, &e, jpg, 512).unwrap(), cleaned);
        // The picture is dated now, not on the day it was taken.
        assert!(p.entry(&e).modified > e.modified);
        // A picture under another name is recognised by its first bytes.
        let disguised = entry("notes.txt", jpg.len() as u64);
        assert_eq!(through(&mut p, &disguised, jpg, 4096).unwrap(), cleaned);
        // Any other file passes unchanged, with its own date.
        let words = entry("notes.txt", text.len() as u64);
        assert_eq!(through(&mut p, &words, &text, 7).unwrap(), text);
        assert_eq!(p.entry(&words).modified, words.modified);
        assert_eq!((p.cleaned, p.kept), (2, 0));
        // A video fails the send, and so does a picture that is damaged or too large.
        assert!(through(&mut p, &entry("clip.mov", 9), b"not a mov", 4).is_err());
        let mut p = Pictures::new(true);
        assert!(through(&mut p, &entry("cut.jpg", 300), &jpg[..300], 100).is_err());
        let mut p = Pictures::new(true);
        let huge = entry("huge.jpg", pictures::MAX + 1);
        assert!(p
            .feed(&huge, &jpg[..16], false, &mut |_, _| Ok(()))
            .is_err());

        // With the switch off, a picture goes as it is, and is counted for the Audit log.
        let mut p = Pictures::new(false);
        assert_eq!(through(&mut p, &e, jpg, 512).unwrap(), jpg);
        assert_eq!(
            through(&mut p, &entry("clip.mov", 9), b"not a mov", 4).unwrap(),
            b"not a mov"
        );
        assert_eq!(through(&mut p, &words, &text, 7).unwrap(), text);
        assert_eq!((p.cleaned, p.kept), (0, 2));
        assert_eq!(p.entry(&e).modified, e.modified);
    }
}
