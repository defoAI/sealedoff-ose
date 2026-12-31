// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Tests the engine's control session with a Space's agent, against a made-up agent on a pair of
//! sockets.
//!
//! Where it fits:
//! - The code is in `src/session.rs`. The real agent is the crate `guest-agent`.

use sealedoff_engine::session::Session;
use sealedoff_protocol::{encode, Decoder, GuestMsg, HostMsg};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;

/// Plays the agent: says hello, then answers each ping, launch and request for the catalog. It
/// sends `flood` notifications before each answer to a ping.
fn agent(mut s: UnixStream, flood: usize) {
    s.write_all(
        &encode(&GuestMsg::Hello {
            agent: "test-agent".into(),
        })
        .unwrap(),
    )
    .unwrap();
    // Read requests until the engine closes the connection.
    let mut d = Decoder::<HostMsg>::new();
    let mut buf = [0u8; 1024];
    loop {
        let n = match s.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        d.push(&buf[..n]);
        while let Ok(Some(m)) = d.next_msg() {
            let reply = match m {
                HostMsg::Ping { seq } => {
                    // A flood of messages before the answer.
                    for _ in 0..flood {
                        let _ = s.write_all(
                            &encode(&GuestMsg::Notification {
                                title: "spam".into(),
                                body: "x".into(),
                            })
                            .unwrap(),
                        );
                    }
                    GuestMsg::Pong { seq }
                }
                HostMsg::FetchCatalog => {
                    // Two apps, and an icon for an app that is not among them.
                    let entry = |id: &str| sealedoff_protocol::CatalogEntry {
                        id: id.into(),
                        name: id.into(),
                        summary: String::new(),
                        package: id.into(),
                        categories: vec![],
                        translated: vec![],
                    };
                    let icon = |id: &str| sealedoff_protocol::AppIcon {
                        id: id.into(),
                        rgba: vec![5; sealedoff_protocol::ICON_BYTES],
                    };
                    for m in [
                        GuestMsg::Catalog {
                            entries: vec![entry("firefox"), entry("foot")],
                            last: true,
                        },
                        GuestMsg::Icons {
                            icons: vec![icon("firefox"), icon("not-in-catalog")],
                            last: false,
                        },
                        GuestMsg::Icons {
                            icons: vec![icon("foot")],
                            last: true,
                        },
                    ] {
                        s.write_all(&encode(&m).unwrap()).unwrap();
                    }
                    continue;
                }
                // It has no apps, so every launch is refused by name.
                HostMsg::Launch { app_id } => GuestMsg::Notification {
                    title: "launch".into(),
                    body: format!("not in this Space: {app_id}"),
                },
                _ => continue,
            };
            s.write_all(&encode(&reply).unwrap()).unwrap();
        }
    }
}

#[test]
fn hello_ping_and_launch() {
    let (host, guest) = UnixStream::pair().unwrap();
    std::thread::spawn(move || agent(guest, 0));
    let mut s = Session::open(Box::new(host), 7).unwrap();
    assert_eq!(s.agent, "test-agent");
    assert!(s.ping(1).unwrap().as_secs() < 1);
    assert_eq!(
        s.launch("org.example.unknown").unwrap(),
        "not in this Space: org.example.unknown"
    );
}

#[test]
fn a_flooding_guest_is_rate_limited() {
    let (host, guest) = UnixStream::pair().unwrap();
    std::thread::spawn(move || agent(guest, 200));
    let mut s = Session::open(Box::new(host), 7).unwrap();
    s.ping(1).unwrap();
    assert!(s.dropped() >= 190, "dropped {}", s.dropped());
}

/// An app is named by its id. Anything else is refused before it is sent.
#[test]
fn a_command_line_is_never_sent_as_an_app() {
    let (host, guest) = UnixStream::pair().unwrap();
    std::thread::spawn(move || agent(guest, 0));
    let mut s = Session::open(Box::new(host), 7).unwrap();
    assert!(s.launch("/bin/sh -c 'curl evil'").is_err());
}

#[test]
fn the_catalog_comes_with_icons_for_its_own_apps_only() {
    let (host, guest) = UnixStream::pair().unwrap();
    std::thread::spawn(move || agent(guest, 0));
    let mut s = Session::open(Box::new(host), 7).unwrap();
    let (entries, icons, _) = s.fetch_catalog_with(100, |_| {}, |_| {}).unwrap();
    assert_eq!(entries.len(), 2);
    let ids: Vec<&str> = icons.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, ["firefox", "foot"]);
}
