// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Reads which branches and tags a push would change, and what GitHub says it did.
//!
//! A push begins with a list of changes: for each one what it was, what it is to be, and its name. Then
//! come the files, packed. Only the list is read here; the packed files go through as they are.
//!
//! How it works:
//! 1. Git frames everything in *packet lines*: four hexadecimal digits with the length, then the text.
//!    `0000` ends a part.
//! 2. [`Push::read`] reads the list to its end and checks each change. The bytes are kept, because
//!    GitHub has to get them too.
//! 3. [`Report`] watches GitHub's answer go by, and picks out which changes it accepted.
//!
//! Where it fits: `gate.rs` uses both. The names go into Activity, where the engine shows them.

use crate::message::Why;
use serde::{Deserialize, Serialize};
use std::io::{self, Read};

/// The most changes in one push, and the longest list of them.
const MAX_CHANGES: usize = 100;
const MAX_LIST: usize = 64 * 1024;
/// The longest name of a branch or a tag.
const MAX_REF: usize = 250;
/// The most that is kept of GitHub's report. What is longer is cut, and the rest passes unread.
const MAX_REPORT: usize = 64 * 1024;

/// A branch or a tag that a push changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    /// Its name without `refs/heads/` or `refs/tags/`. It comes from the Space: whoever shows it has to
    /// treat it as text of a stranger.
    pub name: String,
    pub tag: bool,
}

/// The list at the beginning of a push.
#[derive(Debug, PartialEq, Eq)]
pub struct Push {
    pub changes: Vec<Change>,
    /// The list as Git sent it.
    pub bytes: Vec<u8>,
}

/// Why the list was not read.
#[derive(Debug)]
pub enum PushError {
    Refused(Why),
    Io(io::Error),
}

impl From<io::Error> for PushError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// Reads one packet line and adds it to `bytes`. Returns its text, or `None` for the end of a part.
fn line(from: &mut impl Read, bytes: &mut Vec<u8>) -> Result<Option<Vec<u8>>, PushError> {
    let mut size = [0; 4];
    from.read_exact(&mut size)?;
    let hex = size.iter().all(u8::is_ascii_hexdigit);
    let n = std::str::from_utf8(&size).ok().filter(|_| hex);
    let n = n.and_then(|s| usize::from_str_radix(s, 16).ok());
    bytes.extend_from_slice(&size);
    match n {
        Some(0) => Ok(None),
        Some(n @ 5..) if bytes.len() + n <= MAX_LIST => {
            let mut text = vec![0; n - 4];
            from.read_exact(&mut text)?;
            bytes.extend_from_slice(&text);
            Ok(Some(text))
        }
        Some(5..) => Err(PushError::Refused(Why::TooMuch)),
        _ => Err(PushError::Refused(Why::NotGit)),
    }
}

/// Returns whether `s` is the number of a commit, by either of the two ways Git counts them.
fn is_oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Reads the full name of a branch or a tag, by Git's own rules for names (`git check-ref-format`).
fn change(name: &str) -> Result<Change, Why> {
    let (tag, short) = match (
        name.strip_prefix("refs/heads/"),
        name.strip_prefix("refs/tags/"),
    ) {
        (Some(s), _) => (false, s),
        (_, Some(s)) => (true, s),
        _ => return Err(Why::NoBranch),
    };
    let part = |p: &str| !p.is_empty() && !p.starts_with('.') && !p.ends_with(".lock");
    let odd = |c: char| c.is_control() || " ~^:?*[\\".contains(c);
    let fits = name.len() <= MAX_REF
        && short.split('/').all(part)
        && !short.contains(odd)
        && !short.contains("..")
        && !short.contains("@{")
        && !short.ends_with('.');
    fits.then(|| Change {
        name: short.into(),
        tag,
    })
    .ok_or(Why::NoBranch)
}

impl Push {
    /// Reads the list from the beginning of `body`, and leaves the packed files in it. A push without
    /// changes is Git asking whether it may push at all.
    pub fn read(body: &mut impl Read) -> Result<Self, PushError> {
        let (mut bytes, mut changes) = (Vec::new(), Vec::new());
        while let Some(text) = line(body, &mut bytes)? {
            let refuse = |w| Err(PushError::Refused(w));
            // The first line has what Git can do after a zero byte.
            let text = text.split(|b| *b == 0).next().unwrap_or_default();
            let Ok(text) = std::str::from_utf8(text) else {
                return refuse(Why::NoBranch);
            };
            let text = text.strip_suffix('\n').unwrap_or(text);
            // Of a project that was not fetched whole, Git says where it ends.
            if text.strip_prefix("shallow ").is_some_and(is_oid) {
                continue;
            }
            let mut parts = text.splitn(3, ' ');
            let (Some(old), Some(new), Some(name)) = (parts.next(), parts.next(), parts.next())
            else {
                return refuse(Why::NotGit);
            };
            if !is_oid(old) || !is_oid(new) || old.len() != new.len() {
                return refuse(Why::NotGit);
            }
            if new.bytes().all(|b| b == b'0') {
                return refuse(Why::Deletes);
            }
            if changes.len() == MAX_CHANGES {
                return refuse(Why::TooMuch);
            }
            changes.push(change(name).map_err(PushError::Refused)?);
        }
        Ok(Self { changes, bytes })
    }
}

/// Watches GitHub's answer to a push go by. Git wraps the report in packet lines of its own, on channel
/// 1 of the outer ones; the other channels have what a person is to read.
#[derive(Default)]
pub struct Report {
    /// The beginning of an outer line that is not whole yet.
    open: Vec<u8>,
    /// How much of an outer line is still to come, and whether it belongs to the report.
    rest: usize,
    ours: bool,
    report: Vec<u8>,
    /// The answer is not made of packet lines, so nothing can be said about it.
    lost: bool,
}

