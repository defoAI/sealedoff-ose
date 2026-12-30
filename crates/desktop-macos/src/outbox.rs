// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Sends messages to a Space without waiting for it.
//!
//! A Space may stop reading, by accident or on purpose. If the main thread wrote to it directly,
//! that would stop every window of SealedOff. So a message is only put in a queue, and a thread for
//! each connection writes it.
//!
//! How it works:
//! 1. [`Outbox::send`] encodes a message, adds it to the queue and returns at once.
//! 2. The thread writes the messages in order, and wipes each from memory afterwards.
//! 3. If too much waits, or a write makes no progress for too long, the connection is closed in
//!    both directions and [`Outbox::stalled`] returns true.
//!
//! Where it fits:
//! - A Space's `SpaceView` has one for the compositor's connection, and `elsewhere.rs` one for the
//!   watch connection.
//! - The thread that reads from the Space (`events.rs`) notices the closed connection and closes
//!   the Space.

use sealedoff_protocol::{encode, HostMsg};
use std::io::Write;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::Arc;
use std::time::Duration;
use zeroize::Zeroizing;

/// How long a write may go without progress before the connection is closed.
const WRITE_WAIT: Duration = Duration::from_secs(10);
/// The most bytes that may wait in the queue. This is far more than a paste, the largest thing sent
/// here.
const MOST_WAITING: usize = 32 << 20;

/// What the queue's owner and the writing thread share.
struct Shared {
    stream: UnixStream,
    /// How many bytes are in the queue.
    waiting: AtomicUsize,
    /// The connection was closed because the Space did not keep up.
    stalled: AtomicBool,
}

impl Shared {
    /// Closes the connection in both directions, so that the thread that reads from the Space ends
    /// too.
    fn stall(&self) {
        self.stalled.store(true, Ordering::SeqCst);
        let _ = self.stream.shutdown(std::net::Shutdown::Both);
    }
}

/// The queue of messages to one Space on one connection.
pub struct Outbox {
    /// The encoded messages. Each is wiped from memory once it is written, since it may be a paste.
    tx: Sender<Zeroizing<Vec<u8>>>,
    shared: Arc<Shared>,
}

impl Outbox {
    /// Makes the queue for `stream` and starts the thread that writes to it.
    pub fn new(stream: UnixStream) -> std::io::Result<Self> {
        Self::with(stream, WRITE_WAIT)
    }

    /// As [`Self::new`], with the time a write may take, which tests make short.
    fn with(stream: UnixStream, wait: Duration) -> std::io::Result<Self> {
        stream.set_write_timeout(Some(wait))?;
        let shared = Arc::new(Shared {
            stream,
            waiting: AtomicUsize::new(0),
            stalled: AtomicBool::new(false),
        });
        let (tx, rx) = channel::<Zeroizing<Vec<u8>>>();
        let s = shared.clone();
        std::thread::Builder::new()
            .name("to a Space".into())
            .spawn(move || {
                for frame in rx {
                    match (&s.stream).write_all(&frame) {
                        Ok(()) => s.waiting.fetch_sub(frame.len(), Ordering::SeqCst),
                        // The Space closed the connection. The thread that reads from it notices
                        // that by itself.
                        Err(e) if e.kind() == std::io::ErrorKind::BrokenPipe => return,
                        Err(_) => return s.stall(),
                    };
                }
            })?;
        Ok(Self { tx, shared })
    }

    /// Adds `msg` to the queue without waiting. Returns false when the connection is closed or the
    /// message can't be encoded.
    pub fn send(&self, msg: &HostMsg) -> bool {
        let Ok(frame) = encode(msg).map(Zeroizing::new) else {
            return false;
        };
        if self.stalled() {
            return false;
        }
        let waiting = self.shared.waiting.fetch_add(frame.len(), Ordering::SeqCst);
        if waiting + frame.len() > MOST_WAITING {
            self.shared.stall();
            return false;
        }
        self.tx.send(frame).is_ok()
    }

    /// Returns whether the connection was closed because the Space stopped reading.
    pub fn stalled(&self) -> bool {
        self.shared.stalled.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::time::Instant;

    fn until(what: impl Fn() -> bool) -> bool {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(5) {
            if what() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn a_space_that_never_reads_holds_up_nobody_and_is_let_go() {
        let (ours, mut deaf) = UnixStream::pair().unwrap();
        let (also, mut reads) = UnixStream::pair().unwrap();
        let bad = Outbox::with(ours, Duration::from_millis(300)).unwrap();
        let good = Outbox::with(also, Duration::from_millis(300)).unwrap();
        let msg = HostMsg::Ping { seq: 7 };
        let t0 = Instant::now();
        for _ in 0..50_000 {
            bad.send(&msg);
        }
        assert!(good.send(&msg));
        assert!(t0.elapsed() < Duration::from_secs(2), "sending only queues");
        let want = encode(&msg).unwrap();
        let mut got = vec![0u8; want.len()];
        reads.read_exact(&mut got).unwrap();
        assert_eq!(got, want);
        assert!(until(|| bad.stalled()));
        assert!(!bad.send(&msg) && !good.stalled());
        // The connection has ended for the thread that reads from it as well.
        let mut rest = Vec::new();
        deaf.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        assert!(deaf.read_to_end(&mut rest).is_ok());
    }

    #[test]
    fn too_much_waiting_lets_it_go_before_the_time_is_up() {
        let (ours, _deaf) = UnixStream::pair().unwrap();
        let o = Outbox::with(ours, Duration::from_secs(60)).unwrap();
        let paste = HostMsg::PutFile {
            name: "a".into(),
            data: vec![0; sealedoff_protocol::MAX_FILE_CHUNK],
            first: true,
            last: false,
        };
        // The messages are sent without a pause between them: with one, so many would take almost
        // as long as `until` allows.
        let enough = MOST_WAITING / sealedoff_protocol::MAX_FILE_CHUNK + 2;
        assert!((0..enough).any(|_| !o.send(&paste)));
        assert!(o.stalled());
    }

    #[test]
    fn a_space_that_closed_is_no_stall() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        let o = Outbox::with(ours, Duration::from_millis(300)).unwrap();
        drop(theirs);
        assert!(until(|| !o.send(&HostMsg::Ping { seq: 1 })));
        assert!(!o.stalled());
    }
}
