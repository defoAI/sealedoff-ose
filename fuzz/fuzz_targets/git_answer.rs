// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! What GitHub answers, or somebody in its place. The Space gets our own head, and a body only if the answer
//! is a good one of the right kind.
//!
//! Where it fits: run by scripts/fuzz.sh.

#![no_main]
use libfuzzer_sys::fuzz_target;
use sealedoff_git_gate::message::Job;
use sealedoff_git_gate::{gate, Key, Repo};
use std::io::{self, Read, Write};

const KEY: &str = "ghu_a_marked_key_0123456789";
/// The key as it goes to GitHub: `x-access-token:` and the key, in base64.
const PACKED: &str = "eC1hY2Nlc3MtdG9rZW46Z2h1X2FfbWFya2VkX2tleV8wMTIzNDU2Nzg5";

/// One end of a connection: what is read from it, and what was written to it.
struct End<'a>(&'a [u8], &'a mut Vec<u8>);
impl Read for End<'_> {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        self.0.read(b)
    }
}
impl Write for End<'_> {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        self.1.write(b)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn job() -> Job {
    Job {
        repo: Repo::new("me", "app").unwrap(),
        key: Key::try_from(zeroize::Zeroizing::new(KEY.to_string())).unwrap(),
    }
}

fn has(all: &[u8], part: &str) -> bool {
    all.windows(part.len()).any(|w| w == part.as_bytes())
}

fuzz_target!(|data: &[u8]| {
    let Some((which, answer)) = data.split_first() else {
        return;
    };
    let list = "00621111111111111111111111111111111111111111 2222222222222222222222222222222222222222 refs/heads/a0000";
    let (ask, kind) = match which % 4 {
        0 => (
            "GET /me/app/info/refs?service=git-upload-pack HTTP/1.1\r\n\r\n".to_string(),
            "upload-pack-advertisement",
        ),
        1 => (
            "GET /me/app/info/refs?service=git-receive-pack HTTP/1.1\r\n\r\n".to_string(),
            "receive-pack-advertisement",
        ),
        2 => (
            "POST /me/app/git-upload-pack HTTP/1.1\r\nContent-Length: 4\r\n\r\n0000".to_string(),
            "upload-pack-result",
        ),
        _ => (
            format!(
                "POST /me/app/git-receive-pack HTTP/1.1\r\nContent-Length: {}\r\n\r\n{list}",
                list.len()
            ),
            "receive-pack-result",
        ),
    };
    let (mut to_space, mut to_github) = (Vec::new(), Vec::new());
    let github = End(answer, &mut to_github);
    gate::carry(End(ask.as_bytes(), &mut to_space), || Ok(github), &job());
    assert!(!to_github.is_empty(), "the request itself is a good one");
    let good = format!("HTTP/1.1 200 OK\r\nContent-Type: application/x-git-{kind}\r\nCache-Control: no-cache\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n");
    if to_space.starts_with(good.as_bytes()) {
        assert!(answer.starts_with(b"HTTP/1.1 200"));
    } else {
        // One of our own lines, with nothing of the answer in it.
        assert!(
            to_space.starts_with(b"HTTP/1.1 403 Forbidden")
                || to_space.starts_with(b"HTTP/1.1 502 Bad Gateway")
        );
        assert!(to_space.len() < 300);
    }
});
