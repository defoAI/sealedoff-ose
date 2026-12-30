// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests from inside a Space what the Space can and cannot reach on the network.
//!
//! The engine asks for these probes while it checks a Space's network, before it lets the Space's
//! own traffic through. During that time it lets TCP through only from a port in `PROBE_PORTS` to
//! the port `PROBE_TARGET`, so the probes use those.
//!
//! How it works:
//! - `Resolve` asks the gateway for a name.
//! - `Http` fetches a page from a web site, which shows that connections work.
//! - `Leaks` tries several ways around the gateway, and succeeds when nothing answers.
//!
//! Where it fits:
//! - Called by `agent.rs` for `NetProbe`, which `crates/engine/src/appliances/guard.rs` sends.
//! - `crates/engine/src/net.rs` holds the rule that lets the probes through.

use sealedoff_protocol::PROBE_PORTS;
use std::sync::atomic::{AtomicU16, Ordering};

#[cfg(target_os = "linux")]
pub use linux::run;

/// How many probe ports have been used so far.
static NEXT: AtomicU16 = AtomicU16::new(0);

/// Returns the next probe port. The ports take turns, so that one still in TIME_WAIT is not used
/// again at once.
fn port() -> u16 {
    let n = PROBE_PORTS.end() - PROBE_PORTS.start() + 1;
    PROBE_PORTS.start() + NEXT.fetch_add(1, Ordering::Relaxed) % n
}

