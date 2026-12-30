// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks the limits of the messages about files and links that leave a Space or come into one.
//!
//! Where it fits:
//! - The limits are in `src/messages/files.rs` and `src/messages/text.rs`.

use crate::samples::*;
use sealedoff_protocol::*;

/// Returns an entry of a send that was last changed at `modified`.
fn send_entry_at(modified: u64) -> SendEntry {
    SendEntry {
        modified,
        ..send_entry(&["a"], false, 1)
    }
}

/// Reads one whole frame.
fn decode<M: serde::de::DeserializeOwned + Validate>(frame: &[u8]) -> Result<M, ProtocolError> {
    let mut d = Decoder::<M>::new();
    d.push(frame);
    d.next_msg().map(|m| m.expect("a whole frame"))
}

/// Changes the date [`MAX_FILE_TIME`] in a frame to one second later. The date is in postcard's
/// encoding of numbers: 7 bits in each byte, the lowest first.
fn bump_time(frame: &mut [u8]) {
    let varint = |mut v: u64| {
        let mut out = Vec::new();
        while v >= 0x80 {
            out.push(v as u8 | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
        out
    };
    let (old, new) = (varint(MAX_FILE_TIME), varint(MAX_FILE_TIME + 1));
    let at = frame.windows(old.len()).position(|w| w == old).unwrap();
    frame[at..at + new.len()].copy_from_slice(&new);
}

/// Names that no file may have when it crosses.
const BAD_NAMES: &[&str] = &[
    "",
    ".hidden",
    "..",
    "a/b",
    "/etc/passwd",
    "a\\b",
    "a\nb",
    "a\u{7}b",
];

/// Links that are refused: only `http` and `https` are allowed, without spaces, and at most
/// [`MAX_URL`] bytes.
fn bad_urls() -> Vec<String> {
    let mut v: Vec<String> = [
        "",
        "file:///etc/passwd",
        "javascript:alert(1)",
        "ftp://example.com/",
        "https://example.com/a b",
        "https://example.com/\n",
        "https://",
        "http://",
        "HTTPS:/",
        "example.com",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    v.push(format!("https://example.com/{}", "a".repeat(MAX_URL)));
    v
}

/// Only plain names and web links are accepted for a throwaway.
#[test]
fn names_and_links_for_a_throwaway_are_checked() {
    for n in BAD_NAMES {
        assert!(!file_name_ok(n), "{n:?}");
    }
    assert!(!file_name_ok(&"a".repeat(MAX_FILE_NAME + 1)));
    assert!(file_name_ok(&"a".repeat(MAX_FILE_NAME)));
    for n in ["invoice.pdf", "Rechnung März 2026.pdf", "a..b", "x"] {
        assert!(file_name_ok(n), "{n:?}");
    }
    for u in bad_urls() {
        assert!(!url_ok(&u), "{u:?}");
    }
    let longest = format!("https://example.com/{}", "a".repeat(MAX_URL - 20));
    assert_eq!(longest.len(), MAX_URL);
    for u in [
        "https://example.com/",
        "http://a",
        "HTTPS://Example.com/x?y=1",
        &longest,
    ] {
        assert!(url_ok(u), "{u:?}");
    }
}

/// The messages about a throwaway refuse a bad name, link, type or size, and the receiver refuses
/// what a sender did not check.
#[test]
fn throwaway_messages_hold_their_limits_on_both_sides() {
    let file = |name: &str, bytes| GuestMsg::OpenElsewhere {
        request: 1,
        what: Elsewhere::File {
            name: name.into(),
            mime: "application/pdf".into(),
            bytes,
        },
    };
    assert!(encode(&file("a.pdf", 0)).is_ok());
    assert!(encode(&file("a.pdf", MAX_PUT_FILE)).is_ok());
    assert!(
        encode(&file("a.pdf", MAX_PUT_FILE + 1)).is_err(),
        "over 64 MiB"
    );
    for n in BAD_NAMES {
        assert!(encode(&file(n, 1)).is_err(), "{n:?}");
    }
    for mime in ["", "a\nb", &"x".repeat(129)] {
        let m = GuestMsg::OpenElsewhere {
            request: 1,
            what: Elsewhere::File {
                name: "a.pdf".into(),
                mime: mime.into(),
                bytes: 1,
            },
        };
        assert!(encode(&m).is_err(), "{mime:?}");
    }
    for url in bad_urls() {
        let link = GuestMsg::OpenElsewhere {
            request: 1,
            what: Elsewhere::Link { url: url.clone() },
        };
        assert!(encode(&link).is_err(), "{url:?}");
        assert!(
            encode(&HostMsg::OpenLink { url: url.clone() }).is_err(),
            "{url:?}"
        );
    }

    // The largest part of a file fits a frame, with the longest name too.
    let data = |n| GuestMsg::FileData {
        request: u32::MAX,
        data: vec![0xa5; n],
        last: false,
    };
    assert!(encode(&data(MAX_FILE_CHUNK)).is_ok());
    assert!(encode(&data(MAX_FILE_CHUNK + 1)).is_err());
    let put = |name: &str, n| HostMsg::PutFile {
        name: name.into(),
        data: vec![0xa5; n],
        first: true,
        last: true,
    };
    assert!(encode(&put(&"a".repeat(MAX_FILE_NAME), MAX_FILE_CHUNK)).is_ok());
    assert!(encode(&put("a.pdf", MAX_FILE_CHUNK + 1)).is_err());
    assert!(
        encode(&put("a.pdf", 0)).is_ok(),
        "an empty file is one empty chunk"
    );
    for n in BAD_NAMES {
        assert!(encode(&put(n, 1)).is_err(), "{n:?}");
        assert!(
            encode(&HostMsg::OpenFile {
                name: n.to_string()
            })
            .is_err(),
            "{n:?}"
        );
    }
    assert!(encode(&put(&"a".repeat(MAX_FILE_NAME + 1), 1)).is_err());

    // A sender that does not check its messages is refused by the receiver.
    let mut frame = encode(&data(MAX_FILE_CHUNK)).unwrap();
    let raw = postcard::to_allocvec(&data(MAX_FILE_CHUNK + 1)).unwrap();
    frame.truncate(6);
    frame.extend_from_slice(&raw);
    let len = frame.len() as u32;
    frame[..4].copy_from_slice(&len.to_le_bytes());
    let mut d = Decoder::<GuestMsg>::new();
    d.push(&frame);
    assert!(matches!(d.next_msg(), Err(ProtocolError::Invalid(_))));
}

/// Paths that a send may not have.
fn bad_paths() -> Vec<Vec<String>> {
    let mut v: Vec<Vec<String>> = vec![
        vec![],
        vec!["..".into()],
        vec!["a".into(), "..".into(), "b".into()],
        vec!["a".into(), ".".into()],
        vec![".git".into()],
        vec!["a".into(), ".hidden".into()],
        vec!["a/b".into()],
        vec!["/etc".into()],
        vec!["".into()],
        vec!["a".repeat(MAX_FILE_NAME + 1)],
    ];
    v.extend(
        BAD_NAMES
            .iter()
            .map(|n| vec!["ok".to_string(), n.to_string()]),
    );
    v.push(vec!["d".to_string(); MAX_SEND_DEPTH + 1]);
    v
}

/// A path in a send has 1 to 32 plain names, a folder has no size, and no size is so large that a
/// total could overflow.
#[test]
fn send_paths_are_plain_names_at_most_32_deep() {
    for p in bad_paths() {
        assert!(!send_path_ok(&p), "{p:?}");
    }
    assert!(send_path_ok(&["invoice.pdf".to_string()]));
    assert!(send_path_ok(&vec!["d".to_string(); MAX_SEND_DEPTH]));
    assert!(send_path_ok(&["Rechnung März.pdf".into(), "a..b".into()]));
    // A folder has no size.
    assert!(send_entry(&["a"], true, 0).ok());
    assert!(!send_entry(&["a"], true, 1).ok());
    // A file may have up to 16 TiB, far more than any real one.
    assert!(send_entry(&["a"], false, MAX_SEND_FILE).ok());
    assert!(!send_entry(&["a"], false, MAX_SEND_FILE + 1).ok());
    assert!(!send_entry(&["a"], false, u64::MAX).ok());
}

/// The messages of a send refuse a bad path, date, name or size, and the receiver refuses what a
/// sender did not check.
#[test]
fn send_messages_hold_their_limits_on_both_sides() {
    let offer = |entries: Vec<SendEntry>| GuestMsg::SendOffer {
        request: 1,
        mode: SendMode::Copy,
        entries,
        last: false,
    };
    assert!(encode(&offer(vec![])).is_ok(), "an empty last batch");
    let full: Vec<SendEntry> = (0..MAX_BATCH)
        .map(|i| send_entry(&["Photos", &format!("{i}.jpg")], false, 1))
        .collect();
    assert!(encode(&offer(full.clone())).is_ok());
    let mut over = full;
    over.push(send_entry(&["one more"], false, 1));
    assert_eq!(
        encode(&offer(over)).unwrap_err(),
        ProtocolError::Invalid("send offer")
    );
    for p in bad_paths() {
        let e = SendEntry {
            path: p.clone(),
            folder: false,
            bytes: 1,
            modified: 0,
        };
        assert!(encode(&offer(vec![e])).is_err(), "{p:?}");
        let r = HostMsg::ReceiveEntry {
            transfer: 1,
            path: p.clone(),
            folder: false,
            modified: 0,
        };
        assert!(encode(&r).is_err(), "{p:?}");
        if !p.is_empty() {
            assert!(
                encode(&HostMsg::OpenFiles { path: p.clone() }).is_err(),
                "{p:?}"
            );
        }
    }
    assert!(encode(&offer(vec![send_entry(&["a"], true, 5)])).is_err());
    // The deepest path with the longest names fits a frame, but many of them do not. So the sender
    // also counts bytes when it makes its batches.
    let deepest = SendEntry {
        path: vec!["a".repeat(MAX_FILE_NAME); MAX_SEND_DEPTH],
        folder: false,
        bytes: MAX_SEND_FILE,
        modified: MAX_FILE_TIME,
    };
    // A date later than a disk can hold is refused, on the way to the Mac and to a Space.
    let late = SendEntry {
        modified: MAX_FILE_TIME + 1,
        ..deepest.clone()
    };
    assert_eq!(
        encode(&offer(vec![late.clone()])).unwrap_err(),
        ProtocolError::Invalid("send offer")
    );
    assert_eq!(
        encode(&HostMsg::ReceiveEntry {
            transfer: 1,
            path: vec!["a".into()],
            folder: false,
            modified: u64::MAX,
        })
        .unwrap_err(),
        ProtocolError::Invalid("receive time")
    );
    // The same frame with a date one second later has the same length, so only the check of the
    // receiver can refuse it.
    let mut frame = encode(&offer(vec![send_entry_at(MAX_FILE_TIME)])).unwrap();
    assert!(decode::<GuestMsg>(&frame).is_ok());
    bump_time(&mut frame);
    assert!(decode::<GuestMsg>(&frame).is_err());
    let mut frame = encode(&HostMsg::ReceiveEntry {
        transfer: 1,
        path: vec!["a".into()],
        folder: false,
        modified: MAX_FILE_TIME,
    })
    .unwrap();
    bump_time(&mut frame);
    assert!(decode::<HostMsg>(&frame).is_err());
    assert!(encode(&offer(vec![deepest.clone()])).is_ok());
    assert!(matches!(
        encode(&offer(vec![deepest; 10])),
        Err(ProtocolError::TooLarge(_))
    ));

    // A part of a file has at most [`MAX_FILE_CHUNK`] bytes. An empty one is allowed, for an empty
    // file.
    let data = |n| GuestMsg::SendData {
        request: u32::MAX,
        index: u32::MAX,
        data: vec![0x5a; n],
        last: true,
    };
    assert!(encode(&data(0)).is_ok());
    assert!(encode(&data(MAX_FILE_CHUNK)).is_ok());
    assert_eq!(
        encode(&data(MAX_FILE_CHUNK + 1)).unwrap_err(),
        ProtocolError::Invalid("send chunk")
    );
    let rx = |n| HostMsg::ReceiveData {
        transfer: u32::MAX,
        data: vec![0x5a; n],
        last: false,
    };
    assert!(encode(&rx(MAX_FILE_CHUNK)).is_ok());
    assert!(encode(&rx(MAX_FILE_CHUNK + 1)).is_err());

    // The folder and the names that a send arrives under are plain names.
    for n in BAD_NAMES {
        let start = HostMsg::ReceiveStart {
            transfer: 1,
            from: n.to_string(),
        };
        assert!(encode(&start).is_err(), "{n:?}");
        let got = GuestMsg::Received {
            transfer: 1,
            ok: true,
            names: vec![n.to_string()],
        };
        assert!(encode(&got).is_err(), "{n:?}");
    }
    assert!(encode(&HostMsg::ReceiveStart {
        transfer: 1,
        from: "a".repeat(MAX_FILE_NAME + 1)
    })
    .is_err());
    for from in ["From Work", "From the Mac", "Von Arbeit"] {
        assert!(encode(&HostMsg::ReceiveStart {
            transfer: 1,
            from: from.into()
        })
        .is_ok());
    }
    // The answer has at most one batch of names, and the longest batch fits a frame.
    let names = |n: usize| GuestMsg::Received {
        transfer: 1,
        ok: true,
        names: vec!["a".repeat(MAX_FILE_NAME); n],
    };
    assert!(encode(&names(MAX_BATCH)).is_ok());
    assert!(encode(&names(MAX_BATCH + 1)).is_err());
    assert!(encode(&GuestMsg::Received {
        transfer: 1,
        ok: false,
        names: vec![]
    })
    .is_ok());

    // A sender that does not check its messages is refused by the receiver: once with a part that
    // is too large, once with a path that leads out of its folder.
    let refused = |raw: Vec<u8>| {
        let mut frame = (6 + raw.len() as u32).to_le_bytes().to_vec();
        frame.extend_from_slice(&VERSION.to_le_bytes());
        frame.extend_from_slice(&raw);
        frame
    };
    let mut d = Decoder::<GuestMsg>::new();
    d.push(&refused(
        postcard::to_allocvec(&data(MAX_FILE_CHUNK + 1)).unwrap(),
    ));
    assert!(matches!(d.next_msg(), Err(ProtocolError::Invalid(_))));
    let climb = HostMsg::ReceiveEntry {
        transfer: 1,
        path: vec!["..".into(), "..".into(), "etc".into()],
        folder: false,
        modified: 0,
    };
    let mut d = Decoder::<HostMsg>::new();
    d.push(&refused(postcard::to_allocvec(&climb).unwrap()));
    assert!(matches!(d.next_msg(), Err(ProtocolError::Invalid(_))));
}

/// A file name may not hold a character that hides something, and text that is shown has a sign in
/// its place.
#[test]
fn hidden_direction_and_zero_width_characters_are_caught() {
    // With this mark, "invoice\u{202E}fdp.exe" reads as "invoiceexe.pdf".
    assert!(!file_name_ok("invoice\u{202E}fdp.exe"));
    // This would begin a new line inside a question to the user.
    assert!(!file_name_ok("a\u{2028}SealedOff needs your password"));
    assert!(!file_name_ok("a\u{2029}b"));
    assert!(!file_name_ok("a\u{200B}b"));
    assert!(file_name_ok("family 👨\u{200D}👩\u{200D}👧.jpg"));
    assert_eq!(shown("a\u{2066}b\u{FEFF}"), "a\u{FFFD}b\u{FFFD}");
    assert!(!sneaky('\u{200D}'));
    // These take no room, or look like a space.
    for c in "\u{AD}\u{115F}\u{1160}\u{3164}\u{FFA0}\u{E0001}\u{E0041}\u{E007F}".chars() {
        assert_eq!(shown(&format!("a{c}b")), "a\u{FFFD}b", "{c:?}");
        assert!(!file_name_ok(&format!("a{c}b")), "{c:?}");
    }
    assert_eq!(shown("한글 – co-op"), "한글 – co-op");
}
