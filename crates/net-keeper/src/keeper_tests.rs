// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Attacks the engine's side as somebody would who has taken a Space's network process over.
//!
//! Names have fixed answers and every connection goes to a server of the test's own, so nothing leaves
//! this computer.
//!
//! Where it fits: the tests of `keeper.rs`. `crates/net-macos/tests` has the same with the real program.

use super::*;
use crate::serve::Asks;
use std::io::Read;
use std::net::{SocketAddr, TcpListener};
use std::sync::OnceLock;

struct Fixed;
impl Resolver for Fixed {
    fn resolve_a(&self, name: &str) -> Vec<Ipv4Addr> {
        if let Some(n) = name.strip_suffix(".flood.test") {
            return vec![Ipv4Addr::from(0x0b00_0000 + n.parse::<u32>().unwrap())];
        }
        match name {
            "chat.test" => vec![CHAT],
            "proxied.test" => vec![Ipv4Addr::new(198, 18, 0, 5)],
            "lan.test" => vec![Ipv4Addr::new(192, 168, 1, 1)],
            "near.test" => vec![Ipv4Addr::new(203, 0, 113, 99)],
            _ => vec![],
        }
    }
}

struct Here(SocketAddrV4);
impl Connector for Here {
    fn connect(&self, _: SocketAddrV4) -> std::io::Result<TcpStream> {
        TcpStream::connect(self.0)
    }
}

const CHAT: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 7);
const TO: SocketAddrV4 = SocketAddrV4::new(CHAT, 443);

/// The tests count what this whole process has open, so only one runs at a time.
fn alone() -> MutexGuard<'static, ()> {
    static ONE: Mutex<()> = Mutex::new(());
    let one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    end_talks();
    one
}

/// Both ends of every *asks* that a test has begun.
static TALKS: Mutex<Vec<UnixDatagram>> = Mutex::new(Vec::new());

/// Ends them, as the end of a process would, so that no thread of theirs stays.
fn end_talks() {
    for s in TALKS.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
        let _ = s.shutdown(Shutdown::Both);
    }
}

/// A server that keeps every connection open until the other side ends it.
fn server() -> SocketAddrV4 {
    static AT: OnceLock<SocketAddrV4> = OnceLock::new();
    *AT.get_or_init(|| {
        let mut most = libc::rlimit {
            rlim_cur: 8000,
            rlim_max: libc::RLIM_INFINITY,
        };
        // SAFETY: a valid place, read and then written with a limit that the system may refuse.
        unsafe {
            libc::getrlimit(libc::RLIMIT_NOFILE, &mut most);
            most.rlim_cur = 8000.min(most.rlim_max);
            libc::setrlimit(libc::RLIMIT_NOFILE, &most);
        }
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(at) = l.local_addr().unwrap() else {
            unreachable!()
        };
        std::thread::spawn(move || {
            for mut s in l.incoming().flatten() {
                let wait = move || s.read(&mut [0; 1]);
                let _ = std::thread::Builder::new().stack_size(64 << 10).spawn(wait);
            }
        });
        at
    })
}

fn rules(reach: Reach, block: &[&str]) -> Rules {
    let mut r = Rules::new(reach);
    r.block = block.iter().map(|b| b.to_string()).collect();
    r
}

/// Starts a keeper, and returns it with the process's end of *asks*.
fn keeper(r: Rules) -> (Arc<Keeper>, UnixDatagram) {
    let near = |ip: Ipv4Addr| ip == Ipv4Addr::new(203, 0, 113, 99);
    let k = Keeper::new(r, Arc::new(Fixed), Arc::new(Here(server())), near);
    let (ours, theirs) = UnixDatagram::pair().unwrap();
    for s in [&ours, &theirs] {
        crate::apart::roomy(s).unwrap();
    }
    let ends = [&ours, &theirs].map(|s| s.try_clone().unwrap());
    TALKS.lock().unwrap().extend(ends);
    let k2 = k.clone();
    std::thread::spawn(move || k2.answer_all(ours));
    (k, theirs)
}

fn descriptors() -> usize {
    // SAFETY: only asks about a number.
    (0..8000)
        .filter(|fd| unsafe { libc::fcntl(*fd, libc::F_GETFD) } >= 0)
        .count()
}

/// Waits up to a few seconds until `f` is true.
fn soon(mut f: impl FnMut() -> bool) -> bool {
    (0..500).any(|_| {
        std::thread::sleep(Duration::from_millis(10));
        f()
    })
}

