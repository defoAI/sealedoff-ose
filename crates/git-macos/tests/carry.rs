// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs the real program between a Space and a server that has a certificate for `github.com`.
//!
//! The certificates are made by the test with macOS's `openssl`. Nothing reaches GitHub, but in the one
//! test that is left out unless it is asked for.
//!
//! Where it fits: `crates/git-gate/tests` has what passes and what doesn't. Here it is the encryption, the
//! sandbox, and that the key goes to nobody else.

#![cfg(target_os = "macos")]

use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::{ServerConfig, ServerConnection, StreamOwned};
use sealedoff_git_gate::message::{Answer, Job, Why};
use sealedoff_git_gate::{Key, Repo};
use sealedoff_git_macos::{carry, roots, Order};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;
use zeroize::Zeroizing;

const PROGRAM: &str = env!("CARGO_BIN_EXE_sealedoff-git");
const KEY: &str = "ghu_a_marked_key_0123456789";
const ASK: &str = "GET /me/app.git/info/refs?service=git-upload-pack HTTP/1.1\r\n\r\n";

/// A certificate authority of the test's own, and a server's certificate from it.
struct Certificates {
    root: Vec<u8>,
    server: Vec<u8>,
    key: Vec<u8>,
}

fn certificates(name: &str) -> Certificates {
    let dir = tempfile::tempdir().unwrap();
    let run = |args: &str| {
        let out = Command::new("/usr/bin/openssl")
            .args(args.split(' '))
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    std::fs::write(
        dir.path().join("ext"),
        format!("subjectAltName=DNS:{name}\nbasicConstraints=CA:FALSE\n"),
    )
    .unwrap();
    std::fs::write(dir.path().join("ca"), "[req]\ndistinguished_name=d\nx509_extensions=v\n[d]\n[v]\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,keyCertSign\n").unwrap();
    run("ecparam -name prime256v1 -genkey -noout -out ca.key");
    run("req -x509 -sha256 -new -key ca.key -days 2 -subj /CN=test -config ca -out ca.pem");
    run("ecparam -name prime256v1 -genkey -noout -out s.key");
    run("req -new -sha256 -key s.key -subj /CN=server -config ca -out s.csr");
    run("x509 -req -sha256 -in s.csr -CA ca.pem -CAkey ca.key -CAcreateserial -days 2 -extfile ext -out s.pem");
    run("x509 -in ca.pem -outform der -out ca.der");
    run("x509 -in s.pem -outform der -out s.der");
    run("pkcs8 -topk8 -nocrypt -in s.key -outform der -out s.p8");
    let read = |f: &str| std::fs::read(dir.path().join(f)).unwrap();
    Certificates {
        root: read("ca.der"),
        server: read("s.der"),
        key: read("s.p8"),
    }
}

/// Starts a server that answers one request. The thread returns what it got, which is nothing if the other
/// side didn't trust it.
fn server(c: &Certificates) -> (TcpStream, std::thread::JoinHandle<String>) {
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(c.key.clone()));
    let config =
        ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![CertificateDer::from(c.server.clone())], key)
            .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let to = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let served = std::thread::spawn(move || {
        let (s, _) = listener.accept().unwrap();
        let mut s = StreamOwned::new(ServerConnection::new(Arc::new(config)).unwrap(), s);
        let (mut got, mut b) = (Vec::new(), [0]);
        while !got.ends_with(b"\r\n\r\n") && matches!(s.read(&mut b), Ok(1)) {
            got.push(b[0]);
        }
        let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/x-git-upload-pack-advertisement\r\nContent-Length: 5\r\n\r\nhello");
        let _ = s.flush();
        String::from_utf8(got).unwrap()
    });
    (to, served)
}

fn order(roots: Vec<Vec<u8>>) -> Order {
    let key = Key::try_from(Zeroizing::new(KEY.to_string())).unwrap();
    Order {
        job: Job {
            repo: Repo::new("me", "app").unwrap(),
            key,
        },
        roots,
    }
}

