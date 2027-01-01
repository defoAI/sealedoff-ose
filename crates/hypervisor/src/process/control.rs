// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The control protocol between the engine and a VM process: its requests, its answers, and how a
//! line is read and written.
//!
//! A request is one line of JSON, and so is each answer. A file descriptor that belongs to an
//! answer follows it on the same socket.
//!
//! The engine does not trust a VM process. So a line has a greatest length, and a whole line must
//! arrive within one deadline.
//!
//! Where it fits:
//! - `mod.rs` sends the requests, and `serve.rs` answers them in the VM process.
//! - File descriptors are sent and received by `fds.rs`.

use crate::{Device, InstallProgress, MacIdentity, VmSpec, VmState, WindowLook};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;

/// A request from the engine to a VM process.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Request {
    /// Make the VM. If the spec has a shared-memory device, the VMM first answers `need_fd`, and
    /// the engine then sends the file descriptor of that memory.
    Create {
        spec: VmSpec,
    },
    Start,
    Stop,
    Pause,
    Resume,
    State,
    Connect {
        port: u32,
    },
    /// Give the engine its end of the network device. If there is one, its file descriptor follows.
    TakeNetworkLink,
    /// Give the engine a link of the sound card. If there is one, its file descriptor follows.
    SoundLink {
        which: crate::SoundLink,
    },
    /// A Mac guest's identity.
    MacIdentity,
    /// How far a Mac guest's install has got.
    InstallProgress,
    /// Ask the guest to shut down by itself.
    RequestStop,
    /// Show a Mac guest's window, framed and tagged as `look` says.
    Show {
        look: WindowLook,
    },
    /// Take the device that the user handed over. `token` is the platform's token, as hex.
    TakeDevice {
        token: String,
    },
    /// Take the device out of the VM again.
    LetGo,
    /// Whether the VM still has its device.
    HoldsDevice,
    /// Return the VM's identity.
    Machine,
    /// Save the VM's memory to this file.
    Save {
        file: std::path::PathBuf,
    },
    /// Restore the VM's memory from this file.
    Restore {
        file: std::path::PathBuf,
    },
}

/// The longest device token, in bytes, that either side accepts. A real one is a few hundred bytes.
/// As hex, a token of this length still fits in one control line.
pub const MAX_TOKEN: usize = 16 * 1024;

/// Encodes bytes as lower-case hex.
pub(super) fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Decodes hex. Returns `None` for anything that is not hex, or is longer than a device token may
/// be.
pub(super) fn from_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || s.len() > 2 * MAX_TOKEN || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

/// An answer from a VM process. Only the fields that the request asks about are set.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Reply {
    /// Whether the request was carried out; if not, `error` says why.
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<VmState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// A file descriptor follows this reply (SCM_RIGHTS).
    #[serde(default)]
    pub fd: bool,
    /// The VMM waits for a file descriptor from the engine.
    #[serde(default)]
    pub need_fd: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity: Option<MacIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<InstallProgress>,
    /// The answer to [`Request::HoldsDevice`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holds: Option<bool>,
    /// The answer to [`Request::Machine`], as hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
}

impl Reply {
    /// Makes the answer that a request was carried out.
    pub(super) fn ok() -> Self {
        Reply {
            ok: true,
            ..Default::default()
        }
    }
    /// Makes the answer that a request failed, with the reason.
    pub(super) fn err(e: impl std::fmt::Display) -> Self {
        Reply {
            ok: false,
            error: Some(e.to_string()),
            ..Default::default()
        }
    }
}

/// How long to wait for a VM's memory to be saved or restored. It can be gigabytes, on a slow disk.
/// A *Stop* does not wait for it, because it ends the VM's process.
pub(super) const MEMORY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// The longest line either side accepts on the control channel.
pub(super) const MAX_LINE: usize = 64 * 1024;

