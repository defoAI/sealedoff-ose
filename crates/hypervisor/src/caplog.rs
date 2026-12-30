// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps a guest's console log to a limited size.
//!
//! A guest may write as much as it likes to its console, and the Mac keeps only the newest part.
//!
//! How it works:
//! 1. [`pipe_into`] makes a pipe. The VM writes its console into one end.
//! 2. A thread reads the other end and writes to a [`CappedLog`].
//! 3. When the file would grow past its cap, it is emptied and begins again with a note that says
//!    so.
//!
//! Where it fits:
//! - `crates/hv-apple` gives the pipe to every VM as its console.
//! - `crates/devlog` follows the log files in a development build.

use std::fs::File;
use std::io::{self, Read, Write};

/// The size a console log may grow to on the Mac.
pub const CONSOLE_CAP: u64 = 1 << 20;

/// The first line of a log that was started over.
const NOTE: &[u8] = b"[SealedOff: earlier console output dropped; the log keeps the newest part]\n";

/// A log file that never passes `cap` bytes.
pub struct CappedLog {
    file: File,
    /// The size of the file.
    written: u64,
    cap: u64,
}

impl CappedLog {
    /// Takes over `file`, which must be open for appending. A file that is already over the cap is
    /// started over.
    pub fn new(file: File, cap: u64) -> io::Result<Self> {
        let written = file.metadata()?.len();
        let mut log = Self { file, written, cap };
        if log.written > cap {
            log.start_over()?;
        }
        Ok(log)
    }

    /// Empties the file and writes the note at its beginning.
    fn start_over(&mut self) -> io::Result<()> {
        self.file.set_len(0)?;
        self.file.write_all(NOTE)?;
        self.written = NOTE.len() as u64;
        Ok(())
    }
}

impl Write for CappedLog {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let room = self.cap.saturating_sub(NOTE.len() as u64);
        // More than fits in an empty file: only the newest part is kept.
        let keep = if buf.len() as u64 > room {
            &buf[buf.len() - room as usize..]
        } else {
            buf
        };
        if self.written + keep.len() as u64 > self.cap {
            self.start_over()?;
        }
        self.file.write_all(keep)?;
        self.written += keep.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Makes a pipe and copies what is written into it to `log`, which never grows past `cap`. Give the
/// returned end to the VM as its console. The copying ends when every copy of that end is closed.
pub fn pipe_into(log: File, cap: u64) -> io::Result<File> {
    use std::os::fd::FromRawFd;
    let mut fds = [0i32; 2];
    // SAFETY: `fds` has room for the two fds `pipe` writes.
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    for fd in fds {
        // No process that this one starts inherits them.
        // SAFETY: an open fd and numbers.
        unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) };
    }
    // SAFETY: both fds were just made, and nothing else owns them.
    let (mut read, write) = unsafe { (File::from_raw_fd(fds[0]), File::from_raw_fd(fds[1])) };
    let mut log = CappedLog::new(log, cap)?;
    std::thread::Builder::new()
        .name("so-console".into())
        .spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            while let Ok(n) = read.read(&mut buf) {
                if n == 0 {
                    return;
                }
                // What cannot be written (a full disk) is dropped and reading goes on: a pipe that
                // nobody reads would hold up the VM that writes into it.
                let _ = log.write_all(&buf[..n]);
            }
        })?;
    Ok(write)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn open(p: &std::path::Path) -> File {
        std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
            .unwrap()
    }

    #[test]
    fn a_flood_keeps_the_log_under_its_cap_and_the_newest_lines() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("console.log");
        let mut log = CappedLog::new(open(&p), 4096).unwrap();
        for i in 0..10_000 {
            writeln!(log, "line {i}").unwrap();
            assert!(std::fs::metadata(&p).unwrap().len() <= 4096);
        }
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.starts_with("[SealedOff: earlier console output dropped"));
        assert!(text.ends_with("line 9999\n"));
        // Of one write that is bigger than the cap, only the end is kept.
        log.write_all(&vec![b'x'; 10_000]).unwrap();
        assert!(std::fs::metadata(&p).unwrap().len() <= 4096);
    }

    #[test]
    fn a_log_already_too_big_starts_over() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("console.log");
        std::fs::write(&p, vec![b'y'; 9000]).unwrap();
        let _log = CappedLog::new(open(&p), 4096).unwrap();
        assert!(std::fs::metadata(&p).unwrap().len() < 4096);
    }

    /// Whatever happens to the log, the VM's side of the pipe is read to the end: when it is kept
    /// nowhere (as a release does with the console), and when the file cannot be written to.
    #[test]
    fn a_console_is_read_also_when_nothing_of_it_can_be_kept() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("console.log");
        std::fs::write(&p, b"").unwrap();
        for log in [open("/dev/null".as_ref()), File::open(&p).unwrap()] {
            let mut w = pipe_into(log, 4096).unwrap();
            for _ in 0..200 {
                w.write_all(&[b'x'; 8192]).unwrap();
            }
        }
    }

    #[test]
    fn the_pipe_carries_into_the_capped_log() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("console.log");
        let mut w = pipe_into(open(&p), 4096).unwrap();
        for _ in 0..1000 {
            w.write_all(b"0123456789abcdef\n").unwrap();
        }
        // Only the last line proves that everything was copied: each earlier one looks the same,
        // and the log may be starting over just then.
        w.write_all(b"the end\n").unwrap();
        drop(w);
        for _ in 0..500 {
            if std::fs::read_to_string(&p)
                .unwrap_or_default()
                .ends_with("the end\n")
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let len = std::fs::metadata(&p).unwrap().len();
        assert!(len > 0 && len <= 4096, "{len}");
    }
}
