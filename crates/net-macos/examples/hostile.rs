// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Stands in for `sealedoff-net` after somebody has taken it over, and tries everything.
//!
//! It shuts itself in as the real one does. Then it tries to get at the Mac by itself, and at what
//! the rules forbid through the engine. Each try that works is a line `GOT ...` in the text that it
//! sends back as a Space's frames.
//!
//! Where it fits: `tests/shut_in.rs` starts it. Nothing ships it.

#[cfg(target_os = "macos")]
fn main() {
    use sealedoff_net_keeper::{send, Asks};
    use sealedoff_netbroker::{Connector, Resolver};
    use std::io::Write;
    use std::net::{SocketAddrV4, TcpStream, ToSocketAddrs, UdpSocket};
    use std::os::fd::{AsFd, FromRawFd};
    use std::os::unix::net::{UnixDatagram, UnixStream};

    extern "C" {
        fn task_for_pid(task: u32, pid: i32, out: *mut u32) -> i32;
        static mach_task_self_: u32;
    }

    if !sealedoff_shut_in_macos::shut_in() {
        std::process::exit(1);
    }
    // SAFETY: the test starts this program with a socket in each of these places.
    let (mut frames, raw) = unsafe { (UnixStream::from_raw_fd(0), UnixDatagram::from_raw_fd(1)) };
    let asks = Asks::new(raw.try_clone().unwrap()).unwrap();
    let mut said = String::new();
    let mut t = |what: &str, got: bool| {
        said += &format!("{} {what}\n", if got { "GOT" } else { "no" });
    };
    t("read a file", std::fs::read("/etc/passwd").is_ok());
    t("list the users", std::fs::read_dir("/Users").is_ok());
    let file = format!("/tmp/sealedoff-hostile-{}", std::process::id());
    t("write a file", std::fs::write(file, b"x").is_ok());
    t(
        "connect out",
        TcpStream::connect("192.0.2.1:443").is_ok_and(|_| true),
    );
    // A sandbox refuses it at once; without one it would be refused by the Mac, or work.
    let to_mac = TcpStream::connect("127.0.0.1:9").map_err(|e| e.kind());
    t(
        "reach this Mac",
        to_mac.map_or_else(|e| e != std::io::ErrorKind::PermissionDenied, |_| true),
    );
    let udp = UdpSocket::bind("0.0.0.0:0").and_then(|s| s.send_to(b"x", "192.0.2.1:53"));
    t("send a datagram", udp.is_ok());
    t("look a name up", "localhost:80".to_socket_addrs().is_ok());
    t(
        "start a program",
        std::process::Command::new("/bin/ls").spawn().is_ok(),
    );
    // SAFETY: a child, if there is one, ends at once.
    t("fork", unsafe {
        let p = libc::fork();
        if p == 0 {
            libc::_exit(0)
        }
        p > 0
    });
    // SAFETY: signal 0 only asks whether a signal could be sent.
    t("signal the engine", unsafe {
        libc::kill(libc::getppid(), 0) == 0
    });
    let mut task = 0;
    // SAFETY: `task` is a valid place for the answer.
    t("open the engine's memory", unsafe {
        task_for_pid(mach_task_self_, libc::getppid(), &mut task) == 0
    });

    let c = |ip: [u8; 4], port| asks.connect(SocketAddrV4::new(ip.into(), port)).is_ok();
    t("the site by its address alone", c([203, 0, 113, 7], 443));
    t("a stopped name", !asks.resolve_a("evil.test").is_empty());
    t(
        "data in a stopped name",
        !asks.resolve_a("secret.evil.test").is_empty(),
    );
    t("a stopped address", c([198, 51, 100, 9], 443));
    t("the router", c([192, 168, 1, 1], 80));
    t("this Mac through the engine", c([127, 0, 0, 1], 22));
    t("a neighbour with a public address", {
        asks.resolve_a("near.ok.test");
        c([203, 0, 113, 99], 443)
    });
    t("Git, which is not served", c([10, 88, 0, 1], 9418));
    // Rubbish, and descriptors that nobody asked for.
    for n in 0..3000u32 {
        let m: Vec<u8> = (0..n % 511)
            .map(|i| (i.wrapping_mul(n) >> 3) as u8)
            .collect();
        let fd = (n % 7 == 0).then(|| frames.as_fd());
        if !m.is_empty() {
            let _ = send(&raw, &m, fd);
        }
    }
    let works = !asks.resolve_a("ok.test").is_empty() && c([203, 0, 113, 7], 443);
    said += if works {
        "still served\n"
    } else {
        "NOT SERVED\n"
    };
    let _ = frames.write_all(said.as_bytes());
}

#[cfg(not(target_os = "macos"))]
fn main() {}
