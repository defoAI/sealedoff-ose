// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks the NBD server with a small client that is written from the protocol's document.
//!
//! The client opens the disk, reads and writes at odd offsets, goes past the end, and breaks the
//! protocol in many ways. What lies on the disk must stay encrypted, and a client without the right
//! name must get nothing.
//!
//! Where it fits:
//! - Tests `src/nbd.rs` from outside, over a socket or in memory.

use sealedoff_storage::nbd::serve_export;
use sealedoff_storage::*;
use std::io::{Cursor, Read, Write};
use std::os::unix::net::UnixStream;

/// The secret name the disk is served under.
const NAME: &str = "3f9a1c0d4e7b2a6c8d5e1f0a9b3c7d2e";

/// Makes an option of the handshake.
fn option(kind: u32, data: &[u8]) -> Vec<u8> {
    let mut o = b"IHAVEOPT".to_vec();
    o.extend_from_slice(&kind.to_be_bytes());
    o.extend_from_slice(&(data.len() as u32).to_be_bytes());
    o.extend_from_slice(data);
    o
}

/// Makes NBD_OPT_GO for the disk called `name`, which asks for no further information.
fn go(name: &[u8]) -> Vec<u8> {
    let mut data = (name.len() as u32).to_be_bytes().to_vec();
    data.extend_from_slice(name);
    data.extend_from_slice(&0u16.to_be_bytes());
    option(7, &data)
}

/// A client's end of a connection, and the number of its last request.
struct Client(UnixStream, u64);

impl Client {
    /// Goes through the handshake with NBD_OPT_GO. Returns the client and the size of the disk.
    fn connect(mut s: UnixStream) -> (Self, u64) {
        let mut hello = [0u8; 18];
        s.read_exact(&mut hello).unwrap();
        assert_eq!(&hello[..8], b"NBDMAGIC");
        assert_eq!(&hello[8..16], b"IHAVEOPT");
        s.write_all(&3u32.to_be_bytes()).unwrap(); // FIXED_NEWSTYLE | NO_ZEROES
        s.write_all(&go(NAME.as_bytes())).unwrap();
        let mut size = 0;
        loop {
            let mut h = [0u8; 20];
            s.read_exact(&mut h).unwrap();
            let kind = u32::from_be_bytes(h[12..16].try_into().unwrap());
            let mut data = vec![0u8; u32::from_be_bytes(h[16..20].try_into().unwrap()) as usize];
            s.read_exact(&mut data).unwrap();
            if kind == 3 {
                size = u64::from_be_bytes(data[2..10].try_into().unwrap());
            }
            if kind == 1 {
                break;
            }
        }
        (Self(s, 0), size)
    }

    /// Sends a request and returns the answer: its error number, and the data of a read.
    fn request(&mut self, kind: u16, offset: u64, len: u32, payload: &[u8]) -> (u32, Vec<u8>) {
        self.1 += 1;
        let mut r = Vec::new();
        r.extend_from_slice(&0x2560_9513u32.to_be_bytes());
        r.extend_from_slice(&0u16.to_be_bytes());
        r.extend_from_slice(&kind.to_be_bytes());
        r.extend_from_slice(&self.1.to_be_bytes());
        r.extend_from_slice(&offset.to_be_bytes());
        r.extend_from_slice(&len.to_be_bytes());
        r.extend_from_slice(payload);
        self.0.write_all(&r).unwrap();
        let mut h = [0u8; 16];
        self.0.read_exact(&mut h).unwrap();
        assert_eq!(
            u64::from_be_bytes(h[8..16].try_into().unwrap()),
            self.1,
            "handle echoed"
        );
        let err = u32::from_be_bytes(h[4..8].try_into().unwrap());
        let mut data = vec![
            0u8;
            if kind == 0 && err == 0 {
                len as usize
            } else {
                0
            }
        ];
        self.0.read_exact(&mut data).unwrap();
        (err, data)
    }
}

#[test]
fn a_vm_reads_and_writes_the_decrypted_disk() {
    let key = VolumeKey::generate().unwrap();
    let vol = Volume::create(Cursor::new(Vec::new()), &key, 16).unwrap();
    let (server_end, client_end) = UnixStream::pair().unwrap();
    let server = std::thread::spawn(move || {
        let mut s = server_end;
        let mut vol = vol;
        let n = serve_export(&mut s, &mut vol, NAME).unwrap();
        (n, vol.into_inner())
    });
    let (mut c, size) = Client::connect(client_end);
    assert_eq!(size, 16 * SECTOR as u64);

    // A write across a sector's edge, at an odd offset.
    let data: Vec<u8> = (0..6000u32).map(|i| (i % 251) as u8).collect();
    assert_eq!(c.request(1, 4000, 6000, &data).0, 0);
    let (err, back) = c.request(0, 4000, 6000, &[]);
    assert_eq!(err, 0);
    assert_eq!(back, data);
    assert_eq!(c.request(3, 0, 0, &[]).0, 0, "flush");

    // A range past the end is refused, and the connection can still be used.
    assert_eq!(c.request(0, size - 10, 20, &[]).0, 22);
    assert_eq!(c.request(1, size, 4, &[1, 2, 3, 4]).0, 22);
    assert_eq!(c.request(0, 0, 8, &[]).0, 0);

    c.request_disconnect();
    let (handled, raw) = server.join().unwrap();
    assert!(handled >= 7);
    // The file behind the disk holds no plain text.
    let raw = raw.into_inner();
    assert!(!raw.windows(64).any(|w| w == &data[..64]));
}

