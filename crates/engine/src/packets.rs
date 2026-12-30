// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Records a Space's network traffic in a file that Wireshark opens.
//!
//! The record holds every Ethernet frame that the Space sent and received, before any appliance, in
//! the classic pcap format. The Space's link writes it in the engine, so the guest can neither see
//! nor change it. It ends by itself at [`MAX_BYTES`] or after [`MAX_SECS`], because a forgotten
//! record would fill the disk.
//!
//! Where it fits:
//! - `netview.rs` starts and stops a record, and `net.rs` passes every frame to
//!   [`Recorder::frame`].

use serde::Serialize;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// The most bytes a record may have: 512 MB.
pub const MAX_BYTES: u64 = 512 << 20;
/// How long a record may run: an hour.
pub const MAX_SECS: u64 = 3600;
/// The size of the file's header.
const HEADER: u64 = 24;
/// The size of the header before each frame.
const FRAME_HEADER: u64 = 16;
/// How many bytes of one frame are kept, which is more than a frame on these links can have.
const SNAPLEN: u32 = 65_535;

/// Why a record ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Ended {
    /// The user stopped it.
    Stopped,
    /// The record reached [`MAX_BYTES`].
    Full,
    /// The record ran for [`MAX_SECS`].
    Time,
    /// Writing failed, for example because the disk is full.
    Failed,
    /// The Space stopped.
    SpaceStopped,
}

/// A record as the screen shows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RecordInfo {
    pub path: PathBuf,
    /// When it started, in seconds since 1970.
    pub started: u64,
    /// How large the file is.
    pub bytes: u64,
    pub frames: u64,
    /// Why it ended. `None` while it is running.
    pub ended: Option<Ended>,
}

/// The open file of a record, and its limits.
struct Writer {
    out: BufWriter<File>,
    started: Instant,
    /// After how many bytes the record ends.
    limit_bytes: u64,
    /// After how long it ends.
    limit: Duration,
}

/// One record. The link writes into it, and the engine starts, reads and stops it.
pub struct Recorder {
    /// Whether it is still recording.
    on: AtomicBool,
    /// The open file. `None` once it has ended.
    writer: Mutex<Option<Writer>>,
    info: Mutex<RecordInfo>,
}

impl Recorder {
    /// Creates a record at `path`, and writes the file's header. Fails if the file exists.
    pub fn create(path: &Path) -> std::io::Result<Arc<Recorder>> {
        Self::with_limits(path, MAX_BYTES, Duration::from_secs(MAX_SECS))
    }

    /// Creates a record as [`Self::create`] does, with limits of the caller's own.
    fn with_limits(
        path: &Path,
        limit_bytes: u64,
        limit: Duration,
    ) -> std::io::Result<Arc<Recorder>> {
        let f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            // The file holds everything the Space sent and received, so only this user may read it.
            .mode(0o600)
            .open(path)?;
        let mut out = BufWriter::new(f);
        // The header of classic pcap: magic number, version 2.4, time zone, accuracy, longest
        // frame, Ethernet (1).
        out.write_all(&0xa1b2_c3d4u32.to_le_bytes())?;
        out.write_all(&2u16.to_le_bytes())?;
        out.write_all(&4u16.to_le_bytes())?;
        out.write_all(&0i32.to_le_bytes())?;
        out.write_all(&0u32.to_le_bytes())?;
        out.write_all(&SNAPLEN.to_le_bytes())?;
        out.write_all(&1u32.to_le_bytes())?;
        Ok(Arc::new(Recorder {
            on: AtomicBool::new(true),
            writer: Mutex::new(Some(Writer {
                out,
                started: Instant::now(),
                limit_bytes,
                limit,
            })),
            info: Mutex::new(RecordInfo {
                path: path.to_path_buf(),
                started: crate::now(),
                bytes: HEADER,
                frames: 0,
                ended: None,
            }),
        }))
    }

    /// Returns whether it is still recording. This needs no lock, because it is asked for every
    /// frame.
    pub fn on(&self) -> bool {
        self.on.load(Ordering::Relaxed)
    }

