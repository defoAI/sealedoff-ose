// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Measures how fast a Space's disk is on this Mac.
//!
//! It uses the engine's own path (encryption, layers, and the server over a socket) on real files
//! in `$TMPDIR`:
//!
//! `cargo run --release -p sealedoff-storage --example speed`
//!
//! Where it fits:
//! - Run by hand after a change to `src/`. It measures and checks no limit.
use sealedoff_storage::{nbd, BaseImage, Layered, VolumeKey, SECTOR};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Instant;

/// The size of the disk: 512 MiB.
const SIZE: usize = 512 << 20;

/// Makes a temporary file that is gone when it is closed.
fn file(name: &str) -> File {
    let p = std::env::temp_dir().join(format!("sealedoff-speed-{}-{name}", std::process::id()));
    let f = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(&p)
        .unwrap();
    std::fs::remove_file(&p).unwrap(); // It has no name any more, and is gone when it is closed.
    f
}

/// Sends one request and reads its whole answer.
fn ask(s: &mut UnixStream, kind: u16, at: usize, data: &[u8], out: &mut [u8]) {
    let len = data.len().max(out.len()) as u32;
    let mut m = Vec::with_capacity(28 + data.len());
    m.extend_from_slice(&0x2560_9513u32.to_be_bytes());
    m.extend_from_slice(&0u16.to_be_bytes());
    m.extend_from_slice(&kind.to_be_bytes());
    m.extend_from_slice(&[0u8; 8]);
    m.extend_from_slice(&(at as u64).to_be_bytes());
    m.extend_from_slice(&len.to_be_bytes());
    m.extend_from_slice(data);
    s.write_all(&m).unwrap();
    let mut head = [0u8; 16];
    s.read_exact(&mut head).unwrap();
    assert_eq!(head[4..8], [0; 4], "the disk refused");
    s.read_exact(out).unwrap();
}

/// Makes a disk, serves it to itself, and prints the rate of each kind of access.
fn main() {
    // A base image with its hash.
    let mut base = file("base");
    let block: Vec<u8> = (0..1 << 20).map(|i: u32| ((i * 31) >> 3) as u8).collect();
    let mut sha = Sha256::new();
    for _ in 0..SIZE >> 20 {
        base.write_all(&block).unwrap();
        sha.update(&block);
    }
    let sha: [u8; 32] = sha.finalize().into();
    let rate = |what: &str, bytes: usize, t: Instant| {
        println!(
            "{what}: {:.0} MB/s",
            bytes as f64 / 1e6 / t.elapsed().as_secs_f64()
        );
    };
    let t = Instant::now();
    let base = BaseImage::open(base, &sha).unwrap();
    rate("check a whole image", SIZE, t);
    // The disk on top of it, served on another thread.
    let key = VolumeKey::generate().unwrap();
    let mut disk = Layered::create(base, file("top"), &key).unwrap();
    let (mut s, mut theirs) = UnixStream::pair().unwrap();
    let server = std::thread::spawn(move || nbd::serve_export(&mut theirs, &mut disk, "").unwrap());
    // The shortest handshake: the greeting (18 bytes), the flags, then the disk by its empty name.
    let mut hello = [0u8; 18];
    s.read_exact(&mut hello).unwrap();
    s.write_all(&3u32.to_be_bytes()).unwrap();
    s.write_all(b"IHAVEOPT").unwrap();
    s.write_all(&[0, 0, 0, 1, 0, 0, 0, 0]).unwrap();
    let mut size = [0u8; 10];
    s.read_exact(&mut size).unwrap();
    assert_eq!(
        u64::from_be_bytes(size[..8].try_into().unwrap()),
        SIZE as u64
    );

    let mut out = vec![0u8; 1 << 20];
    let all = |s: &mut UnixStream, out: &mut [u8], what: &str| {
        let t = Instant::now();
        for i in 0..SIZE >> 20 {
            ask(s, 0, i << 20, &[], out);
        }
        rate(what, SIZE, t);
    };
    // Small reads that alternate between places of the system image, as when programs start.
    let hop = |i: usize| (i % 16 * (24 << 20)) + (i / 16) * SECTOR;
    let mut small = [0u8; SECTOR];
    let t = Instant::now();
    for i in 0..20_000 {
        ask(&mut s, 0, hop(i), &[], &mut small);
    }
    rate(
        "read the system, 4 KB from 16 places in turn",
        20_000 * SECTOR,
        t,
    );
    all(&mut s, &mut out, "read the system, 1 MB at a time");
    let t = Instant::now();
    for i in 0..SIZE >> 20 {
        ask(&mut s, 1, i << 20, &block, &mut []);
    }
    rate("write, 1 MB at a time", SIZE, t);
    let t = Instant::now();
    ask(&mut s, 3, 0, &[], &mut []);
    println!("…and make it durable: {:.2} s", t.elapsed().as_secs_f64());
    all(&mut s, &mut out, "read it back, 1 MB at a time");
    drop(s);
    server.join().unwrap();
}
