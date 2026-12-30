// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes a guest's connection again from the Mac, and limits how many there are in the whole
//! process.
//!
//! A connection can take seconds to open. If the broker that wants it is dropped meanwhile, because
//! the Space was switched to Tor, the connection must be given up: otherwise the site would still
//! see the Mac's own address.
//!
//! Where it fits:
//! - `broker/flows.rs` calls a [`Connector`] on a thread of its own for each connection. `names.rs`
//!   has the one that goes through Tor.

use crate::MAX_FLOWS_TOTAL;
use std::net::{SocketAddr, SocketAddrV4, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

/// How many connections are open in all brokers of this process.
static FLOWS_TOTAL: AtomicUsize = AtomicUsize::new(0);

/// One of the process's [`MAX_FLOWS_TOTAL`] connections. Dropping it gives the place back.
pub(crate) struct FlowSlot;

impl FlowSlot {
    /// Takes a place, or returns `None` if all are taken.
    #[expect(
        deprecated,
        reason = "its replacement is newer than the oldest Rust built with"
    )]
    pub(crate) fn take() -> Option<Self> {
        FLOWS_TOTAL
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                (n < MAX_FLOWS_TOTAL).then_some(n + 1)
            })
            .ok()
            .map(|_| FlowSlot)
    }
}

impl Drop for FlowSlot {
    fn drop(&mut self) {
        FLOWS_TOTAL.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Makes the outgoing connection for a connection of the guest.
pub trait Connector: Send {
    /// Connects to `dst`, and waits until that succeeds or fails.
    fn connect(&self, dst: SocketAddrV4) -> std::io::Result<TcpStream>;

    /// Connects like [`Connector::connect`], but gives up soon after `wanted` turns false, because
    /// the broker that asked is gone. The default implementation can't give up.
    fn connect_while(&self, dst: SocketAddrV4, wanted: &AtomicBool) -> std::io::Result<TcpStream> {
        let _ = wanted;
        self.connect(dst)
    }
}

/// Connects straight from this computer.
pub struct DirectConnector;

/// How long a connection from the Mac may take to open.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

impl Connector for DirectConnector {
    fn connect(&self, dst: SocketAddrV4) -> std::io::Result<TcpStream> {
        TcpStream::connect_timeout(&SocketAddr::V4(dst), CONNECT_TIMEOUT)
    }

    fn connect_while(&self, dst: SocketAddrV4, wanted: &AtomicBool) -> std::io::Result<TcpStream> {
        connect_nonblocking(dst, wanted, CONNECT_TIMEOUT)
    }
}

/// Opens a TCP connection, and checks every 100 ms whether it is still wanted. If not, it closes
/// the socket, so the handshake never completes from the Mac.
fn connect_nonblocking(
    dst: SocketAddrV4,
    wanted: &AtomicBool,
    timeout: Duration,
) -> std::io::Result<TcpStream> {
    use std::os::fd::{FromRawFd, OwnedFd};
    let last = std::io::Error::last_os_error;
    // SAFETY: `socket` takes only numbers.
    let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0) };
    if fd < 0 {
        return Err(last());
    }
    // SAFETY: `fd` was just made, and nothing else owns it.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let raw = std::os::fd::AsRawFd::as_raw_fd(&fd);
    // SAFETY: `raw` is an open fd, and the other arguments are numbers.
    unsafe {
        let fl = libc::fcntl(raw, libc::F_GETFL);
        if fl < 0 || libc::fcntl(raw, libc::F_SETFL, fl | libc::O_NONBLOCK) < 0 {
            return Err(last());
        }
        libc::fcntl(raw, libc::F_SETFD, libc::FD_CLOEXEC);
    }
    // SAFETY: `sockaddr_in` is plain numbers, for which all zeros is a valid value.
    let mut sa: libc::sockaddr_in = unsafe { std::mem::zeroed() };
    sa.sin_family = libc::AF_INET as _;
    sa.sin_port = dst.port().to_be();
    sa.sin_addr.s_addr = u32::from(*dst.ip()).to_be();
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        sa.sin_len = std::mem::size_of::<libc::sockaddr_in>() as u8;
    }
    // SAFETY: `raw` is an open fd, and `sa` is an IPv4 address passed with its own length.
    let rc = unsafe {
        libc::connect(
            raw,
            &sa as *const libc::sockaddr_in as *const libc::sockaddr,
            std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
        )
    };
    if rc != 0 {
        let e = last();
        if e.raw_os_error() != Some(libc::EINPROGRESS) {
            return Err(e);
        }
        // The connection is being made. Wait until the socket can be written to.
        let until = std::time::Instant::now() + timeout;
        loop {
            if !wanted.load(Ordering::SeqCst) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Interrupted,
                    "no longer wanted",
                ));
            }
            if std::time::Instant::now() >= until {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            let mut p = libc::pollfd {
                fd: raw,
                events: libc::POLLOUT,
                revents: 0,
            };
            // SAFETY: `p` is one `pollfd`, which is the count given.
            let n = unsafe { libc::poll(&mut p, 1, 100) };
            if n < 0 {
                let e = last();
                if e.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(e);
            }
            if n > 0 {
                break;
            }
        }
        // The attempt is over: ask the socket whether it succeeded.
        let mut err: libc::c_int = 0;
        let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
        // SAFETY: `raw` is an open fd, and `err` is an `int` to write to, passed with its length.
        if unsafe {
            libc::getsockopt(
                raw,
                libc::SOL_SOCKET,
                libc::SO_ERROR,
                &mut err as *mut _ as *mut libc::c_void,
                &mut len,
            )
        } != 0
        {
            return Err(last());
        }
        if err != 0 {
            return Err(std::io::Error::from_raw_os_error(err));
        }
    }
    if !wanted.load(Ordering::SeqCst) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Interrupted,
            "no longer wanted",
        ));
    }
    let s = TcpStream::from(fd);
    s.set_nonblocking(false)?;
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connect_no_longer_wanted_gives_up() {
        // When a Space is switched to Tor, the connections its old broker is still making must not
        // complete.
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(dst) = l.local_addr().unwrap() else {
            unreachable!()
        };
        let wanted = AtomicBool::new(true);
        let s = DirectConnector.connect_while(dst, &wanted).unwrap();
        assert_eq!(s.peer_addr().unwrap(), SocketAddr::V4(dst));
        wanted.store(false, Ordering::SeqCst);
        let e = DirectConnector.connect_while(dst, &wanted).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::Interrupted);
    }
}