/// Returns whether `c` was ended.
fn was_cut(c: &mut TcpStream) -> bool {
    // macOS refuses the setting for a connection that is over.
    if c.set_read_timeout(Some(Duration::from_millis(300)))
        .is_err()
    {
        return true;
    }
    let waits = |e: &std::io::Error| e.kind() == std::io::ErrorKind::WouldBlock;
    !matches!(c.read(&mut [0; 1]), Err(e) if waits(&e))
}

#[test]
fn descriptors_that_nobody_asked_for_are_closed() {
    let _one = alone();
    let (k, raw) = keeper(rules(Reach::Any, &[]));
    let asks = Asks::new(raw.try_clone().unwrap()).unwrap();
    // What the tests before this one left is still being closed.
    let mut before = descriptors();
    while {
        std::thread::sleep(Duration::from_millis(200));
        let now = descriptors();
        std::mem::replace(&mut before, now) != now
    } {}
    for _ in 0..200 {
        send_five(&raw);
    }
    assert!(!asks.resolve_a("chat.test").is_empty(), "still answered");
    assert!(soon(|| descriptors() <= before), "{}", descriptors());
    drop(k);
}

/// Sends an ask with five descriptors, which [`send`] can't.
fn send_five(to: &UnixDatagram) {
    let fds = [to.as_raw_fd(); 5];
    let bytes = [9u8; 5];
    let mut iov = libc::iovec {
        iov_base: bytes.as_ptr() as *mut _,
        iov_len: bytes.len(),
    };
    let mut control = [0u64; 8];
    // SAFETY: as in `rights::send`, with room for a header and five descriptors.
    let sent = unsafe {
        let mut m: libc::msghdr = std::mem::zeroed();
        m.msg_iov = &mut iov;
        m.msg_iovlen = 1;
        m.msg_control = control.as_mut_ptr().cast();
        m.msg_controllen = libc::CMSG_SPACE(20) as _;
        let c = libc::CMSG_FIRSTHDR(&m);
        (*c).cmsg_level = libc::SOL_SOCKET;
        (*c).cmsg_type = libc::SCM_RIGHTS;
        (*c).cmsg_len = libc::CMSG_LEN(20) as _;
        std::ptr::copy_nonoverlapping(fds.as_ptr().cast::<u8>(), libc::CMSG_DATA(c), 20);
        libc::sendmsg(to.as_raw_fd(), &m, 0)
    };
    assert!(sent >= 0, "{}", std::io::Error::last_os_error());
}

#[test]
fn a_space_gets_so_many_connections_and_they_are_given_back() {
    let _one = alone();
    let (k, raw) = keeper(rules(Reach::Any, &[]));
    let asks = Asks::new(raw).unwrap();
    let got: Vec<_> = (0..MAX_FLOWS + 50).flat_map(|_| asks.connect(TO)).collect();
    assert_eq!((got.len(), k.open()), (MAX_FLOWS, MAX_FLOWS));
    for c in &got {
        c.shutdown(Shutdown::Both).unwrap();
    }
    k.sweep();
    assert_eq!(k.open(), 0, "what has ended is let go of");
    assert!(asks.connect(TO).is_ok());
}

#[test]
fn a_block_cuts_what_is_open_however_many_names_came_since() {
    let _one = alone();
    let (k, raw) = keeper(rules(Reach::Any, &[]));
    let asks = Asks::new(raw).unwrap();
    assert_eq!(asks.resolve_a("chat.test"), [CHAT]);
    let mut c = asks.connect(TO).unwrap();
    for n in 0..MAX_REMEMBERED_NAMES + 100 {
        asks.resolve_a(&format!("{n}.flood.test"));
    }
    k.set_rules(rules(Reach::Any, &["other.test"]));
    assert!(!was_cut(&mut c), "another block leaves it");
    k.set_rules(rules(Reach::Any, &["chat.test"]));
    assert!(was_cut(&mut c));
    assert_eq!(k.open(), 0);
}

#[test]
fn no_connection_survives_a_rule_that_comes_while_it_opens() {
    let _one = alone();
    for i in 0..1500u64 {
        let (k, raw) = keeper(rules(Reach::Any, &[]));
        let asks = Asks::new(raw).unwrap();
        let t = std::thread::spawn(move || asks.connect(TO));
        std::thread::sleep(Duration::from_micros(i % 200));
        k.set_rules(rules(Reach::Nothing, &[]));
        if let Ok(mut c) = t.join().unwrap() {
            assert!(was_cut(&mut c), "{i}");
        }
        assert_eq!(k.open(), 0);
        end_talks();
    }
}

