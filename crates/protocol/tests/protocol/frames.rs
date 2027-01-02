// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks the frames: that messages arrive as they were sent, that each keeps its number, and that
//! a decoder survives broken input.
//!
//! The broken input is made from a fixed seed, so every run tries the same. Unlike a fuzzer, it
//! does not learn from what the code did with the input before.
//!
//! Where it fits:
//! - The code is in `src/lib.rs`, and the messages in `src/messages/mod.rs`.

use crate::samples::*;
use sealedoff_protocol::*;

/// Returns the numbers under which `messages` are sent.
fn numbers<T: serde::Serialize>(messages: &[T]) -> std::collections::BTreeSet<u8> {
    let first = |m| postcard::to_allocvec(m).unwrap()[0];
    messages.iter().map(first).collect()
}

/// Returns every number that a message of `T` has. Zeros after the number of a message are an empty
/// message of its kind; a number without a message is refused.
fn every_number<T: serde::de::DeserializeOwned>() -> std::collections::BTreeSet<u8> {
    let known = |n: &u8| {
        let mut bytes = [0; 64];
        bytes[0] = *n;
        postcard::take_from_bytes::<T>(&bytes).is_ok()
    };
    (0..128).filter(known).collect()
}

/// The samples have at least one of each message, so what is tested with them is tested for all.
#[test]
fn the_samples_hold_every_message() {
    assert_eq!(numbers(&samples()), every_number::<GuestMsg>());
    assert_eq!(numbers(&host_samples()), every_number::<HostMsg>());
    assert!(every_number::<GuestMsg>().len() >= 35);
    assert!(every_number::<HostMsg>().len() >= 65);
}

/// Every message of a guest arrives as it was sent, however the bytes are cut.
#[test]
fn every_message_round_trips_through_a_byte_stream() {
    let mut stream = Vec::new();
    for m in samples() {
        stream.extend(encode(&m).unwrap());
    }
    // The bytes come one at a time, as from a slow socket.
    let mut d = Decoder::<GuestMsg>::new();
    let mut got = Vec::new();
    for b in stream {
        d.push(&[b]);
        while let Some(m) = d.next_msg().unwrap() {
            got.push(m);
        }
    }
    assert_eq!(got, samples());
}

/// Every message of the Mac arrives as it was sent.
#[test]
fn host_messages_round_trip() {
    let msgs = host_samples();
    let mut d = Decoder::<HostMsg>::new();
    for m in &msgs {
        d.push(&encode(m).unwrap());
    }
    for m in msgs {
        assert_eq!(d.next_msg().unwrap(), Some(m));
    }
}

/// A length over the limit is an error before the rest of the frame has come, and nothing is read
/// after it.
#[test]
fn an_oversized_length_is_refused_before_anything_is_buffered() {
    let mut d = Decoder::<GuestMsg>::new();
    d.push(&(u32::MAX).to_le_bytes());
    assert_eq!(
        d.next_msg(),
        Err(ProtocolError::TooLarge(u32::MAX as usize))
    );
    // After the error a good frame is not read either.
    d.push(&encode(&GuestMsg::Pong { seq: 1 }).unwrap());
    assert!(d.next_msg().is_err());
}

/// A frame of another version is refused.
#[test]
fn another_version_is_refused() {
    let mut frame = encode(&GuestMsg::Pong { seq: 1 }).unwrap();
    frame[4] = 2;
    let mut d = Decoder::<GuestMsg>::new();
    d.push(&frame);
    assert_eq!(d.next_msg(), Err(ProtocolError::Version(2)));
}

/// A frame that has something after its message is refused.
#[test]
fn trailing_bytes_inside_a_frame_are_refused() {
    let mut frame = encode(&GuestMsg::Pong { seq: 1 }).unwrap();
    frame.push(0);
    let len = frame.len() as u32;
    frame[..4].copy_from_slice(&len.to_le_bytes());
    let mut d = Decoder::<GuestMsg>::new();
    d.push(&frame);
    assert_eq!(d.next_msg(), Err(ProtocolError::TrailingBytes(1)));
}

