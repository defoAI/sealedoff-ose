// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Takes a request of Git in a Space apart. Only four exist.
//!
//! Where it fits: `gate.rs` reads each connection's one request with it. What is not one of the four, or
//! not for the Space's own project, never leads to a connection to GitHub.

use crate::head::{Head, HeadError, Length};
use crate::message::{Repo, Why};

/// Which of Git's two services is meant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Service {
    /// `git-upload-pack`: the project is fetched.
    Fetch,
    /// `git-receive-pack`: something is pushed.
    Push,
}

impl Service {
    pub fn name(self) -> &'static str {
        match self {
            Service::Fetch => "git-upload-pack",
            Service::Push => "git-receive-pack",
        }
    }
}

/// A request of Git, with everything that is taken from it. Nothing else of it is passed on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    pub service: Service,
    /// Whether it only asks which branches there are. Otherwise it is the fetch or the push itself, and
    /// has a body.
    pub asks: bool,
    pub length: Length,
    /// The body is packed with gzip, as Git does with a long list of what it has.
    pub gzip: bool,
    /// Git asked for version 2 of its protocol.
    pub version2: bool,
    /// The other side waits for a word before it sends the body.
    pub waits: bool,
}

impl Request {
    /// Reads the request in `head`, which must be for `repo`.
    pub fn read(head: &Head, repo: &Repo) -> Result<Self, Why> {
        let bad = |_: HeadError| Why::NotGit;
        let mut parts = head.first.split(' ');
        let (method, target, version) = (parts.next(), parts.next(), parts.next());
        let (Some(method), Some(target), Some("HTTP/1.1"), None) =
            (method, target, version, parts.next())
        else {
            return Err(Why::NotGit);
        };
        let rest = repo.rest(target).ok_or(Why::AnotherProject)?;
        let (service, asks) = match (method, rest) {
            ("GET", "info/refs?service=git-upload-pack") => (Service::Fetch, true),
            ("GET", "info/refs?service=git-receive-pack") => (Service::Push, true),
            ("POST", "git-upload-pack") => (Service::Fetch, false),
            ("POST", "git-receive-pack") => (Service::Push, false),
            _ => return Err(Why::NotGit),
        };
        let length = head.length().map_err(bad)?;
        let fits = match length {
            Length::None | Length::Bytes(0) => asks,
            Length::Bytes(_) | Length::Chunked => !asks,
        };
        let gzip = match head.one("content-encoding").map_err(bad)? {
            None => false,
            // The list of a push has to be read, and Git never packs it.
            Some(e) if e.eq_ignore_ascii_case("gzip") && service == Service::Fetch && !asks => true,
            Some(_) => return Err(Why::NotGit),
        };
        let version2 = match head.one("git-protocol").map_err(bad)? {
            None | Some("version=0" | "version=1") => false,
            Some("version=2") => true,
            Some(_) => return Err(Why::NotGit),
        };
        let waits = match head.one("expect").map_err(bad)? {
            None => false,
            Some(e) if e.eq_ignore_ascii_case("100-continue") => true,
            Some(_) => return Err(Why::NotGit),
        };
        fits.then_some(Self {
            service,
            asks,
            length,
            gzip,
            version2,
            waits,
        })
        .ok_or(Why::NotGit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(first: &str, headers: &str) -> Result<Request, Why> {
        let text = format!("{first}\r\n{headers}\r\n");
        let head = Head::read(&mut text.as_bytes()).expect("a head");
        Request::read(&head, &Repo::new("me", "app").unwrap())
    }

    #[test]
    fn the_four_requests_of_git_are_read() {
        for (first, service, asks) in [
            (
                "GET /me/app.git/info/refs?service=git-upload-pack HTTP/1.1",
                Service::Fetch,
                true,
            ),
            (
                "GET /Me/App/info/refs?service=git-receive-pack HTTP/1.1",
                Service::Push,
                true,
            ),
            (
                "POST /me/app.git/git-upload-pack HTTP/1.1",
                Service::Fetch,
                false,
            ),
            (
                "POST /me/app/git-receive-pack HTTP/1.1",
                Service::Push,
                false,
            ),
        ] {
            let r = read(first, if asks { "" } else { "Content-Length: 4\r\n" }).unwrap();
            assert_eq!((r.service, r.asks), (service, asks), "{first}");
        }
    }

    #[test]
    fn every_other_request_is_refused() {
        for (first, why) in [
            (
                "GET /me/other.git/info/refs?service=git-upload-pack HTTP/1.1",
                Why::AnotherProject,
            ),
            (
                "GET /me/app.git/../other/info/refs?service=git-upload-pack HTTP/1.1",
                Why::NotGit,
            ),
            (
                "GET /me/%2e%2e/info/refs?service=git-upload-pack HTTP/1.1",
                Why::AnotherProject,
            ),
            (
                "GET https://github.com/me/app/info/refs?service=git-upload-pack HTTP/1.1",
                Why::AnotherProject,
            ),
            ("GET /me/app.git/info/refs HTTP/1.1", Why::NotGit),
            (
                "GET /me/app.git/info/refs?service=git-upload-pack&x=1 HTTP/1.1",
                Why::NotGit,
            ),
            (
                "GET /me/app.git/info/refs?service=git-upload-archive HTTP/1.1",
                Why::NotGit,
            ),
            ("GET /me/app.git/info/lfs/objects HTTP/1.1", Why::NotGit),
            ("GET /me/app.git/HEAD HTTP/1.1", Why::NotGit),
            (
                "HEAD /me/app.git/info/refs?service=git-upload-pack HTTP/1.1",
                Why::NotGit,
            ),
            ("DELETE /me/app.git/git-receive-pack HTTP/1.1", Why::NotGit),
            (
                "GET /me/app.git/info/refs?service=git-upload-pack HTTP/1.0",
                Why::NotGit,
            ),
            (
                "GET  /me/app.git/info/refs?service=git-upload-pack HTTP/1.1",
                Why::NotGit,
            ),
            (
                "GET /me/app.git/info/refs?service=git-upload-pack HTTP/1.1 x",
                Why::NotGit,
            ),
            ("CONNECT github.com:443 HTTP/1.1", Why::AnotherProject),
        ] {
            assert_eq!(read(first, ""), Err(why), "{first}");
        }
    }

    #[test]
    fn a_header_that_could_change_the_meaning_is_refused() {
        let ask = "GET /me/app.git/info/refs?service=git-upload-pack HTTP/1.1";
        let (fetch, push) = (
            "POST /me/app/git-upload-pack HTTP/1.1",
            "POST /me/app/git-receive-pack HTTP/1.1",
        );
        for (first, h) in [
            (ask, "Content-Length: 5\r\n"),
            (ask, "Transfer-Encoding: chunked\r\n"),
            (fetch, ""),
            (fetch, "Content-Length: 4\r\nTransfer-Encoding: chunked\r\n"),
            (fetch, "Content-Length: 4\r\nContent-Encoding: br\r\n"),
            (push, "Content-Length: 4\r\nContent-Encoding: gzip\r\n"),
            (fetch, "Content-Length: 4\r\nGit-Protocol: version=2:x\r\n"),
            (fetch, "Content-Length: 4\r\nExpect: x\r\n"),
        ] {
            assert_eq!(read(first, h), Err(Why::NotGit), "{first} {h:?}");
        }
        let r = read(fetch, "Transfer-Encoding: chunked\r\nContent-Encoding: gzip\r\nGit-Protocol: version=2\r\nExpect: 100-continue\r\nAuthorization: Basic x\r\nCookie: y\r\n").unwrap();
        assert!(
            r.gzip && r.version2 && r.waits,
            "what is not known is ignored, and never passed on"
        );
    }
}
