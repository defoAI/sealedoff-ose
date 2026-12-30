// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! What a VM process asks of the disk server.
//!
//! Where it fits: run by scripts/fuzz.sh.

#![no_main]
use libfuzzer_sys::fuzz_target;
use sealedoff_storage::{nbd, StorageError, SECTOR};
use std::io::{Cursor, Read, Write};

/// A client that says `ask` and hears everything.
struct Client<'a>(Cursor<&'a [u8]>);

impl Read for Client<'_> {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(b)
    }
}
impl Write for Client<'_> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A small disk in memory. A request outside it is a fault in the server, so it panics.
struct Disk(Vec<u8>);

impl nbd::BlockDevice for Disk {
    fn sectors(&self) -> u64 {
        (self.0.len() / SECTOR) as u64
    }
    fn read_sector(&mut self, n: u64, out: &mut [u8]) -> Result<(), StorageError> {
        self.read_sectors(n, out)
    }
    fn write_sector(&mut self, n: u64, data: &[u8]) -> Result<(), StorageError> {
        self.write_sectors(n, data)
    }
    fn read_sectors(&mut self, n: u64, out: &mut [u8]) -> Result<(), StorageError> {
        let at = n as usize * SECTOR;
        out.copy_from_slice(&self.0[at..at + out.len()]);
        Ok(())
    }
    fn write_sectors(&mut self, n: u64, data: &[u8]) -> Result<(), StorageError> {
        let at = n as usize * SECTOR;
        self.0[at..at + data.len()].copy_from_slice(data);
        Ok(())
    }
    fn flush(&mut self) -> Result<(), StorageError> {
        Ok(())
    }
    fn discard(&mut self, n: u64, count: u64) -> Result<(), StorageError> {
        let at = n as usize * SECTOR;
        self.0[at..at + count as usize * SECTOR].fill(0);
        Ok(())
    }
}

fuzz_target!(|data: &[u8]| {
    let mut disk = Disk(vec![0; 64 * SECTOR]);
    // The first byte decides whether the client says its hello by itself or gets a right one, so that
    // both the hello and the requests after it are reached.
    let Some((how, rest)) = data.split_first() else { return };
    let mut ask = Vec::new();
    if how & 1 == 1 {
        ask.extend_from_slice(&1u32.to_be_bytes());
        ask.extend_from_slice(b"IHAVEOPT");
        ask.extend_from_slice(&1u32.to_be_bytes());
        ask.extend_from_slice(&1u32.to_be_bytes());
        ask.push(b'd');
    }
    ask.extend_from_slice(rest);
    let _ = nbd::serve_export(&mut Client(Cursor::new(&ask)), &mut disk, "d");
});
