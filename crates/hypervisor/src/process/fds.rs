// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Sends and receives file descriptors over a Unix socket (`SCM_RIGHTS`).
//!
//! What a VM process sends is not trusted: a message must carry exactly one descriptor, and one
//! that should be a guest channel must be a socket. Every descriptor that arrives is marked
//! close-on-exec, so that no other process inherits it.
//!
//! Where it fits:
//! - `mod.rs` and `serve.rs` use it for the control socket between the engine and a VM process.
//!   `crates/sound-macos` sends its player's link with [`send_fd`].

use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;

/// Marks `fd` close-on-exec. macOS has no flag that does so when `shm_open` or `recvmsg` makes one.
pub(super) fn set_cloexec(fd: RawFd) -> std::io::Result<()> {
    // SAFETY: `fcntl` takes only numbers; a closed fd gives an error, not undefined behaviour.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) } < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Returns what the system knows about `fd`, such as its kind and size.
pub(super) fn fd_stat(fd: &impl AsRawFd) -> std::io::Result<libc::stat> {
    // SAFETY: `stat` is plain numbers, for which all zeros is a valid value.
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: `st` is a whole `stat` to write to.
    if unsafe { libc::fstat(fd.as_raw_fd(), &mut st) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(st)
}

/// Sends one file descriptor with a one-byte message (`SCM_RIGHTS`).
pub fn send_fd(sock: &UnixStream, fd: RawFd) -> std::io::Result<()> {
    // SAFETY: the message points at `byte`, `iov` and `cbuf`, which outlive the call. `cbuf` has
    // `CMSG_SPACE` of one fd, so `CMSG_FIRSTHDR` is not null and the header and the fd fit in it.
    unsafe {
        let mut byte = [0u8; 1];
        let mut iov = libc::iovec {
            iov_base: byte.as_mut_ptr() as *mut _,
            iov_len: 1,
        };
        let space = libc::CMSG_SPACE(std::mem::size_of::<RawFd>() as u32) as usize;
        let mut cbuf = vec![0u8; space];
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = cbuf.as_mut_ptr() as *mut _;
        msg.msg_controllen = space as _;
        let cmsg = libc::CMSG_FIRSTHDR(&msg);
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<RawFd>() as u32) as _;
        std::ptr::write_unaligned(libc::CMSG_DATA(cmsg) as *mut RawFd, fd);
        if libc::sendmsg(sock.as_raw_fd(), &msg, 0) < 0 {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Sends a socket and closes this process's copy, but only once the other side has received it with
/// [`take_over`].
///
/// macOS empties a socket whose last open copy is the one being sent. Without the wait, about 1
/// start in 20 lost the agent's first message or the Space's network link.
pub(super) fn hand_over(sock: &UnixStream, fd: OwnedFd) -> std::io::Result<()> {
    send_fd(sock, fd.as_raw_fd())?;
    let mut taken = [0u8; 1];
    let mut from = sock;
    from.read_exact(&mut taken)
}

/// Receives a socket sent with [`hand_over`], and tells the sender that it has arrived.
pub(super) fn take_over(sock: &UnixStream) -> std::io::Result<OwnedFd> {
    let fd = recv_socket(sock)?;
    let mut to = sock;
    to.write_all(&[0])?;
    Ok(fd)
}

/// Room for more descriptors than one message can carry. macOS gives this process every descriptor
/// that was sent, and if some do not fit it only says that there were more, so those would stay
/// open unseen.
const MOST_FDS: usize = 1024;

/// Receives one descriptor sent with [`send_fd`]. A message with none or with several is refused,
/// and every descriptor it carried is closed.
pub fn recv_fd(sock: &UnixStream) -> std::io::Result<OwnedFd> {
    let mut got: Vec<OwnedFd> = Vec::new();
    // SAFETY: the message points at `byte`, `iov` and `cbuf`, which outlive the call. `cbuf` is
    // made of `u64`s, so a header in it is aligned. A header is read only where `CMSG_FIRSTHDR` and
    // `CMSG_NXTHDR` say there is one, and only as many fds as its length holds. The kernel made
    // each fd for this process, and nothing else owns it.
    let cut = unsafe {
        let mut byte = [0u8; 1];
        let mut iov = libc::iovec {
            iov_base: byte.as_mut_ptr() as *mut _,
            iov_len: 1,
        };
        let fd = std::mem::size_of::<RawFd>();
        let space = libc::CMSG_SPACE((MOST_FDS * fd) as u32) as usize;
        let mut cbuf = vec![0u64; space.div_ceil(8)];
        let mut msg: libc::msghdr = std::mem::zeroed();
        msg.msg_iov = &mut iov;
        msg.msg_iovlen = 1;
        msg.msg_control = cbuf.as_mut_ptr() as *mut _;
        msg.msg_controllen = space as _;
        match libc::recvmsg(sock.as_raw_fd(), &mut msg, 0) {
            0 => return Err(std::io::ErrorKind::UnexpectedEof.into()),
            n if n < 0 => return Err(std::io::Error::last_os_error()),
            _ => {}
        }
        // Take every descriptor the message carried, so that each is closed if the message is
        // refused.
        let mut cmsg = libc::CMSG_FIRSTHDR(&msg);
        while !cmsg.is_null() {
            if (*cmsg).cmsg_level == libc::SOL_SOCKET && (*cmsg).cmsg_type == libc::SCM_RIGHTS {
                let bytes = ((*cmsg).cmsg_len as usize).saturating_sub(libc::CMSG_LEN(0) as usize);
                let first = libc::CMSG_DATA(cmsg) as *const RawFd;
                for i in 0..bytes / fd {
                    got.push(OwnedFd::from_raw_fd(std::ptr::read_unaligned(first.add(i))));
                }
            }
            cmsg = libc::CMSG_NXTHDR(&msg, cmsg);
        }
        msg.msg_flags & libc::MSG_CTRUNC != 0
    };
    for fd in &got {
        set_cloexec(fd.as_raw_fd())?;
    }
    match (got.pop(), got.is_empty(), cut) {
        (Some(fd), true, false) => Ok(fd),
        (None, _, false) => Err(std::io::Error::other("no fd in the message")),
        _ => Err(std::io::Error::other("more than one fd in the message")),
    }
}

/// Receives a guest channel (the host's end of a vsock connection) from the VMM. It must be a
/// socket: a VMM that sends anything else (a file, a pipe, a device) is refused.
pub(super) fn recv_socket(sock: &UnixStream) -> std::io::Result<OwnedFd> {
    let fd = recv_fd(sock)?;
    if fd_stat(&fd)?.st_mode & libc::S_IFMT != libc::S_IFSOCK {
        return Err(std::io::Error::other(
            "the VMM passed something that is not a socket",
        ));
    }
    Ok(fd)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    #[test]
    fn an_other_side_that_has_gone_is_said_to_have() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        drop(theirs);
        let e = recv_fd(&ours).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::UnexpectedEof);
    }

    /// Hands over many sockets, and counts those that arrived without what had been written to
    /// them.
    fn lost(give: fn(&UnixStream, OwnedFd), take: fn(&UnixStream) -> OwnedFd) -> usize {
        let done = Arc::new(AtomicBool::new(false));
        // Meanwhile, sockets that carry other sockets are made and closed, as when several Spaces
        // start.
        let others: Vec<_> = (0..3)
            .map(|_| {
                let done = done.clone();
                std::thread::spawn(move || {
                    while !done.load(Ordering::SeqCst) {
                        let (a, b) = UnixStream::pair().unwrap();
                        let (c, _d) = UnixStream::pair().unwrap();
                        send_fd(&a, c.as_raw_fd()).unwrap();
                        drop((a, b));
                    }
                })
            })
            .collect();
        let (ours, theirs) = UnixStream::pair().unwrap();
        let giver = std::thread::spawn(move || {
            for _ in 0..HANDED {
                let (near, far) = UnixStream::pair().unwrap();
                (&far).write_all(b"hello").unwrap();
                give(&theirs, near.into());
                // The guest's end stays open, so only a socket that was lost reads as closed or
                // empty.
                let mut end = [0u8; 1];
                // This fails if the other end has gone already, and then the read below returns at
                // once.
                let _ = far.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = (&far).read(&mut end);
            }
        });
        let mut lost = 0;
        for _ in 0..HANDED {
            let got = UnixStream::from(take(&ours));
            got.set_read_timeout(Some(Duration::from_millis(500)))
                .unwrap();
            let mut said = [0u8; 5];
            let whole = (&got).read_exact(&mut said).is_ok() && &said == b"hello";
            lost += usize::from(!whole);
        }
        giver.join().unwrap();
        done.store(true, Ordering::SeqCst);
        others.into_iter().for_each(|t| t.join().unwrap());
        lost
    }
    /// How many sockets [`lost`] hands over: enough to meet a fault that is seen once in twenty
    /// times.
    const HANDED: usize = 3000;

    #[test]
    fn a_socket_handed_over_arrives_with_what_was_in_it() {
        let n = lost(|s, fd| hand_over(s, fd).unwrap(), |s| take_over(s).unwrap());
        assert_eq!(n, 0, "of {HANDED}");
    }

    /// Sends `n` copies of `fd` in one message, as only a VMM that an attacker has taken over
    /// would.
    fn send_many(sock: &UnixStream, fd: RawFd, n: usize) {
        // SAFETY: as in `send_fd`, with room for `n` fds.
        unsafe {
            let mut byte = [0u8; 1];
            let mut iov = libc::iovec {
                iov_base: byte.as_mut_ptr() as *mut _,
                iov_len: 1,
            };
            let bytes = (n * std::mem::size_of::<RawFd>()) as u32;
            let mut cbuf = vec![0u64; (libc::CMSG_SPACE(bytes) as usize).div_ceil(8)];
            let mut msg: libc::msghdr = std::mem::zeroed();
            msg.msg_iov = &mut iov;
            msg.msg_iovlen = 1;
            msg.msg_control = cbuf.as_mut_ptr() as *mut _;
            msg.msg_controllen = libc::CMSG_SPACE(bytes) as _;
            let cmsg = libc::CMSG_FIRSTHDR(&msg);
            (*cmsg).cmsg_level = libc::SOL_SOCKET;
            (*cmsg).cmsg_type = libc::SCM_RIGHTS;
            (*cmsg).cmsg_len = libc::CMSG_LEN(bytes) as _;
            for i in 0..n {
                std::ptr::write_unaligned((libc::CMSG_DATA(cmsg) as *mut RawFd).add(i), fd);
            }
            assert_eq!(libc::sendmsg(sock.as_raw_fd(), &msg, 0), 1);
        }
    }

    #[test]
    fn a_message_with_several_fds_leaves_none_open() {
        for n in [2, 3, 200] {
            let (ours, theirs) = UnixStream::pair().unwrap();
            let (mut near, far) = UnixStream::pair().unwrap();
            near.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            send_many(&theirs, far.as_raw_fd(), n);
            assert!(recv_fd(&ours).is_err(), "{n} are not one");
            // Reading `near` finds the end only once every copy of `far` is closed.
            drop(far);
            assert_eq!(near.read(&mut [0u8; 1]).unwrap(), 0, "one of {n} is open");
        }
    }

    #[test]
    fn a_guest_channel_must_be_a_socket() {
        // A VMM that sends a file in place of a guest channel is refused.
        let (ours, theirs) = UnixStream::pair().unwrap();
        let file = std::fs::File::open("/dev/null").unwrap();
        send_fd(&theirs, file.as_raw_fd()).unwrap();
        assert!(recv_socket(&ours).is_err());
        let (a, _b) = UnixStream::pair().unwrap();
        send_fd(&theirs, a.as_raw_fd()).unwrap();
        assert!(recv_socket(&ours).is_ok());
    }
}
