// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Sends open files over the socket, and takes them from it.
//!
//! The kernel hands an open file from one program to another. The program that gets it can use that
//! file and no other, whatever a path might have led to.
//!
//! Files travel in groups. Each group comes with one byte, because the kernel attaches them to
//! ordinary data.
//!
//! Where it fits:
//! - They follow a `Files` message (`lib.rs`), which says how many there are.

use std::io;
use std::mem::{size_of, zeroed};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;

/// The files in one group. The kernel takes at most 512 at a time.
const GROUP: usize = 64;
/// The room for what the kernel attaches to a group, in units that are aligned as it needs.
const ROOM: usize = (GROUP * size_of::<RawFd>() + 64) / size_of::<u64>();

/// Sends `files` over `to`.
pub fn send(to: &UnixStream, files: &[OwnedFd]) -> io::Result<()> {
    for group in files.chunks(GROUP) {
        let fds: Vec<RawFd> = group.iter().map(|f| f.as_raw_fd()).collect();
        let size = std::mem::size_of_val(fds.as_slice());
        let mut byte = [0u8];
        let mut room = [0u64; ROOM];
        let mut part = libc::iovec {
            iov_base: byte.as_mut_ptr().cast(),
            iov_len: 1,
        };
        // SAFETY: a `msghdr` is made of numbers and pointers that may be null. The pointers set here
        // are to locals that outlive the call. `room` is aligned for a `cmsghdr` and larger than
        // `CMSG_SPACE` of a whole group, so the header and the numbers copied behind it fit.
        let sent = unsafe {
            let mut m: libc::msghdr = zeroed();
            m.msg_iov = &mut part;
            m.msg_iovlen = 1;
            m.msg_control = room.as_mut_ptr().cast();
            m.msg_controllen = libc::CMSG_SPACE(size as u32);
            let c = libc::CMSG_FIRSTHDR(&m);
            (*c).cmsg_level = libc::SOL_SOCKET;
            (*c).cmsg_type = libc::SCM_RIGHTS;
            (*c).cmsg_len = libc::CMSG_LEN(size as u32);
            std::ptr::copy_nonoverlapping(fds.as_ptr().cast::<u8>(), libc::CMSG_DATA(c), size);
            libc::sendmsg(to.as_raw_fd(), &m, 0)
        };
        if sent != 1 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Takes `many` files from `from`. Fails if another number comes. What did come is closed then.
pub fn receive(from: &UnixStream, many: usize) -> io::Result<Vec<OwnedFd>> {
    let mut all = Vec::new();
    while all.len() < many {
        let got = group(from)?;
        if got.is_empty() || got.len() > many - all.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "another number of files than was said",
            ));
        }
        all.extend(got);
    }
    Ok(all)
}

/// Takes one group of files.
fn group(from: &UnixStream) -> io::Result<Vec<OwnedFd>> {
    let mut byte = [0u8];
    let mut room = [0u64; ROOM];
    let mut part = libc::iovec {
        iov_base: byte.as_mut_ptr().cast(),
        iov_len: 1,
    };
    // SAFETY: the pointers are to locals that outlive the call, with the lengths they have. The
    // kernel writes no more than `room` holds. Every number read behind the header is one that the
    // kernel has just opened for this program, so each is owned here and by nobody else.
    unsafe {
        let mut m: libc::msghdr = zeroed();
        m.msg_iov = &mut part;
        m.msg_iovlen = 1;
        m.msg_control = room.as_mut_ptr().cast();
        m.msg_controllen = std::mem::size_of_val(&room) as u32;
        match libc::recvmsg(from.as_raw_fd(), &mut m, 0) {
            1 => {}
            0 => return Err(io::ErrorKind::UnexpectedEof.into()),
            _ => return Err(io::Error::last_os_error()),
        }
        let c = libc::CMSG_FIRSTHDR(&m);
        if c.is_null() || (*c).cmsg_level != libc::SOL_SOCKET || (*c).cmsg_type != libc::SCM_RIGHTS
        {
            return Ok(Vec::new());
        }
        let n = ((*c).cmsg_len as usize).saturating_sub(libc::CMSG_LEN(0) as usize)
            / size_of::<RawFd>();
        let at = libc::CMSG_DATA(c).cast::<RawFd>();
        Ok((0..n)
            .map(|i| std::ptr::read_unaligned(at.add(i)))
            .filter(|fd| *fd >= 0)
            .map(|fd| {
                libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
                OwnedFd::from_raw_fd(fd)
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::os::unix::fs::MetadataExt;

    fn open(n: usize) -> Vec<OwnedFd> {
        (0..n)
            .map(|_| File::open("/dev/null").unwrap().into())
            .collect()
    }

    /// More than one group crosses, and each file is the one that was sent.
    #[test]
    fn many_files_cross_and_are_the_same_files() {
        let (a, b) = UnixStream::pair().unwrap();
        let here = File::open("/etc/hosts").unwrap();
        let ino = here.metadata().unwrap().ino();
        let mut all = open(GROUP + 5);
        all.push(here.into());
        send(&a, &all).unwrap();
        let mut got = receive(&b, all.len()).unwrap();
        assert_eq!(got.len(), GROUP + 6);
        let last = File::from(got.pop().unwrap());
        assert_eq!(last.metadata().unwrap().ino(), ino);
    }

    #[test]
    fn another_number_of_files_is_refused() {
        let (a, b) = UnixStream::pair().unwrap();
        send(&a, &open(3)).unwrap();
        assert!(receive(&b, 2).is_err(), "more than were said");
        use std::io::Write;
        (&a).write_all(&[0]).unwrap();
        assert!(receive(&b, 1).is_err(), "a byte with no file");
        drop(a);
        assert!(receive(&b, 1).is_err(), "nothing more comes");
    }
}
