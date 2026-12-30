// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Reads and writes the body of an HTTP message, whole or in chunks.
//!
//! Where it fits: `gate.rs` reads each body with [`Body`] and writes it anew with [`Chunks`], so the
//! chunks that a Space or GitHub made never reach the other side.

use crate::head::Length;
use std::io::{self, Read, Write};

/// A body that is read from a connection. It ends where the head said, and reads nothing beyond.
pub struct Body<R> {
    from: R,
    left: Left,
}

/// What is still to come of a body.
enum Left {
    Bytes(u64),
    /// The rest of a chunk. `first` says that no chunk was read yet, and so no line end comes before.
    Chunk {
        rest: u64,
        first: bool,
    },
    ToTheEnd,
    Nothing,
}

fn bad() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "a body that breaks the rules")
}

impl<R: Read> Body<R> {
    /// Reads a body of `length` from `from`. One without a length lasts to the end of the connection if
    /// `to_the_end`, and is empty otherwise.
    pub fn new(from: R, length: Length, to_the_end: bool) -> Self {
        let left = match length {
            Length::Bytes(n) => Left::Bytes(n),
            Length::Chunked => Left::Chunk {
                rest: 0,
                first: true,
            },
            Length::None if to_the_end => Left::ToTheEnd,
            Length::None => Left::Nothing,
        };
        Self { from, left }
    }

    /// Reads one line of the chunks' own, without its end.
    fn line(&mut self) -> io::Result<Vec<u8>> {
        let mut line = Vec::new();
        while !line.ends_with(b"\r\n") {
            let mut b = [0];
            self.from.read_exact(&mut b)?;
            line.push(b[0]);
            if line.len() > 18 {
                return Err(bad());
            }
        }
        line.truncate(line.len() - 2);
        Ok(line)
    }

    /// Reads the size of the next chunk; 0 is the last. Nothing but the size may be in its line, and
    /// nothing may follow the last chunk.
    fn next_chunk(&mut self, first: bool) -> io::Result<u64> {
        if !first && !self.line()?.is_empty() {
            return Err(bad());
        }
        let line = self.line()?;
        let hex = (1..=12).contains(&line.len()) && line.iter().all(u8::is_ascii_hexdigit);
        let text = std::str::from_utf8(&line)
            .ok()
            .filter(|_| hex)
            .ok_or_else(bad)?;
        let size = u64::from_str_radix(text, 16).map_err(|_| bad())?;
        if size == 0 && !self.line()?.is_empty() {
            return Err(bad());
        }
        Ok(size)
    }
}

impl<R: Read> Read for Body<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if let Left::Chunk { rest: 0, first } = self.left {
            self.left = match self.next_chunk(first)? {
                0 => Left::Nothing,
                rest => Left::Chunk { rest, first: false },
            };
        }
        let most = match &self.left {
            Left::Bytes(n) | Left::Chunk { rest: n, .. } => (*n).min(out.len() as u64) as usize,
            Left::ToTheEnd => out.len(),
            Left::Nothing => 0,
        };
        if most == 0 {
            return Ok(0);
        }
        let n = self.from.read(&mut out[..most])?;
        match &mut self.left {
            Left::Bytes(left) | Left::Chunk { rest: left, .. } => {
                if n == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                *left -= n as u64;
            }
            _ => {}
        }
        Ok(n)
    }
}

/// Writes a body in chunks. [`Self::end`] has to be called, or the other side sees it cut short.
pub struct Chunks<W: Write>(pub W);

impl<W: Write> Chunks<W> {
    /// Writes the last chunk.
    pub fn end(mut self) -> io::Result<()> {
        self.0.write_all(b"0\r\n\r\n")?;
        self.0.flush()
    }
}

impl<W: Write> Write for Chunks<W> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        if !b.is_empty() {
            write!(self.0, "{:x}\r\n", b.len())?;
            self.0.write_all(b)?;
            self.0.write_all(b"\r\n")?;
        }
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(from: &[u8], length: Length) -> io::Result<Vec<u8>> {
        let mut out = Vec::new();
        Body::new(from, length, false)
            .read_to_end(&mut out)
            .map(|_| out)
    }

    #[test]
    fn chunks_are_read_as_they_are_written() {
        let mut wire = Vec::new();
        let mut w = Chunks(&mut wire);
        w.write_all(b"hello ").unwrap();
        w.write_all(&[b'x'; 300]).unwrap();
        w.end().unwrap();
        let mut from = &[&wire[..], b"next"].concat()[..];
        let mut out = Vec::new();
        Body::new(&mut from, Length::Chunked, false)
            .read_to_end(&mut out)
            .unwrap();
        assert_eq!((out.len(), from), (306, &b"next"[..]));
    }

    #[test]
    fn a_body_ends_where_its_head_said() {
        let mut from = &b"abcdef"[..];
        let mut out = Vec::new();
        Body::new(&mut from, Length::Bytes(4), false)
            .read_to_end(&mut out)
            .unwrap();
        assert_eq!((&out[..], from), (&b"abcd"[..], &b"ef"[..]));
        assert!(all(b"ab", Length::Bytes(4)).is_err(), "cut short");
        assert_eq!(all(b"ab", Length::None).unwrap(), b"");
    }

    #[test]
    fn chunks_that_break_the_rules_are_refused() {
        for bad in [
            &b"5;a=b\r\nhello\r\n0\r\n\r\n"[..],
            b"5\nhello\r\n0\r\n\r\n",
            b" 5\r\nhello\r\n0\r\n\r\n",
            b"+5\r\nhello\r\n0\r\n\r\n",
            b"5\r\nhelloX\r\n0\r\n\r\n",
            b"5\r\nhello\r\n0\r\nTrailer: x\r\n\r\n",
            b"fffffffffffffffff\r\n",
            b"\r\n",
            b"5\r\nhel",
            b"5\r\nhello\r\n",
        ] {
            assert!(
                all(bad, Length::Chunked).is_err(),
                "{:?}",
                String::from_utf8_lossy(bad)
            );
        }
    }
}
