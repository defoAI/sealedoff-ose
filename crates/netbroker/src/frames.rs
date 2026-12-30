// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Carries Ethernet frames over a byte stream.
//!
//! A vsock connection takes a Space's frames to its first appliance, and one appliance's frames to
//! the next. Each frame is sent as its length (two bytes, big-endian) followed by its bytes.
//!
//! Where it fits:
//! - The engine uses a [`FramedLink`] for the way to the appliances (`crates/engine/src/net.rs`),
//!   and the broker in an appliance reads the other end (`broker/run.rs`).

use std::io::{self, Read, Write};

/// The largest frame either side accepts: an Ethernet frame with a 1500-byte payload, and room for
/// a VLAN tag. A longer one ends the stream, because the other side is broken or hostile.
pub const MAX_FRAME: usize = 1522;

/// The most frames [`FrameReader::read_from`] returns at once.
pub const MAX_BATCH: usize = 256;

/// Collects bytes from a stream and returns the whole frames in them.
#[derive(Default)]
pub struct FrameReader {
    buf: Vec<u8>,
}

impl FrameReader {
    /// Makes a reader with nothing in it.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds bytes as they came from the stream.
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// Takes the next whole frame out. Returns `Ok(None)` when more bytes are needed. A frame that
    /// is empty or longer than [`MAX_FRAME`] is an error.
    pub fn next_frame(&mut self) -> io::Result<Option<Vec<u8>>> {
        if self.buf.len() < 2 {
            return Ok(None);
        }
        let len = u16::from_be_bytes([self.buf[0], self.buf[1]]) as usize;
        if len == 0 || len > MAX_FRAME {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "frame length"));
        }
        if self.buf.len() < 2 + len {
            return Ok(None);
        }
        let frame = self.buf[2..2 + len].to_vec();
        self.buf.drain(..2 + len);
        Ok(Some(frame))
    }

    /// Reads what the stream has now (it may be non-blocking) and returns the whole frames in it.
    /// `Ok(None)` means the stream has ended.
    pub fn read_from(&mut self, r: &mut impl Read) -> io::Result<Option<Vec<Vec<u8>>>> {
        let mut chunk = [0u8; 16 * 1024];
        // At most one batch for each call, with frames that are already buffered first. The rest
        // waits here or in the stream, so a sender that never pauses can't keep the caller from its
        // other work.
        let mut out = Vec::new();
        self.take_into(&mut out)?;
        if out.len() >= MAX_BATCH {
            return Ok(Some(out));
        }
        loop {
            match r.read(&mut chunk) {
                Ok(0) => {
                    if out.is_empty() {
                        return Ok(None);
                    }
                    break;
                }
                Ok(n) => {
                    self.push(&chunk[..n]);
                    self.take_into(&mut out)?;
                    if n < chunk.len() || out.len() >= MAX_BATCH {
                        break;
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(Some(out))
    }

    /// Moves whole buffered frames to `out` until it holds a batch.
    fn take_into(&mut self, out: &mut Vec<Vec<u8>>) -> io::Result<()> {
        while out.len() < MAX_BATCH {
            match self.next_frame()? {
                Some(f) => out.push(f),
                None => break,
            }
        }
        Ok(())
    }
}

/// Encodes one frame as the stream carries it.
pub fn encode(frame: &[u8]) -> io::Result<Vec<u8>> {
    if frame.is_empty() || frame.len() > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "frame length"));
    }
    let mut out = Vec::with_capacity(2 + frame.len());
    out.extend_from_slice(&(frame.len() as u16).to_be_bytes());
    out.extend_from_slice(frame);
    Ok(out)
}

/// Writes one whole frame. The stream must block, or have a write timeout.
pub fn write_frame(w: &mut impl Write, frame: &[u8]) -> io::Result<()> {
    w.write_all(&encode(frame)?)
}

/// A non-blocking stream of frames on a file descriptor (a vsock connection, or a socket in a
/// test). Reading returns whole frames; writing queues what the stream can't take yet.
#[cfg(unix)]
pub struct FramedLink<S> {
    stream: S,
    reader: FrameReader,
    /// Encoded frames that the stream has not taken yet.
    out: Vec<u8>,
    /// How many frames were dropped because the other side read nothing for a while (TCP sends them
    /// again).
    pub dropped: u64,
}

/// The most bytes queued for a stream whose other side does not read. Beyond it, frames are
/// dropped.
#[cfg(unix)]
const MAX_QUEUED: usize = 4 << 20;

