// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Sends a datagram with a descriptor, and receives one with whatever came with it.
//!
//! The system puts every descriptor of a message into the receiver's table before the receiver sees
//! the message. So all of them are taken here and closed unless they are wanted: one that is
//! overlooked would stay open for good, and enough of them would leave the engine none for its
//! disks.
//!
//! Where it fits: `keeper.rs` and `serve.rs` are the two ends.

use std::io;
use std::os::fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixDatagram;
use std::time::{Duration, Instant};

/// Room for the descriptors of one message, in eight bytes each. macOS and Linux carry fewer in one.
const ROOM: usize = 1024;

/// How long a message may wait for the other side to read.
const PATIENCE: Duration = Duration::from_secs(2);

/// Sends `bytes`, with `fd` if there is one. Fails if the other side doesn't read for two seconds.
pub fn send(to: &UnixDatagram, bytes: &[u8], fd: Option<BorrowedFd<'_>>) -> io::Result<()> {
    let mut iov = libc::iovec {
        iov_base: bytes.as_ptr() as *mut _,
        iov_len: bytes.len(),
    };
    let mut control = [0u64; 4];
    // SAFETY: `msghdr` is plain numbers and pointers, for which all zeros is a valid value.
    let mut m: libc::msghdr = unsafe { std::mem::zeroed() };
    m.msg_iov = &mut iov;
    m.msg_iovlen = 1;
    if let Some(fd) = fd {
        // SAFETY: `control` has room for a header and one descriptor (32 bytes, 24 at most are
        // used), is aligned for it, and outlives the call below.
        unsafe {
            m.msg_control = control.as_mut_ptr().cast();
            m.msg_controllen = libc::CMSG_SPACE(4) as _;
            let c = libc::CMSG_FIRSTHDR(&m);
            (*c).cmsg_level = libc::SOL_SOCKET;
            (*c).cmsg_type = libc::SCM_RIGHTS;
            (*c).cmsg_len = libc::CMSG_LEN(4) as _;
            std::ptr::write_unaligned(libc::CMSG_DATA(c).cast::<i32>(), fd.as_raw_fd());
        }
    }
    let until = Instant::now() + PATIENCE;
    loop {
        // SAFETY: `m` points to `iov` and `control`, which live until the end of this function.
        if unsafe { libc::sendmsg(to.as_raw_fd(), &m, libc::MSG_DONTWAIT) } >= 0 {
            return Ok(());
        }
        let e = io::Error::last_os_error();
        match e.raw_os_error() {
            // The other side's buffer is full. macOS has no way to wait for room in it.
            Some(libc::ENOBUFS | libc::EAGAIN) if Instant::now() < until => {
                std::thread::sleep(Duration::from_micros(500));
            }
            Some(libc::EINTR) => {}
            _ => return Err(e),
        }
    }
}

/// Waits for a datagram and reads it into `into`. Returns its length and every descriptor that came
/// with it.
pub fn receive(from: &UnixDatagram, into: &mut [u8]) -> io::Result<(usize, Vec<OwnedFd>)> {
    let mut iov = libc::iovec {
        iov_base: into.as_mut_ptr().cast(),
        iov_len: into.len(),
    };
    let mut control = [0u64; ROOM];
    // SAFETY: as in `send`.
    let mut m: libc::msghdr = unsafe { std::mem::zeroed() };
    m.msg_iov = &mut iov;
    m.msg_iovlen = 1;
    m.msg_control = control.as_mut_ptr().cast();
    m.msg_controllen = std::mem::size_of_val(&control) as _;
    let n = loop {
        // SAFETY: `m` points to `into` and `control`, each with its own length.
        let n = unsafe { libc::recvmsg(from.as_raw_fd(), &mut m, 0) };
        if n >= 0 {
            break n as usize;
        }
        let e = io::Error::last_os_error();
        if e.kind() != io::ErrorKind::Interrupted {
            return Err(e);
        }
    };
    let mut fds = Vec::new();
    // SAFETY: the system filled `control` and set its length, and the macros stay within it. Each
    // number in a message of rights is a descriptor that is ours from now on, and is taken once.
    unsafe {
        let mut c = libc::CMSG_FIRSTHDR(&m);
        while !c.is_null() {
            if (*c).cmsg_level == libc::SOL_SOCKET && (*c).cmsg_type == libc::SCM_RIGHTS {
                let bytes = (*c).cmsg_len as usize - libc::CMSG_LEN(0) as usize;
                for i in 0..bytes / 4 {
                    let fd = std::ptr::read_unaligned(libc::CMSG_DATA(c).cast::<i32>().add(i));
                    fds.push(OwnedFd::from_raw_fd(fd));
                }
            }
            c = libc::CMSG_NXTHDR(&m, c);
        }
    }
    if m.msg_flags & libc::MSG_CTRUNC != 0 {
        // More came than there is room for. What didn't fit can't be closed, so nothing more is read.
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok((n, fds))
}