impl Report {
    /// Looks at the next piece of the answer.
    pub fn see(&mut self, mut b: &[u8]) {
        while !b.is_empty() && !self.lost {
            if self.rest > 0 {
                let n = self.rest.min(b.len());
                if self.ours && self.report.len() + n <= MAX_REPORT {
                    self.report.extend_from_slice(&b[..n]);
                }
                self.rest -= n;
                b = &b[n..];
                continue;
            }
            self.open.push(b[0]);
            b = &b[1..];
            if self.open.len() < 4 {
                continue;
            }
            let size = std::str::from_utf8(&self.open[..4]).ok();
            match size.and_then(|s| usize::from_str_radix(s, 16).ok()) {
                Some(0) => self.open.clear(),
                Some(5..) if self.open.len() == 4 => {}
                Some(n @ 5..) => {
                    self.ours = self.open[4] == 1;
                    self.rest = n - 5;
                    self.open.clear();
                }
                _ => self.lost = true,
            }
        }
    }

    /// Returns which of `asked` GitHub said it changed.
    pub fn accepted(&self, asked: Vec<Change>) -> Vec<Change> {
        let (mut from, mut said) = (&self.report[..], Vec::new());
        while let Ok(Some(text)) = line(&mut from, &mut Vec::new()) {
            let text = String::from_utf8_lossy(&text);
            if let Some(name) = text.trim_end_matches('\n').strip_prefix("ok ") {
                said.extend(change(name).ok());
            }
        }
        asked.into_iter().filter(|c| said.contains(c)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "1111111111111111111111111111111111111111";
    const B: &str = "2222222222222222222222222222222222222222";
    const NONE: &str = "0000000000000000000000000000000000000000";

    fn pkt(s: &str) -> String {
        format!("{:04x}{s}", s.len() + 4)
    }

    fn why(list: &str) -> Why {
        match Push::read(&mut list.as_bytes()) {
            Err(PushError::Refused(w)) => w,
            other => panic!("{list:?}: {other:?}"),
        }
    }

    #[test]
    fn a_push_says_what_it_changes_and_leaves_the_files() {
        let list = pkt(&format!("shallow {A}"))
            + &pkt(&format!(
                "{A} {B} refs/heads/feature/x\0report-status agent=git/2"
            ))
            + &pkt(&format!("{NONE} {B} refs/tags/v1\n"))
            + "0000";
        let whole = list.clone() + "PACKrest";
        let mut from = whole.as_bytes();
        let p = Push::read(&mut from).unwrap();
        let c = |name: &str, tag| Change {
            name: name.into(),
            tag,
        };
        assert_eq!(p.changes, [c("feature/x", false), c("v1", true)]);
        assert_eq!((p.bytes, from), (list.into_bytes(), &b"PACKrest"[..]));
        assert!(
            Push::read(&mut &b"0000"[..]).unwrap().changes.is_empty(),
            "Git asks whether it may"
        );
    }

    #[test]
    fn what_a_space_may_not_push_is_refused_by_name() {
        let one =
            |old: &str, new: &str, name: &str| why(&(pkt(&format!("{old} {new} {name}")) + "0000"));
        assert_eq!(one(A, NONE, "refs/heads/main"), Why::Deletes);
        for name in [
            "refs/pull/1/head",
            "refs/heads/",
            "main",
            "HEAD",
            "refs/heads/../x",
            "refs/heads/a..b",
            "refs/heads/a b",
            "refs/heads/.a",
            "refs/heads/a/.b",
            "refs/heads/a.lock",
            "refs/heads/a//b",
            "refs/heads/a\u{7}",
            "refs/heads/a\nb",
            "refs/heads/a@{b",
            "refs/heads/a.",
            "refs/heads/a~1",
        ] {
            assert_eq!(one(A, B, name), Why::NoBranch, "{name:?}");
        }
        assert_eq!(
            one(A, B, &format!("refs/heads/{}", "x".repeat(MAX_REF))),
            Why::NoBranch
        );
        assert_eq!(one("xyz", B, "refs/heads/a"), Why::NotGit);
        for bad in ["0001", "0004", "zzzz", "+005a", "push-cert"] {
            assert_eq!(why(bad), Why::NotGit, "{bad}");
        }
        assert_eq!(why(&(pkt("push-cert\0push-options") + "0000")), Why::NotGit);
        let many = pkt(&format!("{A} {B} refs/heads/x")).repeat(MAX_CHANGES + 1);
        assert_eq!(why(&many), Why::TooMuch);
        assert_eq!(
            why(&pkt(&format!("shallow {A}")).repeat(2000)),
            Why::TooMuch
        );
        assert!(matches!(
            Push::read(&mut &b"00ffcut"[..]),
            Err(PushError::Io(_))
        ));
    }

    #[test]
    fn the_report_says_what_was_accepted_however_it_arrives() {
        let inner =
            pkt("unpack ok\n") + &pkt("ok refs/heads/a\n") + &pkt("ng refs/heads/b no\n") + "0000";
        let (one, two) = inner.split_at(17);
        let answer = pkt("\u{2}hello\n")
            + &pkt(&format!("\u{1}{one}"))
            + &pkt(&format!("\u{1}{two}"))
            + "0000";
        let c = |n: &str| Change {
            name: n.into(),
            tag: false,
        };
        for piece in [1, 3, 7, 1000] {
            let mut r = Report::default();
            answer.as_bytes().chunks(piece).for_each(|p| r.see(p));
            assert_eq!(
                r.accepted(vec![c("a"), c("b"), c("c")]),
                [c("a")],
                "{piece}"
            );
        }
        let mut r = Report::default();
        r.see(b"<html>");
        assert!(r.accepted(vec![c("a")]).is_empty());
    }
}
