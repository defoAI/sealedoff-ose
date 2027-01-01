// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs the real program, and one that stands for it after somebody has taken it over.
//!
//! No VM is involved, and nothing leaves this Mac: names have fixed answers, and every connection goes
//! to a server of the test's own.
//!
//! Where it fits: what the process can't do by itself. What the engine refuses it in detail has
//! `crates/net-keeper/src/keeper_tests.rs`.

#![cfg(target_os = "macos")]

use sealedoff_firewall::{Reach, Rules};
use sealedoff_net_keeper::{Apart, Keeper, Program};
use sealedoff_netbroker::{Connector, Counters, Resolver};
use std::io::Read;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

struct Names;
impl Resolver for Names {
    fn resolve_a(&self, name: &str) -> Vec<Ipv4Addr> {
        match name {
            "ok.test" => vec![Ipv4Addr::new(203, 0, 113, 7)],
            "near.ok.test" => vec![Ipv4Addr::new(203, 0, 113, 99)],
            _ => vec![Ipv4Addr::new(198, 51, 100, 9)],
        }
    }
}

struct Here(SocketAddrV4);
impl Connector for Here {
    fn connect(&self, _: SocketAddrV4) -> std::io::Result<TcpStream> {
        TcpStream::connect(self.0)
    }
}

/// Starts `path` for a Space that may reach `ok.test`.
fn start(path: PathBuf) -> (Apart, UnixStream, Arc<Keeper>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let SocketAddr::V4(to) = l.local_addr().unwrap() else {
        unreachable!()
    };
    std::thread::spawn(move || l.incoming().flatten().collect::<Vec<_>>());
    let mut rules = Rules::new(Reach::Listed);
    rules.allow = vec!["ok.test".into()];
    let near = |ip: Ipv4Addr| ip.octets()[3] == 99;
    let keeper = Keeper::new(rules.clone(), Arc::new(Names), Arc::new(Here(to)), near);
    let host = Program {
        path,
        memory: |_| None,
    };
    let counters = Arc::new(Counters::default());
    let (a, f) = Apart::start(&host, keeper.clone(), rules, None, counters).unwrap();
    f.set_read_timeout(Some(Duration::from_secs(40))).unwrap();
    (a, f, keeper)
}

/// Returns how many descriptors this process has open.
fn descriptors() -> usize {
    // SAFETY: only asks about a number.
    (0..4096)
        .filter(|fd| unsafe { libc::fcntl(*fd, libc::F_GETFD) } >= 0)
        .count()
}

#[test]
fn whoever_takes_it_over_gets_only_what_the_space_may_have() {
    let program = Path::new(env!("CARGO_BIN_EXE_sealedoff-net"));
    let hostile = program.parent().unwrap().join("examples/hostile");
    let (apart, mut frames, _) = start(hostile);
    let before = descriptors();
    let mut said = String::new();
    frames.read_to_string(&mut said).unwrap();
    let got: Vec<_> = said.lines().filter(|l| l.starts_with("GOT")).collect();
    assert!(got.is_empty(), "{said}");
    assert!(said.lines().count() >= 20, "{said}");
    assert!(said.ends_with("still served\n"), "{said}");
    assert!(descriptors() <= before + 2, "none of those it sent is kept");
    drop(apart);
}

#[test]
fn it_ends_with_the_space_and_the_space_sees_it_end() {
    let (apart, mut frames, keeper) = start(env!("CARGO_BIN_EXE_sealedoff-net").into());
    drop(apart);
    let mut rest = Vec::new();
    frames.read_to_end(&mut rest).unwrap();
    assert_eq!((rest.len(), keeper.open()), (0, 0));
}
