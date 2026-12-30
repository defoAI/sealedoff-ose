// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Collects the text that a Space sends when the host asks for what was copied there.
//!
//! The text arrives in chunks, each with the number of the request it answers. A chunk counts only
//! if it comes from the Space that was asked. The host knows that from the connection the chunk
//! arrived on; the number alone is never enough. Otherwise one Space could answer the request sent
//! to another: its text would arrive under the other's name and get round its own *Block* setting.
//! The numbers are random as well, so a Space can't guess the next one from those it has seen.
//!
//! How it works:
//! 1. [`ClipboardReads::ask`] makes a request number and a channel for the result.
//! 2. [`ClipboardReads::answer`] adds each chunk, and sends the result once the last one has come.
//! 3. [`ClipboardReads::forget`] ends a request that was answered or took too long.
//!
//! Where it fits:
//! - `paste.rs` asks as soon as something is copied in a Space, and waits for the result.
//! - `events.rs` passes on the chunks as they arrive.

use sealedoff_engine::crossings::Held;
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use zeroize::Zeroizing;

/// One request that waits for its answer.
struct Read {
    /// The Space that was asked, the only one whose answer counts.
    from: String,
    /// The text so far. It has room for `limit` bytes from the start, since a buffer that grows
    /// leaves copies of the text behind in memory.
    buf: Zeroizing<Vec<u8>>,
    /// The text reached `limit`. Then nothing of it is delivered, rather than a part.
    over: bool,
    tx: Sender<Held>,
}

/// All requests that wait for an answer, by their number.
pub(crate) struct ClipboardReads {
    /// The length in bytes at which a text is refused. A text of exactly this length is refused
    /// too: a Space cuts off what it sends at this length, so it may be the start of something
    /// longer.
    limit: usize,
    reads: Mutex<HashMap<u32, Read>>,
}

impl ClipboardReads {
    pub(crate) fn new(limit: usize) -> Self {
        Self {
            limit,
            reads: Mutex::default(),
        }
    }

    /// Starts a request to Space `from`. Returns the number to send to the Space, and the channel
    /// on which the result arrives.
    pub(crate) fn ask(&self, from: &str) -> (u32, Receiver<Held>) {
        let (tx, rx) = channel();
        let mut reads = self.reads.lock().unwrap();
        let request = loop {
            let r = random_u32();
            if r != 0 && !reads.contains_key(&r) {
                break r;
            }
        };
        reads.insert(
            request,
            Read {
                from: from.to_string(),
                buf: Zeroizing::new(Vec::with_capacity(self.limit)),
                over: false,
                tx,
            },
        );
        (request, rx)
    }

    /// Takes in a chunk of text from Space `space`. `last` ends the text and sends the result. The
    /// chunk is ignored unless this Space was asked under this number.
    pub(crate) fn answer(&self, space: &str, request: u32, data: &[u8], last: bool) {
        let mut reads = self.reads.lock().unwrap();
        let Some(r) = reads.get_mut(&request) else {
            return;
        };
        if r.from != space {
            return;
        }
        if r.buf.len() + data.len() >= self.limit {
            r.over = true;
            r.buf = Zeroizing::default();
        } else if !r.over {
            r.buf.extend_from_slice(data);
        }
        if last {
            let r = reads.remove(&request).expect("present");
            let _ = r.tx.send(match r.over {
                true => Held::TooLong,
                false if r.buf.is_empty() => Held::Nothing,
                false => Held::Text(Arc::new(r.buf)),
            });
        }
    }

    /// Drops request `request`, which was answered or took too long. A chunk that still comes for
    /// it is ignored.
    pub(crate) fn forget(&self, request: u32) {
        self.reads.lock().unwrap().remove(&request);
    }
}

/// Returns a random number that nobody can predict, for a request.
pub(crate) fn random_u32() -> u32 {
    let mut b = [0u8; 4];
    getrandom::fill(&mut b).expect("the system's random source");
    u32::from_ne_bytes(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    const T: Duration = Duration::from_millis(50);

    #[test]
    fn only_the_space_asked_can_answer() {
        let reads = ClipboardReads::new(1024);
        let (request, rx) = reads.ask("work");
        // Incognito answers the request meant for Work, with the right number. It is ignored.
        reads.answer("incognito", request, b"attacker text", true);
        assert!(rx.recv_timeout(T).is_err());
        reads.answer("work", request, b"from ", false);
        reads.answer("work", request, b"work", true);
        let Held::Text(t) = rx.recv_timeout(T).unwrap() else {
            panic!("text")
        };
        assert_eq!(t.as_slice(), b"from work");
    }

    #[test]
    fn numbers_are_not_sequential_and_answers_to_unknown_ones_go_nowhere() {
        let reads = ClipboardReads::new(1024);
        let (a, _ra) = reads.ask("work");
        let (b, _rb) = reads.ask("work");
        assert_ne!(b, a.wrapping_add(1));
        reads.answer("work", a ^ b ^ 1, b"x", true); // no such read: nothing happens
        reads.forget(a);
        reads.answer("work", a, b"late", true); // after it ended: nothing happens
    }

    #[test]
    fn too_much_text_delivers_nothing_rather_than_a_spliced_text() {
        let reads = ClipboardReads::new(8);
        let (request, rx) = reads.ask("work");
        reads.answer("work", request, b"12345", false);
        reads.answer("work", request, b"67890", false); // over the limit
        reads.answer("work", request, b"ab", true); // would fit again, but the read is spoiled
        assert!(matches!(rx.recv_timeout(T).unwrap(), Held::TooLong));
    }

    #[test]
    fn a_text_cut_off_at_the_limit_is_refused_and_one_just_under_it_is_whole() {
        let reads = ClipboardReads::new(8);
        let (request, rx) = reads.ask("work");
        reads.answer("work", request, b"12345678", true);
        assert!(matches!(rx.recv_timeout(T).unwrap(), Held::TooLong));
        let (request, rx) = reads.ask("work");
        reads.answer("work", request, b"1234567", true);
        assert!(matches!(rx.recv_timeout(T).unwrap(), Held::Text(t) if t.len() == 7));
        let (request, rx) = reads.ask("work");
        reads.answer("work", request, b"", true);
        assert!(matches!(rx.recv_timeout(T).unwrap(), Held::Nothing));
    }
}