impl Client {
    /// Sends the request that ends the session.
    fn request_disconnect(&mut self) {
        let mut r = Vec::new();
        r.extend_from_slice(&0x2560_9513u32.to_be_bytes());
        r.extend_from_slice(&0u16.to_be_bytes());
        r.extend_from_slice(&2u16.to_be_bytes());
        r.extend_from_slice(&[0u8; 20]);
        self.0.write_all(&r).unwrap();
    }
}

/// A disk that is served under a secret name answers only a client that asks for that name. Any
/// other name gets an error and nothing of the disk.
#[test]
fn only_the_secret_export_name_opens_the_disk() {
    /// Asks for the disk `name`. Returns the kind of answer, and what the server returned.
    fn ask(name: &[u8]) -> (u32, Result<u64, String>) {
        let (mut ours, theirs) = UnixStream::pair().unwrap();
        let server = std::thread::spawn(move || {
            let key = VolumeKey::from_bytes(&[3u8; 64]);
            let mut vol = Volume::create(Cursor::new(Vec::new()), &key, 8).unwrap();
            let mut s = theirs;
            serve_export(&mut s, &mut vol, NAME).map_err(|e| e.to_string())
        });
        let mut hello = [0u8; 18];
        ours.read_exact(&mut hello).unwrap();
        ours.write_all(&3u32.to_be_bytes()).unwrap();
        ours.write_all(&go(name)).unwrap();
        let mut h = [0u8; 20];
        ours.read_exact(&mut h).unwrap();
        let kind = u32::from_be_bytes(h[12..16].try_into().unwrap());
        drop(ours);
        (kind, server.join().unwrap())
    }
    let (kind, served) = ask(b"space");
    assert_eq!(kind, 0x8000_0006, "unknown export");
    assert!(served.is_err());
    let (kind, _) = ask(b"");
    assert_eq!(kind, 0x8000_0006);
    let (kind, served) = ask(NAME.as_bytes());
    assert_eq!(kind, 3, "the disk's info");
    assert!(served.is_ok());
}

/// A client whose bytes are all known in advance, and what the server sent it.
struct Said(Cursor<Vec<u8>>, Vec<u8>);

