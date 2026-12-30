// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Reads and writes the frames that messages between `sealedoff-ask` and the app are sent in.
//!
//! A frame is `[u32 length, LE][u16 version, LE][JSON]`, the same shape as the frames between a
//! Space and the Mac in `crates/protocol`. The length counts the version and the JSON. The app
//! reads frames from another program, so a frame that is too long is refused by its length before
//! any memory is reserved for it, and nothing here panics on any input.
//!
//! Where it fits:
//! - Used by `crates/ask/src/tool/link.rs` and by `crates/host/src/control/serve.rs`.
//! - What the JSON says is in `wire.rs`.

use std::io::{self, Read, Write};

/// The version of the frame format. A frame with any other version is refused.
pub const VERSION: u16 = 1;
/// The longest frame in either direction, in bytes, counting the version and the JSON.
pub const MAX_FRAME: usize = 256 * 1024;

/// Why a frame could not be read or written.
#[derive(Debug, thiserror::Error)]
pub enum FrameError {
    /// The other end closed the connection between two frames, which is how a connection ends
    /// normally.
    #[error("the connection ended")]
    Ended,
    /// The connection ended inside a frame.
    #[error("the connection was cut in the middle of a message")]
    Cut,
    /// The frame is longer than [`MAX_FRAME`]. Holds its length.
    #[error("a message of {0} bytes is over the limit")]
    TooLong(usize),
    /// The length leaves no room for the version.
    #[error("a message too short to hold its version")]
    TooShort,
    /// The frame has another version than [`VERSION`]. Holds that version.
    #[error("a message of version {0}")]
    Version(u16),
    #[error(transparent)]
    Io(#[from] io::Error),
}

/// Reads from `from` until `buf` is full. Returns false if the input ended before the first byte,
/// and fails if it ended later.
fn fill(from: &mut impl Read, buf: &mut [u8]) -> Result<bool, FrameError> {
    let mut rest = buf;
    let mut any = false;
    while !rest.is_empty() {
        match from.read(rest) {
            Ok(0) if !any => return Ok(false),
            Ok(0) => return Err(FrameError::Cut),
            Ok(n) => {
                any = true;
                rest = std::mem::take(&mut rest).get_mut(n..).unwrap_or_default();
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(true)
}

/// Reads the next frame and returns its JSON, which is not looked at here.
///
/// Fails with [`FrameError::Ended`] if the connection was closed between two frames.
pub fn read(from: &mut impl Read) -> Result<Vec<u8>, FrameError> {
    let mut head = [0u8; 4];
    if !fill(from, &mut head)? {
        return Err(FrameError::Ended);
    }
    let len = u32::from_le_bytes(head) as usize;
    if len > MAX_FRAME {
        return Err(FrameError::TooLong(len));
    }
    if len < 2 {
        return Err(FrameError::TooShort);
    }
    let mut version = [0u8; 2];
    if !fill(from, &mut version)? {
        return Err(FrameError::Cut);
    }
    let version = u16::from_le_bytes(version);
    if version != VERSION {
        return Err(FrameError::Version(version));
    }
    let mut body = vec![0u8; len - 2];
    if !body.is_empty() && !fill(from, &mut body)? {
        return Err(FrameError::Cut);
    }
    Ok(body)
}

/// Writes `json` as one frame, in a single write. Fails if the frame would be longer than
/// [`MAX_FRAME`].
pub fn write(to: &mut impl Write, json: &[u8]) -> Result<(), FrameError> {
    let len = json.len() + 2;
    if len > MAX_FRAME {
        return Err(FrameError::TooLong(len));
    }
    let mut out = Vec::with_capacity(len + 4);
    out.extend_from_slice(&(len as u32).to_le_bytes());
    out.extend_from_slice(&VERSION.to_le_bytes());
    out.extend_from_slice(json);
    to.write_all(&out)?;
    to.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns `json` as the bytes of one frame.
    fn framed(json: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        write(&mut v, json).unwrap();
        v
    }

    /// Gives out one byte at a time, as a slow or hostile program would.
    struct Drip<'a>(&'a [u8]);
    impl Read for Drip<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.0.len().min(1).min(buf.len());
            buf[..n].copy_from_slice(&self.0[..n]);
            self.0 = &self.0[n..];
            Ok(n)
        }
    }

    /// Frames are read back as they were written, an empty one too, and the end between two frames
    /// is no error.
    #[test]
    fn what_was_written_is_read_back_and_then_it_ends() {
        let mut all = framed(b"{\"a\":1}");
        all.extend(framed(b""));
        let mut r = Drip(&all);
        assert_eq!(read(&mut r).unwrap(), b"{\"a\":1}");
        assert_eq!(read(&mut r).unwrap(), b"");
        assert!(matches!(read(&mut r), Err(FrameError::Ended)));
    }

    /// Only the length is there to read, and it is enough to refuse the frame. The longest frame
    /// allowed is accepted.
    #[test]
    fn a_frame_too_long_is_refused_by_its_length_alone() {
        let head = (u32::MAX).to_le_bytes();
        assert!(matches!(read(&mut &head[..]), Err(FrameError::TooLong(_))));
        let most = vec![b' '; MAX_FRAME - 2];
        assert_eq!(read(&mut &framed(&most)[..]).unwrap().len(), most.len());
        assert!(matches!(
            write(&mut Vec::new(), &vec![b' '; MAX_FRAME - 1]),
            Err(FrameError::TooLong(_))
        ));
    }

    /// A frame cut at any place, too short for its version, or of another version gets an error of
    /// its own.
    #[test]
    fn cut_short_or_of_another_version_is_said_so() {
        let whole = framed(b"{}");
        for n in 1..whole.len() {
            assert!(
                matches!(read(&mut &whole[..n]), Err(FrameError::Cut)),
                "{n}"
            );
        }
        assert!(matches!(
            read(&mut &[1, 0, 0, 0, 9][..]),
            Err(FrameError::TooShort)
        ));
        assert!(matches!(
            read(&mut &[2, 0, 0, 0, 9, 0][..]),
            Err(FrameError::Version(9))
        ));
    }

    /// Two hundred thousand made-up inputs each get a frame or an error. None causes a panic, and
    /// no frame is longer than the limit.
    #[test]
    fn rubbish_is_answered_never_a_panic() {
        // A small generator of numbers that look random but are the same in every run.
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for _ in 0..200_000 {
            let n = (next() % 24) as usize;
            let mut bytes: Vec<u8> = (0..n).map(|_| next() as u8).collect();
            // Half of the longer inputs get a valid start, so that the code behind it is tried too.
            if n >= 6 && next().is_multiple_of(2) {
                bytes[..6].copy_from_slice(&[(next() % 20) as u8, 0, 0, 0, 1, 0]);
            }
            let mut r = &bytes[..];
            while let Ok(body) = read(&mut r) {
                assert!(body.len() <= MAX_FRAME);
            }
        }
    }
}
