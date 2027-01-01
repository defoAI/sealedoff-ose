// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Writes a capture as a pcapng file, which Wireshark and tcpdump open.
//!
//! A comment on the first frame of each connection says what became of it, in the words of the
//! commands: `allow`, or `block by=rule rule=3`. With headers only, the content of
//! every connection is left out; lookups stay whole, because the names are what they are about.
//!
//! Where it fits:
//! - Called by `mod.rs` beside this file when the user saves a capture.

use super::{Capture, Kept, Line, Outcome, What};
use sealedoff_netbroker::{seen, Seen};
use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::{BufWriter, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

/// More bytes than any frame on a Space's link has.
const LONGEST: u32 = 256 << 10;

/// Adds one option to a block: its number, its length and its text, filled up to 4 bytes.
fn option(out: &mut Vec<u8>, number: u16, text: &[u8]) {
    let text = text.get(..text.len().min(1000)).unwrap_or_default();
    out.extend(number.to_le_bytes());
    out.extend((text.len() as u16).to_le_bytes());
    out.extend(text);
    out.resize(out.len().next_multiple_of(4), 0);
}

/// Writes one block of the file: its type, its length, its content, and its length again.
fn block(out: &mut impl Write, kind: u32, body: &[u8]) -> std::io::Result<()> {
    let len = (body.len() + 12) as u32;
    out.write_all(&kind.to_le_bytes())?;
    out.write_all(&len.to_le_bytes())?;
    out.write_all(body)?;
    out.write_all(&len.to_le_bytes())
}

/// Returns what the comment on a line's first frame says.
fn comment(l: &Line) -> String {
    let what = match l.outcome {
        Outcome::LetOut => "allow".to_string(),
        Outcome::Waiting => "no answer".to_string(),
        Outcome::NotFound => "not found".to_string(),
        Outcome::Stopped => match &l.by {
            Some(by) => {
                let rule = by.rule.map_or(String::new(), |n| format!(" rule={n}"));
                let list = by
                    .name
                    .as_ref()
                    .map_or(String::new(), |n| format!(" list={n}"));
                format!("block by={}{rule}{list}", by.what)
            }
            None => "block".to_string(),
        },
    };
    match &l.name {
        Some(n) if l.what != What::Lookup => format!("{what} name={n}"),
        _ => what,
    }
}

/// Returns how much of a frame is kept when only headers are wanted.
fn head_of(frame: &[u8]) -> usize {
    let len = match seen(frame) {
        Some(Seen::Tcp { head, .. }) => head,
        Some(Seen::Udp { from, to, head, .. }) if from.port() != 53 && to.port() != 53 => head,
        _ => frame.len(),
    };
    len.min(frame.len())
}

/// Writes `c` to the new file `path`, which only this user can read. If that fails, no part of the
/// file is left.
pub(super) fn write(c: &Capture, path: &Path, headers_only: bool) -> std::io::Result<()> {
    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    let done = write_to(c, &mut BufWriter::new(file), headers_only);
    if done.is_err() {
        let _ = std::fs::remove_file(path);
    }
    done
}

/// Writes the blocks of the file.
fn write_to(c: &Capture, out: &mut impl Write, headers_only: bool) -> std::io::Result<()> {
    // The section: byte order, version 1.0, a length that is not said, and the program.
    let mut head = Vec::new();
    head.extend(0x1a2b_3c4du32.to_le_bytes());
    head.extend(1u16.to_le_bytes());
    head.extend(0u16.to_le_bytes());
    head.extend(u64::MAX.to_le_bytes());
    option(&mut head, 4, b"SealedOff");
    option(&mut head, 0, b"");
    block(out, 0x0a0d_0d0a, &head)?;
    // The one interface: Ethernet, and the longest frame there is. The format also has a value for "no
    // limit", but the tcpdump of macOS then opens no frame at all.
    let mut link = Vec::new();
    link.extend(1u16.to_le_bytes());
    link.extend(0u16.to_le_bytes());
    link.extend(LONGEST.to_le_bytes());
    block(out, 1, &link)?;
    // The frames, each with its time in microseconds.
    let mut said = HashSet::new();
    for k in &c.frames {
        let line = k.line.and_then(|i| c.lines.get(i));
        if line.is_some_and(|l| !c.wants(l)) {
            continue;
        }
        let first = k.line.is_some_and(|i| said.insert(i));
        let note = line.filter(|_| first).map(comment);
        block(out, 6, &packet(c, k, headers_only, note))?;
    }
    out.flush()
}

/// Returns the content of the block for one frame.
fn packet(c: &Capture, k: &Kept, headers_only: bool, note: Option<String>) -> Vec<u8> {
    let frame = c.bytes.get(k.from..k.to).unwrap_or_default();
    let kept = match headers_only {
        true => head_of(frame),
        false => frame.len(),
    };
    let mut b = Vec::with_capacity(kept + 64);
    b.extend(0u32.to_le_bytes());
    b.extend(((k.at >> 32) as u32).to_le_bytes());
    b.extend((k.at as u32).to_le_bytes());
    b.extend((kept as u32).to_le_bytes());
    b.extend((frame.len() as u32).to_le_bytes());
    b.extend(frame.get(..kept).unwrap_or_default());
    b.resize(b.len().next_multiple_of(4), 0);
    // Which way it went: 1 for a frame that the Space got, 2 for one that it sent.
    option(&mut b, 2, &(if k.sent { 2u32 } else { 1 }).to_le_bytes());
    if let Some(n) = note {
        option(&mut b, 1, n.as_bytes());
    }
    option(&mut b, 0, b"");
    b
}