impl Read for Said {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(b)
    }
}
impl Write for Said {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.1.write(b)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Makes a disk of 8 sectors in which every byte is 0xA5.
fn full_disk() -> Volume<Cursor<Vec<u8>>> {
    let key = VolumeKey::from_bytes(&[3u8; 64]);
    let mut vol = Volume::create(Cursor::new(Vec::new()), &key, 8).unwrap();
    for n in 0..8 {
        vol.write_sector(n, &[0xA5; SECTOR]).unwrap();
    }
    vol
}

/// Serves the disk to a client that sends `bytes`. Returns the server's result and what the client
/// got.
fn told(
    disk: &mut Volume<Cursor<Vec<u8>>>,
    bytes: Vec<u8>,
) -> (Result<u64, StorageError>, Vec<u8>) {
    let mut s = Said(Cursor::new(bytes), Vec::new());
    let served = serve_export(&mut s, disk, NAME);
    (served, s.1)
}

/// Makes the header of a request.
fn request(magic: u32, kind: u16, offset: u64, len: u32) -> Vec<u8> {
    let mut r = magic.to_be_bytes().to_vec();
    r.extend_from_slice(&0u16.to_be_bytes());
    r.extend_from_slice(&kind.to_be_bytes());
    r.extend_from_slice(&1u64.to_be_bytes());
    r.extend_from_slice(&offset.to_be_bytes());
    r.extend_from_slice(&len.to_be_bytes());
    r
}

/// The number that begins every request.
const REQUEST: u32 = 0x2560_9513;

/// A guest that escapes its VM controls the VM's process. Whatever that sends, the engine serves
/// the disk by the protocol or ends the connection.
#[test]
fn a_client_that_breaks_the_protocol_is_let_go() {
    let mut disk = full_disk();
    let start = 3u32.to_be_bytes().to_vec();
    let refused = |r: Result<u64, StorageError>, why: &str| match r {
        Err(StorageError::Protocol(e)) => assert_eq!(e, why),
        other => panic!("{why}: {other:?}"),
    };
    let mut bad = go(NAME.as_bytes());
    bad[0] ^= 1;
    refused(
        told(&mut disk, [start.clone(), bad].concat()).0,
        "bad option magic",
    );
    let long = option(99, &[0; 4097]);
    refused(
        told(&mut disk, [start.clone(), long].concat()).0,
        "option too long",
    );
    // Endless options that open nothing.
    let many = option(99, b"x").repeat(33);
    refused(
        told(&mut disk, [start.clone(), many].concat()).0,
        "too many options",
    );
    // A name that is longer than the option it is in.
    let mut lying = go(NAME.as_bytes());
    lying[16..20].copy_from_slice(&u32::MAX.to_be_bytes());
    let (served, _) = told(&mut disk, [start.clone(), lying].concat());
    refused(served, "not this disk's export name");

    let open = [start, go(NAME.as_bytes())].concat();
    let after = |r: Vec<u8>| [open.clone(), r].concat();
    refused(
        told(&mut disk, after(request(1, 0, 0, 8))).0,
        "bad request magic",
    );
    let huge = request(REQUEST, 1, 0, (32 << 20) + 1);
    refused(
        told(&mut disk, after(huge)).0,
        "unsupported or oversized request",
    );
    // A write that ends before all of its data has come changes nothing.
    let mut short = request(REQUEST, 1, 0, 4096);
    short.extend_from_slice(&[0; 100]);
    assert!(told(&mut disk, after(short)).0.is_err());
    let mut sector = [0u8; SECTOR];
    disk.read_sector(0, &mut sector).unwrap();
    assert_eq!(sector, [0xA5; SECTOR]);
}

/// Random bytes, and whole sessions with bytes changed or cut off, never cause a panic, and a
/// client that did not give the name gets nothing of the disk. The random numbers start from a
/// fixed seed, so every run is the same.
#[test]
fn no_mutated_session_gets_the_disk_without_its_name() {
    let mut disk = full_disk();
    let open = [3u32.to_be_bytes().to_vec(), go(NAME.as_bytes())].concat();
    let mut session = open.clone();
    session.extend(request(REQUEST, 0, 100, 5000));
    session.extend(request(REQUEST, 1, 4096, 16));
    session.extend([0xA5; 16]);
    session.extend(request(REQUEST, 3, 0, 0));
    session.extend(request(REQUEST, 2, 0, 0));
    let (served, out) = told(&mut disk, session.clone());
    assert_eq!(served.unwrap(), 4);
    let disks = |out: &[u8]| out.windows(16).any(|w| w == [0xA5; 16]);
    assert!(disks(&out), "an honest client reads the disk");

    let mut seed = 0x1508_7105u64;
    let mut next = |below: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed as usize % below
    };
    for round in 0..20_000 {
        let mut bytes = session.clone();
        if round % 4 == 0 {
            bytes = (0..next(200)).map(|_| next(256) as u8).collect();
        } else {
            for _ in 0..1 + next(4) {
                // Half of the changes are in the handshake, which is shorter than what follows it.
                let at = next(if round % 2 == 0 {
                    open.len()
                } else {
                    bytes.len()
                });
                bytes[at] = next(256) as u8;
            }
            bytes.truncate(bytes.len() - next(3) * next(40));
        }
        let named = bytes.windows(NAME.len()).any(|w| w == NAME.as_bytes());
        let (_, out) = told(&mut disk, bytes);
        assert!(named || !disks(&out), "round {round}");
    }
}

/// A disk that counts its syncs, and can make them fail.
struct Synced(
    Cursor<Vec<u8>>,
    std::sync::Arc<std::sync::atomic::AtomicU32>,
    bool,
);

impl Read for Synced {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(b)
    }
}
impl Write for Synced {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.write(b)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl std::io::Seek for Synced {
    fn seek(&mut self, p: std::io::SeekFrom) -> std::io::Result<u64> {
        self.0.seek(p)
    }
}
impl Durable for Synced {
    fn make_durable(&mut self) -> std::io::Result<()> {
        self.1.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.2 {
            Err(std::io::Error::other("the disk is gone"))
        } else {
            Ok(())
        }
    }
}

#[test]
fn a_flush_is_answered_only_once_the_disk_is_synced() {
    // A flush must reach the disk before it is answered, and must report a failure: the guest's
    // journal relies on both.
    for fail in [false, true] {
        let syncs = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let key = VolumeKey::generate().unwrap();
        let dev = Synced(Cursor::new(Vec::new()), syncs.clone(), fail);
        let vol = Volume::create(dev, &key, 8).unwrap();
        let (server_end, client_end) = UnixStream::pair().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, mut vol) = (server_end, vol);
            serve_export(&mut s, &mut vol, NAME).unwrap()
        });
        let (mut c, _) = Client::connect(client_end);
        assert_eq!(c.request(1, 0, 4, &[1, 2, 3, 4]).0, 0);
        let before = syncs.load(std::sync::atomic::Ordering::SeqCst);
        let err = c.request(3, 0, 0, &[]).0;
        assert_eq!(syncs.load(std::sync::atomic::Ordering::SeqCst), before + 1);
        assert_eq!(err, if fail { 5 } else { 0 }, "EIO when the sync fails");
        c.request_disconnect();
        server.join().unwrap();
    }
}