    /// Adds one frame, sent or received.
    pub fn frame(&self, frame: &[u8]) {
        if !self.on() {
            return;
        }
        let mut w = self.writer.lock().unwrap();
        let Some(wr) = w.as_mut() else {
            return;
        };
        let mut info = self.info.lock().unwrap();
        // End the record if it has reached a limit.
        let ended = if wr.started.elapsed() >= wr.limit {
            Some(Ended::Time)
        } else if info.bytes + FRAME_HEADER + frame.len() as u64 > wr.limit_bytes {
            Some(Ended::Full)
        } else {
            None
        };
        if let Some(e) = ended {
            drop(info);
            drop(w);
            self.stop(e);
            return;
        }
        // Write the frame with its header: the time, the length kept, and the length it had.
        let t = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        let kept = frame.len().min(SNAPLEN as usize);
        let ok = wr
            .out
            .write_all(&(t.as_secs() as u32).to_le_bytes())
            .and_then(|_| wr.out.write_all(&t.subsec_micros().to_le_bytes()))
            .and_then(|_| wr.out.write_all(&(kept as u32).to_le_bytes()))
            .and_then(|_| wr.out.write_all(&(frame.len() as u32).to_le_bytes()))
            .and_then(|_| wr.out.write_all(&frame[..kept]));
        if ok.is_err() {
            drop(info);
            drop(w);
            self.stop(Ended::Failed);
            return;
        }
        info.bytes += FRAME_HEADER + kept as u64;
        info.frames += 1;
    }

    /// Ends the record and writes the rest to the file. Only the first reason given is kept.
    pub fn stop(&self, why: Ended) {
        self.on.store(false, Ordering::Relaxed);
        if let Some(mut w) = self.writer.lock().unwrap().take() {
            let _ = w.out.flush();
        }
        let mut info = self.info.lock().unwrap();
        info.ended.get_or_insert(why);
    }

    /// Returns the record as the screen shows it now.
    pub fn info(&self) -> RecordInfo {
        let i = self.info.lock().unwrap().clone();
        // Without new frames nothing notices that the time is over, so the record ends when it is
        // looked at.
        if i.ended.is_none() {
            let late = self
                .writer
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|w| w.started.elapsed() >= w.limit);
            if late {
                self.stop(Ended::Time);
                return self.info.lock().unwrap().clone();
            }
        }
        i
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("so-pcap-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }

    #[test]
    fn a_record_is_a_pcap_file_wireshark_reads() {
        let p = tmp("ok.pcap");
        let r = Recorder::create(&p).unwrap();
        r.frame(&[0xaa; 60]);
        r.frame(&[0xbb; 1514]);
        r.stop(Ended::Stopped);
        r.frame(&[0xcc; 60]);
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&p).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let b = std::fs::read(&p).unwrap();
        assert_eq!(&b[..4], &0xa1b2_c3d4u32.to_le_bytes(), "pcap magic");
        assert_eq!(u16::from_le_bytes([b[4], b[5]]), 2);
        assert_eq!(
            u32::from_le_bytes([b[20], b[21], b[22], b[23]]),
            1,
            "Ethernet"
        );
        // The first frame: its header, then 60 bytes of 0xaa.
        assert_eq!(u32::from_le_bytes([b[32], b[33], b[34], b[35]]), 60);
        assert_eq!(u32::from_le_bytes([b[36], b[37], b[38], b[39]]), 60);
        assert!(b[40..100].iter().all(|x| *x == 0xaa));
        assert_eq!(b.len(), 24 + 16 + 60 + 16 + 1514, "nothing after the stop");
        let i = r.info();
        assert_eq!(
            (i.frames, i.bytes, i.ended),
            (2, b.len() as u64, Some(Ended::Stopped))
        );
        assert!(Recorder::create(&p).is_err(), "never over an existing file");
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn a_record_stops_itself_at_its_limits() {
        let p = tmp("full.pcap");
        let r = Recorder::with_limits(&p, 24 + 2 * (16 + 100), Duration::from_secs(60)).unwrap();
        for _ in 0..5 {
            r.frame(&[1; 100]);
        }
        let i = r.info();
        assert_eq!((i.frames, i.ended), (2, Some(Ended::Full)));
        assert!(!r.on());
        let _ = std::fs::remove_file(&p);
        let p = tmp("time.pcap");
        let r = Recorder::with_limits(&p, MAX_BYTES, Duration::from_millis(20)).unwrap();
        r.frame(&[1; 10]);
        std::thread::sleep(Duration::from_millis(30));
        assert_eq!(
            r.info().ended,
            Some(Ended::Time),
            "ends when looked at, too"
        );
        let _ = std::fs::remove_file(&p);
    }
}