/// What is over a limit can't be sent. That the receiver refuses it too is tested in `files.rs`.
#[test]
fn limits_hold_on_both_encode_and_decode() {
    let bad = [
        GuestMsg::WindowCreated {
            window: 1,
            offset: 0,
            width: 0,
            height: 900,
            title: String::new(),
        },
        GuestMsg::WindowCreated {
            window: 1,
            offset: 0,
            width: 7000,
            height: 900,
            title: String::new(),
        },
        GuestMsg::WindowCreated {
            window: 1,
            offset: 0,
            width: 100,
            height: 100,
            title: "x".repeat(300),
        },
        GuestMsg::WindowCreated {
            window: 1,
            offset: 0,
            width: 100,
            height: 100,
            title: "a\u{7}b".into(),
        },
        GuestMsg::WindowResized {
            window: 1,
            offset: 0,
            width: 0,
            height: 900,
        },
        GuestMsg::WindowResized {
            window: 1,
            offset: 100,
            width: 100,
            height: 100,
        },
        damage(0),
        damage(65),
        GuestMsg::WindowDamage {
            window: 1,
            slot: 2,
            rects: vec![Rect {
                x: 0,
                y: 0,
                w: 1,
                h: 1,
            }],
        },
        GuestMsg::WindowDamage {
            window: 1,
            slot: 0,
            rects: vec![Rect {
                x: 6000,
                y: 0,
                w: 500,
                h: 1,
            }],
        },
        GuestMsg::ClipboardOffer {
            mime_types: vec![],
            bytes: 1,
        },
        GuestMsg::ClipboardOffer {
            mime_types: vec!["a\nb".into()],
            bytes: 1,
        },
    ];
    for m in bad {
        assert!(
            matches!(encode(&m), Err(ProtocolError::Invalid(_))),
            "{m:?}"
        );
    }
    assert!(encode(&HostMsg::Launch {
        app_id: "rm -rf /".into()
    })
    .is_err());
    assert!(encode(&HostMsg::Launch {
        app_id: String::new()
    })
    .is_err());
    assert!(encode(&GuestMsg::ClipboardData {
        request: 1,
        data: vec![0; MAX_CLIPBOARD_CHUNK + 1],
        last: false
    })
    .is_err());
    assert!(encode(&HostMsg::ClipboardSet {
        request: 1,
        mime_types: vec![],
        data: vec![],
        last: true
    })
    .is_err());
    assert!(encode(&HostMsg::ClipboardRequest {
        request: 1,
        mime: "text/plain\nX".into()
    })
    .is_err());
    for (layout, variant) in [
        ("", "mac"),
        ("de", "mac,us"),
        ("de(mac)", ""),
        ("De", ""),
        ("x".repeat(33).as_str(), ""),
        ("de", "../../etc"),
    ] {
        assert!(
            encode(&HostMsg::Keymap {
                layout: layout.into(),
                variant: variant.into()
            })
            .is_err(),
            "{layout:?} {variant:?}"
        );
    }
    for scale in [0, 9, 100_001] {
        assert!(encode(&HostMsg::Pinch {
            window: 1,
            phase: PinchPhase::Update,
            scale
        })
        .is_err());
    }
}

