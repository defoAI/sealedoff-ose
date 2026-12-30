// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Reads the head of an HTTP message: the first line and the headers.
//!
//! It is stricter than HTTP asks for. Two readers of one message that disagree about where it ends are
//! how a second request is smuggled past a gate, so whatever could be read in two ways is refused.
//!
//! Where it fits: `request.rs` reads the Space's head with it, and `gate.rs` GitHub's.

use std::io::{self, Read};

/// The longest head, and the most headers in it.
pub const MAX_HEAD: usize = 16 * 1024;
const MAX_HEADERS: usize = 64;

/// The first line and the headers of a message. The names are in small letters.
#[derive(Debug, PartialEq, Eq)]
pub struct Head {
    pub first: String,
    headers: Vec<(String, String)>,
}

/// Why a head was not read.
#[derive(Debug)]
pub enum HeadError {
    /// It breaks a rule.
    Bad,
    TooLong,
    Io(io::Error),
}

impl Head {
    /// Reads a head from `from`, and not one byte after it.
    pub fn read(from: &mut impl Read) -> Result<Self, HeadError> {
        // One byte at a time: `from` keeps a buffer, and what follows the head belongs to the body.
        let mut bytes = Vec::with_capacity(512);
        while !bytes.ends_with(b"\r\n\r\n") {
            if bytes.len() == MAX_HEAD {
                return Err(HeadError::TooLong);
            }
            let mut b = [0];
            from.read_exact(&mut b).map_err(HeadError::Io)?;
            bytes.push(b[0]);
        }
        Self::parse(&bytes[..bytes.len() - 4]).ok_or(HeadError::Bad)
    }

    /// Takes a head apart, without the empty line at its end.
    fn parse(bytes: &[u8]) -> Option<Self> {
        // Visible ASCII and spaces only, so no line ends in a way that another reader sees and this one
        // doesn't.
        let text = std::str::from_utf8(bytes).ok()?;
        let mut lines = text.split("\r\n");
        let plain = |l: &str| l.bytes().all(|b| (b' '..=b'~').contains(&b));
        let first = lines
            .next()
            .filter(|l| !l.is_empty() && plain(l))?
            .to_string();
        let mut headers = Vec::new();
        for line in lines {
            let (name, value) = line.split_once(':').filter(|_| plain(line))?;
            let token = |b: u8| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b);
            if name.is_empty() || !name.bytes().all(token) || headers.len() == MAX_HEADERS {
                return None;
            }
            headers.push((
                name.to_ascii_lowercase(),
                value.trim_matches(' ').to_string(),
            ));
        }
        Some(Self { first, headers })
    }

    /// Returns header `name`, given in small letters. Fails if it is there twice, because then two
    /// readers could each believe another one.
    pub fn one(&self, name: &str) -> Result<Option<&str>, HeadError> {
        let mut all = self.headers.iter().filter(|(n, _)| n == name);
        match (all.next(), all.next()) {
            (_, Some(_)) => Err(HeadError::Bad),
            (h, None) => Ok(h.map(|(_, v)| v.as_str())),
        }
    }

    /// Returns how the length of the body is given.
    pub fn length(&self) -> Result<Length, HeadError> {
        match (self.one("content-length")?, self.one("transfer-encoding")?) {
            (Some(_), Some(_)) => Err(HeadError::Bad),
            (None, Some(t)) if t.eq_ignore_ascii_case("chunked") => Ok(Length::Chunked),
            (None, Some(_)) => Err(HeadError::Bad),
            (None, None) => Ok(Length::None),
            (Some(n), None) => {
                let digits = (1..=15).contains(&n.len()) && n.bytes().all(|b| b.is_ascii_digit());
                let n = digits.then(|| n.parse().ok()).flatten();
                n.map(Length::Bytes).ok_or(HeadError::Bad)
            }
        }
    }
}

/// How the length of a body is given.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Length {
    /// There is no body in a request. In an answer it lasts until the connection ends.
    None,
    Bytes(u64),
    Chunked,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(s: &str) -> Result<Head, HeadError> {
        Head::read(&mut s.as_bytes())
    }

    #[test]
    fn a_head_is_read_and_nothing_after_it() {
        let mut from = &b"GET / HTTP/1.1\r\nHost:  a \r\nX-Y: b:c\r\n\r\nrest"[..];
        let h = Head::read(&mut from).unwrap();
        assert_eq!((h.first.as_str(), from), ("GET / HTTP/1.1", &b"rest"[..]));
        assert_eq!(h.one("host").unwrap(), Some("a"));
        assert_eq!(h.one("x-y").unwrap(), Some("b:c"));
        assert_eq!(h.one("none").unwrap(), None);
    }

    #[test]
    fn what_can_be_read_in_two_ways_is_refused() {
        for bad in [
            "\r\n\r\n",
            "A\nB: c\r\n\r\n",
            "A\r\nB: c\n d\r\n\r\n",
            "A\r\n B: folded\r\n\r\n",
            "A\r\nB : space\r\n\r\n",
            "A\r\nno colon\r\n\r\n",
            "A\r\n: no name\r\n\r\n",
            "A\r\nB: \0\r\n\r\n",
            "A\r\nB: \t\r\n\r\n",
            "A\r\nB: ü\r\n\r\n",
        ] {
            assert!(matches!(read(bad), Err(HeadError::Bad)), "{bad:?}");
        }
        let long = format!("A\r\nB: {}\r\n\r\n", "x".repeat(MAX_HEAD));
        assert!(matches!(read(&long), Err(HeadError::TooLong)));
        let many = format!("A\r\n{}\r\n", "B: c\r\n".repeat(MAX_HEADERS + 1));
        assert!(matches!(read(&many), Err(HeadError::Bad)));
        assert!(matches!(read("A\r\nB: c\r\n"), Err(HeadError::Io(_))));
    }

    #[test]
    fn a_length_is_given_in_one_way_only() {
        let of = |h: &str| read(&format!("A\r\n{h}\r\n")).unwrap().length();
        assert_eq!(of("Content-Length: 12\r\n").unwrap(), Length::Bytes(12));
        assert_eq!(
            of("Transfer-Encoding: Chunked\r\n").unwrap(),
            Length::Chunked
        );
        assert_eq!(of("").unwrap(), Length::None);
        for bad in [
            "Content-Length: 1\r\nTransfer-Encoding: chunked\r\n",
            "Content-Length: 1\r\nContent-Length: 1\r\n",
            "Content-Length: +1\r\n",
            "Content-Length: 1, 1\r\n",
            "Content-Length: 0x1\r\n",
            "Content-Length:\r\n",
            "Content-Length: 9999999999999999\r\n",
            "Transfer-Encoding: gzip, chunked\r\n",
            "Transfer-Encoding: identity\r\n",
        ] {
            assert!(of(bad).is_err(), "{bad:?}");
        }
    }
}