#[cfg(unix)]
impl<S: Read + Write + std::os::fd::AsRawFd> FramedLink<S> {
    /// Makes a link on `stream`, which becomes non-blocking.
    pub fn new(stream: S) -> io::Result<Self> {
        set_nonblocking(stream.as_raw_fd())?;
        Ok(Self {
            stream,
            reader: FrameReader::new(),
            out: Vec::new(),
            dropped: 0,
        })
    }

    /// Returns the stream's file descriptor, for a run loop to wait on.
    pub fn fd(&self) -> std::os::fd::RawFd {
        self.stream.as_raw_fd()
    }

    /// Returns the frames that have arrived; `Ok(None)` once the stream has ended.
    pub fn recv(&mut self) -> io::Result<Option<Vec<Vec<u8>>>> {
        self.reader.read_from(&mut self.stream)
    }

    /// Queues a frame, and writes what the stream takes now.
    pub fn send(&mut self, frame: &[u8]) -> io::Result<()> {
        if self.out.len() > MAX_QUEUED {
            self.dropped += 1;
            return self.flush();
        }
        self.out.extend_from_slice(&encode(frame)?);
        self.flush()
    }

    /// Writes queued bytes until the stream would block.
    pub fn flush(&mut self) -> io::Result<()> {
        while !self.out.is_empty() {
            match self.stream.write(&self.out) {
                Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
                Ok(n) => {
                    self.out.drain(..n);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    /// Returns whether bytes are waiting for the stream to take them.
    pub fn wants_write(&self) -> bool {
        !self.out.is_empty()
    }
}

#[cfg(unix)]
fn set_nonblocking(fd: std::os::fd::RawFd) -> io::Result<()> {
    // SAFETY: `fcntl` takes only numbers; a closed fd gives an error.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    // SAFETY: as above.
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_come_back_whole_however_the_bytes_arrive() {
        let a = vec![1u8; 60];
        let b = vec![2u8; 1514];
        let mut bytes = encode(&a).unwrap();
        bytes.extend(encode(&b).unwrap());
        let mut r = FrameReader::new();
        let mut got = Vec::new();
        for byte in bytes.chunks(7) {
            r.push(byte);
            while let Some(f) = r.next_frame().unwrap() {
                got.push(f);
            }
        }
        assert_eq!(got, vec![a, b]);
    }

    /// From a stream that never pauses, each call returns only a limited batch of frames.
    #[test]
    fn a_read_returns_a_bounded_batch() {
        let mut wire = Vec::new();
        for _ in 0..1000 {
            wire.extend(encode(&[7u8; 100]).unwrap());
        }
        let mut src = &wire[..];
        let mut r = FrameReader::new();
        let mut total = 0;
        while let Some(batch) = r.read_from(&mut src).unwrap() {
            assert!(batch.len() <= MAX_BATCH, "{}", batch.len());
            total += batch.len();
            if src.is_empty() && batch.is_empty() {
                break;
            }
        }
        // Nothing is lost: the frames that stayed buffered come out of later reads.
        while let Some(f) = r.next_frame().unwrap() {
            assert_eq!(f.len(), 100);
            total += 1;
        }
        assert_eq!(total, 1000);
    }

    #[test]
    fn an_empty_or_oversized_frame_ends_the_stream() {
        for len in [0u16, (MAX_FRAME + 1) as u16, u16::MAX] {
            let mut r = FrameReader::new();
            r.push(&len.to_be_bytes());
            r.push(&[0u8; 8]);
            assert!(r.next_frame().is_err(), "length {len}");
        }
        assert!(encode(&[]).is_err());
        assert!(encode(&vec![0u8; MAX_FRAME + 1]).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_framed_link_carries_frames_both_ways() {
        let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut a = FramedLink::new(a).unwrap();
        let mut b = FramedLink::new(b).unwrap();
        assert!(
            b.recv().unwrap().unwrap().is_empty(),
            "nothing yet, no block"
        );
        for i in 0..100u8 {
            a.send(&[i; 1000]).unwrap();
        }
        let mut got = Vec::new();
        while got.len() < 100 {
            a.flush().unwrap();
            got.extend(b.recv().unwrap().unwrap());
        }
        assert!(got
            .iter()
            .enumerate()
            .all(|(i, f)| f == &vec![i as u8; 1000]));
        drop(a);
        assert!(b.recv().unwrap().is_none(), "the other end went away");
    }

    #[test]
    fn a_stream_that_ends_says_so() {
        let mut r = FrameReader::new();
        let mut empty: &[u8] = &[];
        assert!(r.read_from(&mut empty).unwrap().is_none());
        let bytes = encode(&[9u8; 20]).unwrap();
        let mut s: &[u8] = &bytes;
        let got = r.read_from(&mut s).unwrap().unwrap();
        assert_eq!(got, vec![vec![9u8; 20]]);
    }
}