/// Returns the size of the display's shared memory, if the spec asks for that device.
pub(super) fn shared_memory_bytes(spec: &VmSpec) -> Option<u64> {
    spec.devices.iter().find_map(|d| match d {
        Device::SharedMemory { bytes } => Some(*bytes),
        _ => None,
    })
}

/// Reads one line, a byte at a time so that nothing after the newline is consumed. The socket's
/// read timeout is the time allowed for the whole line, and each read gets only what is left of it,
/// so a VMM that sends its bytes slowly can't hold up the engine.
pub(super) fn read_line(sock: &UnixStream) -> std::io::Result<Option<String>> {
    let budget = sock.read_timeout()?;
    let deadline = budget.map(|b| std::time::Instant::now() + b);
    let out = read_line_until(sock, deadline);
    // The reads shortened the socket's timeout: put it back for the next request.
    let _ = sock.set_read_timeout(budget);
    out
}

/// Reads one line, which must be complete before `deadline`. Returns `None` when the other side has
/// closed the socket.
pub(super) fn read_line_until(
    sock: &UnixStream,
    deadline: Option<std::time::Instant>,
) -> std::io::Result<Option<String>> {
    let mut line = Vec::new();
    let mut b = [0u8; 1];
    loop {
        // Allow this read only the time that is left for the whole line.
        if let Some(d) = deadline {
            let left = d.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "no whole answer in time",
                ));
            }
            sock.set_read_timeout(Some(left))?;
        }
        match (&*sock).read(&mut b)? {
            0 if line.is_empty() => return Ok(None),
            0 => return Ok(Some(String::from_utf8_lossy(&line).into_owned())),
            _ if b[0] == b'\n' => return Ok(Some(String::from_utf8_lossy(&line).into_owned())),
            _ if line.len() >= MAX_LINE => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "a control line too long",
                ))
            }
            _ => line.push(b[0]),
        }
    }
}

/// Writes `v` as one line of JSON.
pub(super) fn write_line<T: Serialize>(sock: &UnixStream, v: &T) -> std::io::Result<()> {
    let mut out = serde_json::to_vec(v)?;
    out.push(b'\n');
    (&*sock).write_all(&out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn a_vmm_trickling_its_answer_runs_out_of_time_for_the_whole_line() {
        // One byte every 100 ms: no single read would reach its own timeout.
        let (ours, theirs) = UnixStream::pair().unwrap();
        std::thread::spawn(move || loop {
            if (&theirs).write_all(b"x").is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        });
        ours.set_read_timeout(Some(Duration::from_millis(500)))
            .unwrap();
        let t0 = Instant::now();
        let e = read_line(&ours).unwrap_err();
        // On macOS a socket read that times out gives `WouldBlock`; `read_reply` treats both kinds
        // as no answer.
        assert!(
            matches!(
                e.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ),
            "{e:?}"
        );
        assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
        assert_eq!(
            ours.read_timeout().unwrap(),
            Some(Duration::from_millis(500)),
            "the socket's own budget is given back"
        );
    }

    #[test]
    fn a_whole_line_in_time_is_read() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        ours.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        (&theirs).write_all(b"{\"ok\":true}\nnext").unwrap();
        assert_eq!(read_line(&ours).unwrap().as_deref(), Some("{\"ok\":true}"));
    }

    #[test]
    fn a_device_token_crosses_as_hex_and_nothing_else_does() {
        let token: Vec<u8> = (0..=255).collect();
        assert_eq!(from_hex(&to_hex(&token)).as_deref(), Some(&token[..]));
        assert_eq!(from_hex("0"), None);
        assert_eq!(from_hex("zz"), None);
        assert_eq!(from_hex("é0"), None);
        assert_eq!(from_hex(&"00".repeat(MAX_TOKEN + 1)), None);
        // The request fits in one line, well within what either side reads.
        let line = serde_json::to_string(&Request::TakeDevice {
            token: to_hex(&vec![0xab; MAX_TOKEN]),
        })
        .unwrap();
        assert!(line.len() < MAX_LINE);
    }
}