#[test]
fn the_local_network_and_the_mac_are_out_of_reach_and_a_proxy_app_is_not() {
    let _one = alone();
    let (_k, raw) = keeper(rules(Reach::Any, &[]));
    let asks = Asks::new(raw).unwrap();
    let c = |ip: Ipv4Addr| asks.connect(SocketAddrV4::new(ip, 443)).is_ok();
    let fake = Ipv4Addr::new(198, 18, 0, 5);
    assert!(!c(fake), "it was given for no name yet");
    assert_eq!(asks.resolve_a("proxied.test"), [fake]);
    assert!(c(fake));
    for name in ["lan.test", "near.test", "printer.local", "nas", "127.0.0.1"] {
        assert!(asks.resolve_a(name).is_empty(), "{name}");
    }
    for ip in [
        [127, 0, 0, 1],
        [192, 168, 1, 1],
        [203, 0, 113, 99],
        [169, 254, 1, 1],
    ] {
        assert!(!c(ip.into()), "{ip:?}");
    }
}

#[test]
fn an_address_belongs_to_a_name_for_a_time() {
    let _one = alone();
    let mut r = rules(Reach::Listed, &[]);
    r.allow = vec!["chat.test".into()];
    let (k, raw) = keeper(r);
    let asks = Asks::new(raw).unwrap();
    assert!(asks.connect(TO).is_err(), "never looked up");
    asks.resolve_a("chat.test");
    assert!(asks.connect(TO).is_ok());
    if let Some(old) = Instant::now().checked_sub(NAME_LASTS) {
        k.state().known.answered(CHAT).names[0].1 = old;
        assert!(asks.connect(TO).is_err(), "too long ago");
    }
}

#[test]
fn a_process_that_reads_nothing_holds_no_thread() {
    let _one = alone();
    let (k, raw) = keeper(rules(Reach::Any, &[]));
    for id in 0..400 {
        let _ = send(&raw, &Ask::Connect(TO).bytes(id), None);
    }
    assert!(soon(|| k.asks.load(Ordering::SeqCst) == 0));
    assert!(k.open() <= MAX_FLOWS);
    k.end();
    assert_eq!(k.open(), 0, "and all ends with it");
}

#[test]
fn a_report_shows_only_what_can_be_so() {
    let _one = alone();
    let (k, raw) = keeper(rules(Reach::Any, &[]));
    let asks = Asks::new(raw).unwrap();
    asks.resolve_a("chat.test");
    let _c = asks.connect(TO).unwrap();
    let flow = |id, name: &str, to| crate::message::Shown {
        id,
        name: Some(name.into()),
        to,
        up: 1,
        down: 2,
        opened: 0,
        connecting: false,
        closed: false,
    };
    let elsewhere = SocketAddrV4::new(Ipv4Addr::new(198, 51, 100, 9), 443);
    let report = Report {
        up: 5,
        recent: vec!["<b>".into(), "evil.test".into(), "198.51.100.9:443".into()],
        flows: vec![
            flow(1, "chat.test", TO),
            flow(2, "bank.example", TO),
            flow(3, "chat.test", elsewhere),
        ],
        ..Report::default()
    };
    let counters = Counters::default();
    let before = Report {
        up: 100,
        ..Report::default()
    };
    k.shown(report, &before, &counters);
    let flows = counters.flows.lock().unwrap();
    let shown: Vec<_> = flows.iter().map(|f| (f.id, f.name.as_deref())).collect();
    assert_eq!(shown, [(1, Some("chat.test")), (2, None)]);
    assert_eq!(counters.up.load(Ordering::Relaxed), 105);
    let recent: Vec<_> = counters
        .recent_refused
        .lock()
        .unwrap()
        .iter()
        .cloned()
        .collect();
    assert_eq!(recent, ["evil.test", "198.51.100.9:443"]);
}

#[test]
fn git_goes_to_who_serves_it_and_ends_with_that() {
    let _one = alone();
    let (k, raw) = keeper(rules(Reach::Any, &[]));
    let asks = Asks::new(raw).unwrap();
    let git = SocketAddrV4::new(GATEWAY, GIT_PORT);
    assert!(asks.connect(git).is_err());
    let held: Arc<Mutex<Vec<OwnedFd>>> = Arc::default();
    let h = held.clone();
    k.set_git(Some(Arc::new(move |fd| h.lock().unwrap().push(fd))));
    let mut got: Vec<_> = (0..12).flat_map(|_| asks.connect(git)).collect();
    assert_eq!((got.len(), held.lock().unwrap().len()), (MAX_GIT, MAX_GIT));
    k.set_git(None);
    assert!(was_cut(&mut got[0]) && asks.connect(git).is_err());
}
