// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Reads and writes the frames that the messages between the engine and the app are sent in.
//!
//! A frame is `[u32 length, LE][u8 kind][body]`. The length counts the kind and the body. Kind 0 has
//! a message as JSON. Kind 1 answers a call with bytes: `[u64 number of the call, LE][bytes]`.
//!
//! A frame that is too long is refused by its length, before any memory is reserved for it.
//!
//! Where it fits:
//! - Used at both ends of the socket. What the JSON says is in `lib.rs`.

use serde::{de::DeserializeOwned, Serialize};
use std::io::{self, Read, Write};

/// The longest frame in either direction. The longest things that cross are pictures of windows.
pub const MAX: usize = 32 << 20;

/// What a frame holds.
#[derive(Debug, PartialEq)]
pub enum Frame<T> {
    Message(T),
    /// The answer to the call `id`, in bytes.
    Bytes {
        id: u64,
        bytes: Vec<u8>,
    },
}

/// Returns an error for a frame that nobody of ours would send.
fn wrong(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

/// The longest frame that the app sends. Its messages are short; only the engine sends pictures.
pub const MAX_CALL: usize = 1 << 20;

/// Reads the next frame. Returns `None` if the connection was closed between two frames.
pub fn read<T: DeserializeOwned>(from: &mut impl Read) -> io::Result<Option<Frame<T>>> {
    read_up_to(from, MAX)
}

/// Does the same as [`read`], for frames of at most `most` bytes.
pub fn read_up_to<T: DeserializeOwned>(
    from: &mut impl Read,
    most: usize,
) -> io::Result<Option<Frame<T>>> {
    let mut len = [0u8; 4];
    // The first byte alone tells an ordinary end from one in the middle of a frame.
    let (first, rest) = len.split_at_mut(1);
    loop {
        match from.read(first) {
            Ok(0) => return Ok(None),
            Ok(_) => break,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    from.read_exact(rest)?;
    let len = u32::from_le_bytes(len) as usize;
    if len == 0 || len > most.min(MAX) {
        return Err(wrong("a frame of a wrong length"));
    }
    let mut kind = [0u8];
    from.read_exact(&mut kind)?;
    let mut body = vec![0u8; len - 1];
    from.read_exact(&mut body)?;
    match kind {
        [0] => serde_json::from_slice(&body)
            .map(|m| Some(Frame::Message(m)))
            .map_err(|_| wrong("a message that can't be read")),
        [1] => {
            let (id, bytes) = body
                .split_first_chunk::<8>()
                .ok_or_else(|| wrong("an answer without its number"))?;
            Ok(Some(Frame::Bytes {
                id: u64::from_le_bytes(*id),
                bytes: bytes.to_vec(),
            }))
        }
        _ => Err(wrong("a frame of an unknown kind")),
    }
}

/// Returns `message` as one frame.
pub fn message(message: &impl Serialize) -> io::Result<Vec<u8>> {
    framed(0, &[&serde_json::to_vec(message)?])
}

/// Returns the frame that answers the call `id` with `bytes`.
pub fn bytes(id: u64, bytes: &[u8]) -> io::Result<Vec<u8>> {
    framed(1, &[&id.to_le_bytes(), bytes])
}

/// Writes `message` as one frame.
pub fn write(to: &mut impl Write, m: &impl Serialize) -> io::Result<()> {
    to.write_all(&message(m)?)
}

/// Puts the parts of a body into one frame of the kind `kind`.
fn framed(kind: u8, parts: &[&[u8]]) -> io::Result<Vec<u8>> {
    let len = 1 + parts.iter().map(|p| p.len()).sum::<usize>();
    if len > MAX {
        return Err(wrong("a message that is too long"));
    }
    let mut out = Vec::with_capacity(4 + len);
    out.extend_from_slice(&(len as u32).to_le_bytes());
    out.push(kind);
    parts.iter().for_each(|p| out.extend_from_slice(p));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn back(b: &[u8]) -> io::Result<Option<Frame<Value>>> {
        read(&mut &b[..])
    }

    #[test]
    fn a_frame_comes_back_as_it_was_sent() {
        let m = message(&json!({"a": 1})).unwrap();
        assert_eq!(back(&m).unwrap(), Some(Frame::Message(json!({"a": 1}))));
        let b = bytes(9, &[1, 2, 3]).unwrap();
        let bytes = vec![1, 2, 3];
        assert_eq!(back(&b).unwrap(), Some(Frame::Bytes { id: 9, bytes }));
        assert_eq!(back(&[]).unwrap(), None);
    }

    /// None of these may panic, or reserve the memory that it claims to need.
    #[test]
    fn what_is_no_frame_is_refused() {
        let m = message(&json!([1, 2])).unwrap();
        for cut in 1..m.len() {
            assert!(back(&m[..cut]).is_err(), "cut at {cut}");
        }
        assert!(back(&[0, 0, 0, 0]).is_err());
        assert!(back(&u32::MAX.to_le_bytes()).is_err());
        assert!(back(&[2, 0, 0, 0, 7, 0]).is_err(), "an unknown kind");
        assert!(back(&[3, 0, 0, 0, 1, 0, 0]).is_err(), "no number");
        assert!(back(&[2, 0, 0, 0, 0, b'{']).is_err(), "no JSON");
    }

    /// The engine takes no more from the app than a call can need.
    #[test]
    fn a_frame_longer_than_the_reader_wants_is_refused() {
        let b = message(&"x".repeat(5000)).unwrap();
        assert!(read_up_to::<String>(&mut &b[..], 1000).is_err());
        assert!(read_up_to::<String>(&mut &b[..], 6000).is_ok());
    }
}