/// A small generator of random numbers (xorshift). It gives the same numbers for the same seed, so
/// a failure can be repeated.
pub struct Rng(pub u64);
impl Rng {
    /// Returns the next number.
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// Feeds a decoder of `T` with random bytes, and with frames of `valid` in which up to four bytes
/// were changed.
///
/// Each time the decoder must return a message within its limits, ask for more bytes, or return an
/// error. It must not panic or hang.
fn mutate<T: serde::de::DeserializeOwned + Validate>(valid: &[Vec<u8>], seed: u64) {
    let mut rng = Rng(seed);
    // `SEALEDOFF_MUTATIONS` sets another number of rounds, for a longer run by hand.
    let rounds = std::env::var("SEALEDOFF_MUTATIONS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(50_000);
    for _ in 0..rounds {
        let mut d = Decoder::<T>::new();
        let bytes: Vec<u8> = if rng.next().is_multiple_of(2) {
            // Random bytes, half of them with a header that could be real.
            let n = (rng.next() % 200) as usize;
            let mut b: Vec<u8> = (0..n).map(|_| rng.next() as u8).collect();
            if n >= 6 && rng.next().is_multiple_of(2) {
                b[..4].copy_from_slice(&(n as u32).to_le_bytes());
                b[4..6].copy_from_slice(&VERSION.to_le_bytes());
            }
            b
        } else {
            // A good frame with one to four bytes changed.
            let mut b = valid[(rng.next() % valid.len() as u64) as usize].clone();
            for _ in 0..(1 + rng.next() % 4) {
                let i = (rng.next() % b.len() as u64) as usize;
                b[i] ^= rng.next() as u8;
            }
            b
        };
        d.push(&bytes);
        for _ in 0..8 {
            match d.next_msg() {
                Ok(Some(m)) => assert!(m.validate().is_ok()),
                Ok(None) | Err(_) => break,
            }
        }
    }
}

/// Broken input ends in a message within its limits or in an error, for the messages of both sides.
#[test]
fn the_decoders_survive_random_bytes_and_changed_frames() {
    let guest: Vec<_> = samples().iter().map(|m| encode(m).unwrap()).collect();
    mutate::<GuestMsg>(&guest, 0x1508_7105);
    let host: Vec<_> = host_samples().iter().map(|m| encode(m).unwrap()).collect();
    mutate::<HostMsg>(&host, 0x1508_7105);
}

/// The bytes of a message have no names of fields, so leaving one out would move everything after
/// it.
#[test]
fn no_field_is_ever_left_out() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src/messages");
    let files = std::fs::read_dir(dir).unwrap();
    let src: String = files
        .map(|f| std::fs::read_to_string(f.unwrap().path()).unwrap())
        .collect();
    assert!(src.contains("pub enum HostMsg") && src.contains("pub struct KitFetch"));
    for word in ["skip_serializing", "serde(default", "serde(flatten"] {
        assert!(!src.contains(word), "{word}");
    }
}

/// Returns the name of a message, as its `Debug` prints it.
fn kind(m: &impl std::fmt::Debug) -> String {
    let said = format!("{m:?}");
    let end = said.find(|c: char| !c.is_alphanumeric());
    said[..end.unwrap_or(said.len())].to_string()
}

/// A Space runs the agent of the template it was built from, which may be older than the app. So a
/// message keeps its number for good, which is its place in these lists, and a new one goes at the
/// end.
#[test]
fn messages_keep_their_numbers() {
    /// Checks that each message in `samples` has the number that its place in `names` gives it, and
    /// that no message is missing.
    fn check<T: serde::Serialize + std::fmt::Debug>(samples: &[T], names: &[&str]) {
        for m in samples {
            let number = postcard::to_allocvec(m).unwrap()[0] as usize;
            assert_eq!(names.get(number), Some(&kind(m).as_str()));
        }
        assert_eq!(numbers(samples).len(), names.len());
    }
    check(&samples(), GUEST_MESSAGES);
    check(&host_samples(), HOST_MESSAGES);
}

/// The messages of a guest, in the order of their numbers.
const GUEST_MESSAGES: &[&str] = &[
    "Hello",
    "WindowCreated",
    "WindowDamage",
    "WindowClosed",
    "ClipboardOffer",
    "Notification",
    "Pong",
    "WindowResized",
    "ClipboardData",
    "Apps",
    "Catalog",
    "Icons",
    "Progress",
    "OpenElsewhere",
    "FileData",
    "SendOffer",
    "SendData",
    "SendFinished",
    "Received",
    "Room",
    "ApplianceState",
    "ExitChecked",
    "Probed",
    "ApplianceFlows",
    "ApplianceStopped",
    "DeviceReady",
    "DeviceDone",
    "Memory",
    "MemoryClosed",
    "TakesText",
    "TextField",
    "HomeUnpacked",
    "HomeData",
    "HomePacked",
    "Updated",
    "ProjectEnded",
    "Abilities",
    "Services",
    "ServiceEmptied",
    "Tools",
    "WrittenOut",
    "Startup",
];

/// The messages of the Mac, in the order of their numbers.
const HOST_MESSAGES: &[&str] = &[
    "HelloAck",
    "Key",
    "Pointer",
    "Resize",
    "Close",
    "Install",
    "Launch",
    "Ping",
    "Shutdown",
    "Scroll",
    "Scale",
    "Pinch",
    "Keymap",
    "ClipboardRequest",
    "ClipboardSet",
    "SystemChange",
    "ListApps",
    "FetchCatalog",
    "SystemUpgrade",
    "Watch",
    "FileRequest",
    "OpenAnswer",
    "PutFile",
    "OpenFile",
    "OpenLink",
    "LinkRule",
    "SendPull",
    "SendCancel",
    "SendFinish",
    "ReceiveStart",
    "ReceiveEntry",
    "ReceiveData",
    "ReceiveCommit",
    "ReceiveAbort",
    "Room",
    "OpenFiles",
    "ApplianceStart",
    "ApplianceRules",
    "ApplianceStatus",
    "ExitCheck",
    "Hold",
    "NetProbe",
    "ApplianceFlows",
    "ApplianceClose",
    "ApplianceBlock",
    "ApplianceNewPath",
    "ApplianceAllow",
    "AppliancePause",
    "ApplianceStopped",
    "KitFiles",
    "LaunchKit",
    "KitFetch",
    "Device",
    "DeviceLeaving",
    "MemorySize",
    "Language",
    "Translations",
    "KeyTable",
    "Focus",
    "Preedit",
    "Commit",
    "HomeUnpack",
    "HomeBytes",
    "HomePack",
    "HomePull",
    "ProjectStart",
    "ProjectBytes",
    "ProjectDone",
    "Abilities",
    "Services",
    "ServiceEmpty",
    "FetchTools",
    "ApplianceFirewalls",
    "WriteOut",
    "Clock",
    "StartupFile",
    "StartupRun",
    "StartupCheck",
    "StartupAsk",
    "StartupPacked",
];