/// Sends `ask` through the program. Returns how it ended, and what the Space got.
fn through(ask: &str, github: TcpStream, roots: Vec<Vec<u8>>) -> (Answer, String) {
    for t in [
        github.set_read_timeout(Some(Duration::from_secs(20))),
        github.set_nodelay(true),
    ] {
        t.unwrap();
    }
    let (mut space, theirs) = UnixStream::pair().unwrap();
    space.write_all(ask.as_bytes()).unwrap();
    let end = carry(
        Path::new(PROGRAM),
        theirs.into(),
        github.into(),
        &order(roots),
    )
    .unwrap();
    let mut got = String::new();
    space.read_to_string(&mut got).unwrap();
    (end, got)
}

#[test]
fn a_request_goes_to_github_encrypted_and_comes_back() {
    let c = certificates("github.com");
    let (to, served) = server(&c);
    let (end, got) = through(ASK, to, vec![c.root]);
    assert_eq!(end, Answer::Done(vec![]));
    assert!(
        got.contains("5\r\nhello\r\n0\r\n") && !got.contains(KEY),
        "{got}"
    );
    let asked = served.join().unwrap();
    assert!(
        asked.starts_with("GET /me/app.git/info/refs") && asked.contains("Authorization: Basic ")
    );
}

#[test]
fn the_key_goes_to_nobody_who_is_not_github() {
    let (right, other) = (certificates("github.com"), certificates("example.org"));
    // The right name from an authority nobody trusts, another name from a trusted one, and no authority.
    for (server_has, trusted) in [
        (&right, vec![other.root.clone()]),
        (&other, vec![other.root.clone()]),
        (&right, vec![]),
    ] {
        let (to, served) = server(server_has);
        let (end, got) = through(ASK, to, trusted);
        assert_eq!(end, Answer::Broken);
        assert!(got.starts_with("HTTP/1.1 502"), "{got}");
        assert_eq!(served.join().unwrap(), "", "nothing was sent");
    }
}

#[test]
fn a_refused_request_never_reaches_the_server() {
    let c = certificates("github.com");
    let (to, served) = server(&c);
    let (end, got) = through(&ASK.replace("app", "other"), to, vec![c.root]);
    assert_eq!(end, Answer::Refused(Why::AnotherProject));
    assert!(got.starts_with("HTTP/1.1 403"));
    assert_eq!(served.join().unwrap(), "");
}

/// Shuts this test's own process in, as the program does, and tries what a Space that took it over would.
/// It runs in a process of its own, started by the next test.
#[test]
#[ignore = "started by nothing_can_be_opened_once_shut_in"]
fn shut_in_here() {
    let there = TcpListener::bind("127.0.0.1:0").unwrap();
    let at = there.local_addr().unwrap();
    let mine = std::env::current_exe().unwrap();
    assert!(
        TcpStream::connect(at).is_ok() && std::fs::read(&mine).is_ok(),
        "it all works before"
    );
    assert!(sealedoff_git_macos::shut_in::shut_in());
    let left = [
        ("connect", TcpStream::connect(at).is_ok()),
        ("listen", TcpListener::bind("127.0.0.1:0").is_ok()),
        ("read", std::fs::read(&mine).is_ok()),
        ("list", std::fs::read_dir("/").is_ok()),
        (
            "write",
            std::fs::write("/tmp/sealedoff-git-test", "x").is_ok(),
        ),
        ("start", Command::new("/usr/bin/true").status().is_ok()),
    ];
    let open: Vec<_> = left
        .iter()
        .filter(|(_, ok)| *ok)
        .map(|(what, _)| *what)
        .collect();
    println!("still open: {open:?}");
    std::process::exit(if open.is_empty() { 42 } else { 1 });
}

#[test]
fn nothing_can_be_opened_once_shut_in() {
    let out = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "shut_in_here",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(42),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
}

/// The one test that goes to GitHub, with a key that is none. GitHub has to prove its name with what this
/// Mac trusts, and refuse the key.
#[test]
#[ignore = "connects to github.com"]
fn github_itself_is_trusted_and_refuses_a_made_up_key() {
    let roots = roots::of_this_mac();
    assert!(roots.len() > 50, "{}", roots.len());
    let to = TcpStream::connect("github.com:443").unwrap();
    let (end, got) = through(ASK, to, roots);
    assert_eq!(end, Answer::KeyRefused, "{got}");
}