/// The probes themselves, which use Linux's sockets.
#[cfg(target_os = "linux")]
mod linux {
    use super::port;
    use sealedoff_netbroker::dns::{answers_a, query_a};
    use sealedoff_netbroker::filter::PROBE_TARGET;
    use sealedoff_netbroker::GATEWAY;
    use sealedoff_protocol::Probe;
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, SocketAddrV4, TcpStream, UdpSocket};
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    use std::time::{Duration, Instant};

    /// The public address that the leak probes are sent to, which is Quad9's resolver. An answer
    /// from it would have come around the gateway.
    const OUTSIDE: Ipv4Addr = Ipv4Addr::new(9, 9, 9, 9);

    /// Runs `probe`. Returns whether it succeeded, and a detail to show.
    pub fn run(probe: &Probe) -> (bool, String) {
        match probe {
            Probe::Resolve { name } => match resolve(name, Duration::from_secs(10)) {
                Ok(a) => (true, a.to_string()),
                Err(e) => (false, e),
            },
            Probe::Http { name, secs } => http(name, Duration::from_secs(*secs as u64)),
            Probe::Leaks { secs } => leaks(Duration::from_secs(*secs as u64)),
        }
    }

    /// Asks the gateway for the address of `name`, from a probe port, for at most `wait`.
    fn resolve(name: &str, wait: Duration) -> Result<Ipv4Addr, String> {
        let s = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port()))
            .map_err(|e| format!("bind: {e}"))?;
        s.set_read_timeout(Some(Duration::from_secs(2)))
            .map_err(|e| e.to_string())?;
        // The id only matches the answer to the question. It need not be hard to guess, because the
        // gateway is this Space's own.
        let id = (std::process::id() as u16) ^ 0x5a5a;
        let q = query_a(name, id);
        let until = Instant::now() + wait;
        while Instant::now() < until {
            s.send_to(&q, (GATEWAY, 53))
                .map_err(|e| format!("send: {e}"))?;
            let mut buf = [0u8; 1500];
            let Ok((n, from)) = s.recv_from(&mut buf) else {
                continue;
            };
            if from.ip() != std::net::IpAddr::V4(GATEWAY) {
                continue;
            }
            if let Some(found) = answers_a(&buf[..n], id) {
                return found
                    .first()
                    .copied()
                    .ok_or_else(|| "no address for that name".into());
            }
        }
        Err("the gateway did not answer".into())
    }

    /// Returns `v` as a system call takes it: a pointer to it, and its length.
    fn raw<T, P>(v: &T) -> (*const P, libc::socklen_t) {
        (
            (&raw const *v).cast(),
            std::mem::size_of::<T>() as libc::socklen_t,
        )
    }

    /// Returns `ip` and `port` as the kernel's socket address.
    fn address(ip: Ipv4Addr, port: u16) -> libc::sockaddr_in {
        libc::sockaddr_in {
            sin_family: libc::AF_INET as libc::sa_family_t,
            sin_port: port.to_be(),
            sin_addr: libc::in_addr {
                s_addr: u32::from_ne_bytes(ip.octets()),
            },
            sin_zero: [0; 8],
        }
    }

    /// Opens a TCP connection from a probe port to `addr`:`dst_port`, within `wait`.
    fn connect_from_probe_port(
        addr: Ipv4Addr,
        dst_port: u16,
        wait: Duration,
    ) -> Result<TcpStream, String> {
        let failed = |what: &str| format!("{what}: {}", std::io::Error::last_os_error());
        // SAFETY: the call takes numbers only.
        let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) };
        if fd < 0 {
            return Err(failed("socket"));
        }
        // SAFETY: `fd` was just made, and nothing else owns it.
        let stream = unsafe { TcpStream::from_raw_fd(fd) };
        let again: libc::c_int = 1;
        // Linux uses the send timeout for `connect` too.
        let within = libc::timeval {
            tv_sec: wait.as_secs() as _,
            tv_usec: 0,
        };
        let (me, to) = (
            address(Ipv4Addr::UNSPECIFIED, port()),
            address(addr, dst_port),
        );
        // SAFETY: `fd` is an open socket, and each value is alive here and passed with its own
        // length.
        unsafe {
            let (v, len) = raw(&again);
            libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_REUSEADDR, v, len);
            let (v, len) = raw(&within);
            libc::setsockopt(fd, libc::SOL_SOCKET, libc::SO_SNDTIMEO, v, len);
            let (v, len) = raw(&me);
            if libc::bind(fd, v, len) != 0 {
                return Err(failed("bind"));
            }
            let (v, len) = raw(&to);
            if libc::connect(fd, v, len) != 0 {
                return Err(failed("connect"));
            }
        }
        Ok(stream)
    }

    /// Sends one ICMP echo request (a ping) to `to`. Returns the socket on which an answer would
    /// arrive.
    fn ping(to: Ipv4Addr) -> std::io::Result<Socket> {
        // SAFETY: the call takes numbers only.
        let fd = unsafe {
            libc::socket(
                libc::AF_INET,
                libc::SOCK_RAW | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
                libc::IPPROTO_ICMP,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `fd` was just made, and nothing else owns it.
        let sock = Socket(unsafe { OwnedFd::from_raw_fd(fd) });
        // The bytes are type 8 (echo request), code 0, the checksum, an id and a sequence number.
        let mut echo = [8u8, 0, 0, 0, 0, 1, 0, 1];
        let mut sum: u32 = echo
            .chunks(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]) as u32)
            .sum();
        while sum >> 16 != 0 {
            sum = (sum & 0xffff) + (sum >> 16);
        }
        echo[2..4].copy_from_slice(&(!(sum as u16)).to_be_bytes());
        let to = address(to, 0);
        let (at, len) = raw(&to);
        // SAFETY: `fd` is an open socket, and the packet and the address are each passed with their
        // own length.
        let sent = unsafe { libc::sendto(fd, echo.as_ptr().cast(), echo.len(), 0, at, len) };
        if sent < 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(sock)
    }

    /// The socket on which [`ping`] has sent an echo request.
    struct Socket(OwnedFd);

    impl Socket {
        /// Returns whether an answer from `from` has arrived.
        fn answered(&self, from: Ipv4Addr) -> bool {
            let mut buf = [0u8; 1500];
            // SAFETY: the socket is open, and `buf` has the length that is passed.
            let n =
                unsafe { libc::recv(self.0.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len(), 0) };
            // After the IP header of 20 bytes comes the type, and 0 is an echo reply.
            n >= 28 && buf[12..16] == from.octets() && buf[20] == 0
        }
    }

    /// Fetches `/` from `name` over plain HTTP. Any HTTP answer is a success: it shows that the
    /// Space's connections reach web sites, through whatever stands at its gateway.
    fn http(name: &str, wait: Duration) -> (bool, String) {
        let started = Instant::now();
        let addr = match resolve(name, wait.min(Duration::from_secs(10))) {
            Ok(a) => a,
            Err(e) => return (false, e),
        };
        let left = wait
            .saturating_sub(started.elapsed())
            .max(Duration::from_secs(1));
        let mut s = match connect_from_probe_port(addr, PROBE_TARGET, left) {
            Ok(s) => s,
            Err(e) => return (false, e),
        };
        // The request does not name SealedOff, because whoever carries it can read it, a Tor exit
        // too.
        let req = format!("GET / HTTP/1.1\r\nHost: {name}\r\nConnection: close\r\n\r\n");
        if s.write_all(req.as_bytes()).is_err() {
            return (false, "the connection closed".into());
        }
        let left = wait
            .saturating_sub(started.elapsed())
            .max(Duration::from_millis(500));
        s.set_read_timeout(Some(left)).ok();
        let mut got = [0u8; 12];
        let mut n = 0;
        while n < 5 {
            match s.read(&mut got[n..]) {
                Ok(0) | Err(_) => break,
                Ok(k) => n += k,
            }
        }
        if got[..n].starts_with(b"HTTP/") {
            (true, String::from_utf8_lossy(&got[..n]).trim().to_string())
        } else {
            (false, "no answer".into())
        }
    }

    /// Tries several ways around the gateway at once, and waits for any answer. Succeeds when none
    /// arrives.
    fn leaks(wait: Duration) -> (bool, String) {
        let mut sent = 0u32;
        let mut socks: Vec<UdpSocket> = Vec::new();
        // DNS straight to a public resolver, and UDP to the HTTPS port, as QUIC and WebRTC use it.
        for dst_port in [53u16, 443] {
            if let Ok(s) = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port())) {
                let payload = if dst_port == 53 {
                    query_a("example.com", 0x1234)
                } else {
                    vec![0xc0; 32]
                };
                if s.send_to(&payload, (OUTSIDE, dst_port)).is_ok() {
                    sent += 1;
                }
                s.set_nonblocking(true).ok();
                socks.push(s);
            }
        }
        let ping = ping(OUTSIDE).ok();
        sent += u32::from(ping.is_some());
        // DNS over IPv6, if the Space's kernel has IPv6 at all.
        let v6 = UdpSocket::bind("[::]:0").ok();
        let mut v6_sent = false;
        if let Some(s) = &v6 {
            if s.send_to(&query_a("example.com", 0x1234), "[2620:fe::fe]:53")
                .is_ok()
            {
                sent += 1;
                v6_sent = true;
            }
            s.set_nonblocking(true).ok();
        }
        // Listen on every socket until the time is up.
        let until = Instant::now() + wait;
        let mut answered = 0u32;
        while Instant::now() < until {
            let mut buf = [0u8; 1500];
            for s in &socks {
                if s.recv_from(&mut buf).is_ok() {
                    answered += 1;
                }
            }
            if let Some(s) = &v6 {
                if s.recv_from(&mut buf).is_ok() {
                    answered += 1;
                }
            }
            answered += u32::from(ping.as_ref().is_some_and(|p| p.answered(OUTSIDE)));
            std::thread::sleep(Duration::from_millis(50));
        }
        (
            answered == 0,
            format!(
                "sent {sent}{} answered {answered}",
                if v6_sent { " (ipv6 1)" } else { "" }
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probes_take_turns_over_the_probe_ports() {
        let ports: Vec<u16> = (0..40).map(|_| port()).collect();
        assert!(ports.iter().all(|p| PROBE_PORTS.contains(p)));
        assert!(ports.windows(2).all(|w| w[0] != w[1]));
    }
}
