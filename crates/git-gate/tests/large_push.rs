// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Pushes a gigabyte through the gate, and shows that it is never held in memory or stored.
//!
//! Where it fits: `real_git.rs` shows that Git works; this shows what a large project costs.

use sealedoff_git_gate::message::{Answer, Job};
use sealedoff_git_gate::{gate, Key, Repo};
use std::cell::Cell;
use std::io::{self, Read, Write};
use zeroize::Zeroizing;

const SIZE: u64 = 1 << 30;
/// The most that may be on its way inside the gate at any moment.
const MOST: u64 = 128 * 1024;

/// A Space that pushes without end: a head and a list, and then files up to the size.
struct Space<'a> {
    start: &'a [u8],
    left: u64,
    given: &'a Cell<u64>,
    answer: Vec<u8>,
}

impl Read for Space<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        let n = match self.start.is_empty() {
            false => self.start.read(b)?,
            true => {
                let n = self.left.min(b.len() as u64);
                self.left -= n;
                n as usize
            }
        };
        self.given.set(self.given.get() + n as u64);
        Ok(n)
    }
}

impl Write for Space<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.answer.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// GitHub, which counts what it gets and compares it with what the Space gave.
struct GitHub<'a> {
    answer: &'a [u8],
    given: &'a Cell<u64>,
    got: &'a Cell<u64>,
}

impl Read for GitHub<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.answer.read(b)
    }
}

impl Write for GitHub<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.got.set(self.got.get() + b.len() as u64);
        let inside = self.given.get().saturating_sub(self.got.get());
        assert!(inside <= MOST, "{inside} bytes are held");
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_gigabyte_is_pushed_without_being_held() {
    let (old, new) = ("1".repeat(40), "2".repeat(40));
    let line = format!("{old} {new} refs/heads/main");
    let list = format!("{:04x}{line}0000", line.len() + 4);
    let start = format!(
        "POST /me/app.git/git-receive-pack HTTP/1.1\r\nContent-Length: {}\r\n\r\n{list}",
        list.len() as u64 + SIZE
    );
    let (given, got) = (Cell::new(0), Cell::new(0));
    let space = Space {
        start: start.as_bytes(),
        left: SIZE,
        given: &given,
        answer: Vec::new(),
    };
    let answer = b"HTTP/1.1 200 OK\r\nContent-Type: application/x-git-receive-pack-result\r\nContent-Length: 4\r\n\r\n0000";
    let github = GitHub {
        answer,
        given: &given,
        got: &got,
    };
    let job = Job {
        repo: Repo::new("me", "app").unwrap(),
        key: Key::try_from(Zeroizing::new("ghu_test".to_string())).unwrap(),
    };
    assert_eq!(
        gate::carry(space, || Ok(github), &job),
        Answer::Done(vec![])
    );
    assert!(got.get() > SIZE);
}
