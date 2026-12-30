// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The loops that run a broker by itself: on a datagram socket, and on a stream.
//!
//! In each turn a loop applies the changes asked for, takes the guest's frames, runs the broker,
//! sends its frames, and sleeps until a socket is ready or the stack has something to do.
//!
//! Where it fits:
//! - [`Broker::run`] serves the VMs that build templates (`crates/engine/src/templates/reach.rs`).
//!   The agent calls [`Broker::run_framed`] in an appliance.
//! - A Space's link is not served here: the engine has a loop of its own for it
//!   (`crates/engine/src/net.rs`), which can switch between a broker and appliances.

use super::Broker;
use crate::{frames, MAX_FRAMES_PER_PASS};
use std::io::{Read, Write};
use std::time::Duration;

impl Broker {
    /// Serves a VM's network device until the VM goes away. `link` is a datagram socket that
    /// carries one Ethernet frame in each datagram.
    #[cfg(unix)]
    pub fn run(mut self, link: std::os::unix::net::UnixDatagram) {
        use std::os::fd::AsRawFd;
        let _ = link.set_nonblocking(true);
        let mut buf = vec![0u8; 65536];
        let trace = sealedoff_devlog::net_trace();
        let mut traced = std::time::Instant::now();
        loop {
            if trace && traced.elapsed() >= Duration::from_secs(2) {
                traced = std::time::Instant::now();
                eprint!("[broker] {}", self.trace());
            }
            self.apply_switch();
            for _ in 0..MAX_FRAMES_PER_PASS {
                match link.recv(&mut buf) {
                    Ok(0) => return,
                    Ok(n) => {
                        self.stats.frames_in += 1;
                        self.push_frame(buf[..n].to_vec())
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(_) => return,
                }
            }
            self.poll();
            while let Some(f) = self.pop_frame() {
                match link.send(&f) {
                    Ok(_) => self.stats.frames_out += 1,
                    // The buffer is full or the system has none left (ENOBUFS): drop the frame, and
                    // TCP sends it again. Any other error means that the VM has gone.
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            || e.raw_os_error() == Some(libc::ENOBUFS) =>
                    {
                        self.stats.frames_dropped += 1
                    }
                    Err(_) => return,
                }
            }
            let ms = self.poll_delay().as_millis().clamp(1, 1000) as i32;
            let mut fds = vec![libc::pollfd {
                fd: link.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            }];
            fds.extend(self.wait_fds().into_iter().map(|fd| libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            }));
            wait_for(&mut fds, ms);
        }
    }

    /// Serves frames that arrive over a stream (a vsock connection inside an appliance) until it
    /// ends.
    #[cfg(unix)]
    pub fn run_framed<S: Read + Write + std::os::fd::AsRawFd>(
        mut self,
        stream: S,
    ) -> std::io::Result<()> {
        // The same turns as in `run`, with whole frames read from a stream.
        let mut link = frames::FramedLink::new(stream)?;
        loop {
            self.apply_switch();
            match link.recv()? {
                None => return Ok(()),
                Some(frames) => {
                    for f in frames {
                        self.stats.frames_in += 1;
                        self.push_frame(f);
                    }
                }
            }
            self.poll();
            while let Some(f) = self.pop_frame() {
                self.stats.frames_out += 1;
                link.send(&f)?;
            }
            self.stats.frames_dropped = link.dropped;
            let ms = self.poll_delay().as_millis().clamp(1, 1000) as i32;
            let mut fds = vec![libc::pollfd {
                fd: link.fd(),
                events: if link.wants_write() {
                    libc::POLLIN | libc::POLLOUT
                } else {
                    libc::POLLIN
                },
                revents: 0,
            }];
            fds.extend(self.wait_fds().into_iter().map(|fd| libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            }));
            wait_for(&mut fds, ms);
        }
    }
}

/// Waits until one of `fds` is ready, for at most `ms` milliseconds.
///
/// It does not report which one was, or whether any was: the loop then tries all of them without
/// waiting, so an interrupted wait costs only one turn.
#[cfg(unix)]
fn wait_for(fds: &mut [libc::pollfd], ms: i32) {
    // SAFETY: the pointer and the length are those of one live slice.
    unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) };
}
