// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! What a Space sends to the gate for GitHub. Whatever it is, GitHub gets one of four requests for the one
//! project, and the Space never gets the key.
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
    let (mut to_space, mut to_github) = (Vec::new(), Vec::new());
    let answer = b"HTTP/1.1 200 OK\r\nContent-Type: application/x-git-receive-pack-result\r\nContent-Length: 4\r\n\r\n0000";
    let github = End(answer, &mut to_github);
    gate::carry(End(data, &mut to_space), || Ok(github), &job());
    assert!(!has(&to_space, KEY) && !has(&to_space, PACKED));
    if to_github.is_empty() {
        return;
    }
    let end = to_github
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("a whole head");
    let head = std::str::from_utf8(&to_github[..end]).expect("a head of ours");
    let mut lines = head.split("\r\n");
    assert!(matches!(
        lines.next().unwrap(),
        "GET /me/app.git/info/refs?service=git-upload-pack HTTP/1.1"
            | "GET /me/app.git/info/refs?service=git-receive-pack HTTP/1.1"
            | "POST /me/app.git/git-upload-pack HTTP/1.1"
            | "POST /me/app.git/git-receive-pack HTTP/1.1"
    ));
    let known = [
        "Host: github.com",
        "User-Agent: git/2 SealedOff",
        "Accept: */*",
        "Connection: close",
        "Git-Protocol: version=2",
        "Content-Encoding: gzip",
        "Transfer-Encoding: chunked",
        "Content-Type: application/x-git-upload-pack-request",
        "Content-Type: application/x-git-receive-pack-request",
    ];
    for l in lines {
        assert!(
            known.contains(&l) || l == format!("Authorization: Basic {PACKED}"),
            "{l}"
        );
    }
    assert!(
        !head.starts_with("GET") || to_github.len() == end + 4,
        "nothing follows a question"
    );
});
