// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Carries one request of a Space to GitHub and the answer back.
//!
//! How it works:
//! 1. The Space's request is read and checked. If it isn't let through, the Space gets a line that says
//!    why, and GitHub is not even connected to.
//! 2. A new request is written to GitHub: its path from the engine's own record, our headers, the key.
//! 3. Only the body of a good answer, of exactly the kind that belongs to the request, goes back. An
//!    error page or a redirect never does: it could have something in it that is not for the Space.
//! 4. The connection ends. A second request on it is never read.
//!
//! Where it fits: `crates/git-macos` calls [`carry`] with the Space's connection and an encrypted one to
//! GitHub. The time limits are the connections' own.

use crate::body::{Body, Chunks};
use crate::commands::{Push, PushError, Report};
use crate::head::{Head, HeadError, Length};
use crate::message::{Answer, Job, Why};
use crate::request::{Request, Service};
use std::io::{self, BufReader, BufWriter, Read, Write};

/// How much is carried at once.
const PIECE: usize = 32 * 1024;
/// The longest body of a fetch: the list of what Git has already.
const MAX_FETCH: u64 = 32 << 20;
/// The largest push. GitHub itself takes 2 GB.
const MAX_PUSH: u64 = 2 << 30;

/// Reads the one request on `space` and carries it out. `github` is called only for a request that is let
/// through, and returns the encrypted connection to GitHub.
pub fn carry<S: Read + Write, G: Read + Write>(
    space: S,
    github: impl FnOnce() -> io::Result<G>,
    job: &Job,
) -> Answer {
    let mut space = BufReader::new(space);
    let end = serve(&mut space, github, job);
    let (status, says) = match &end {
        Ok(changes) => return Answer::Done(changes.clone()),
        // The answer had begun. The Space sees that it was cut short.
        Err(End::Begun) => return Answer::Broken,
        Err(End::With(Answer::Refused(w))) => ("403 Forbidden", w.says()),
        Err(End::With(Answer::KeyRefused)) => (
            "403 Forbidden",
            "GitHub asks for a new sign-in. SealedOff shows it on this Space's page.",
        ),
        Err(End::With(Answer::NotAllowed)) => (
            "403 Forbidden",
            "GitHub doesn't let SealedOff do this with the project.",
        ),
        Err(End::With(_)) => ("502 Bad Gateway", "GitHub can't be reached right now."),
    };
    let _ = refuse(space.get_mut(), status, says);
    match end {
        Err(End::With(a)) => a,
        _ => Answer::Broken,
    }
}

/// Why a request ended without its answer.
enum End {
    /// Nothing was written to the Space yet, so it can be told.
    With(Answer),
    /// The answer had begun already.
    Begun,
}

impl From<Why> for End {
    fn from(w: Why) -> Self {
        End::With(Answer::Refused(w))
    }
}

/// Anything that breaks before the answer began.
fn broken<E>(_: E) -> End {
    End::With(Answer::Broken)
}

/// Writes an answer of our own. Git shows its text to the user.
fn refuse(to: &mut impl Write, status: &str, says: &str) -> io::Result<()> {
    write!(
        to,
        "HTTP/1.1 {status}\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{says}\n",
        says.len() + 1
    )?;
    to.flush()
}

fn serve<S: Read + Write, G: Read + Write>(
    space: &mut BufReader<S>,
    github: impl FnOnce() -> io::Result<G>,
    job: &Job,
) -> Result<Vec<crate::commands::Change>, End> {
    let head = Head::read(space).map_err(|e| match e {
        HeadError::Io(_) => broken(()),
        HeadError::Bad => Why::NotGit.into(),
        HeadError::TooLong => Why::TooMuch.into(),
    })?;
    let request = Request::read(&head, &job.repo)?;
    let most = match request.service {
        Service::Fetch => MAX_FETCH,
        Service::Push => MAX_PUSH,
    };
    if matches!(request.length, Length::Bytes(n) if n > most) {
        return Err(Why::TooMuch.into());
    }
    if request.waits {
        let to = space.get_mut();
        to.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
            .and_then(|()| to.flush())
            .map_err(broken)?;
    }
    // What a push changes is known before anything goes to GitHub.
    let mut body = Body::new(&mut *space, request.length, false).take(most + 1);
    let push = match (request.service, request.asks) {
        (Service::Push, false) => Some(Push::read(&mut body).map_err(|e| match e {
            PushError::Refused(w) => w.into(),
            PushError::Io(_) => broken(()),
        })?),
        _ => None,
    };

    let mut github = BufReader::new(github().map_err(broken)?);
    let sent = send(&mut github, &request, job, push.as_ref(), &mut body);
    let too_much = body.limit() == 0;
    if too_much {
        return Err(Why::TooMuch.into());
    }
    // GitHub may answer and stop reading before it has everything, so what it says counts even if
    // sending broke.
    let answer = match (Head::read(&mut github), sent) {
        (Ok(a), _) => a,
        _ => return Err(End::With(Answer::Broken)),
    };
    let mut first = answer.first.splitn(3, ' ');
    let kind = match (request.asks, request.service.name()) {
        (true, s) => format!("application/x-{s}-advertisement"),
        (false, s) => format!("application/x-{s}-result"),
    };
    match (first.next(), first.next()) {
        (Some("HTTP/1.1"), Some("200")) => {}
        (Some("HTTP/1.1"), Some("401")) => return Err(End::With(Answer::KeyRefused)),
        (Some("HTTP/1.1"), Some("403" | "404")) => return Err(End::With(Answer::NotAllowed)),
        _ => return Err(End::With(Answer::Broken)),
    }
    let length = answer.length().map_err(broken)?;
    let encoded = answer.one("content-encoding").map_err(broken)?.is_some();
    if answer.one("content-type").map_err(broken)? != Some(&kind) || encoded {
        return Err(End::With(Answer::Broken));
    }

    let mut from = Body::new(github, length, true);
    let mut report = Report::default();
    let watch = push.is_some();
    let done = answer_with(space.get_mut(), &kind, &mut from, |b| {
        if watch {
            report.see(b);
        }
    });
    done.map_err(|_| End::Begun)?;
    Ok(push.map(|p| report.accepted(p.changes)).unwrap_or_default())
}

/// Writes the request to GitHub anew, with the key, and then its body.
fn send(
    github: &mut BufReader<impl Read + Write>,
    request: &Request,
    job: &Job,
    push: Option<&Push>,
    body: &mut impl Read,
) -> io::Result<()> {
    let mut to = BufWriter::with_capacity(PIECE, github.get_mut());
    let (service, path) = (request.service.name(), job.repo.path());
    match request.asks {
        true => write!(to, "GET {path}/info/refs?service={service} HTTP/1.1\r\n")?,
        false => write!(to, "POST {path}/{service} HTTP/1.1\r\n")?,
    }
    // GitHub answers Git only if the name begins like Git's.
    to.write_all(
        b"Host: github.com\r\nUser-Agent: git/2 SealedOff\r\nAccept: */*\r\nConnection: close\r\n",
    )?;
    to.write_all(b"Authorization: Basic ")?;
    to.write_all(job.key.header().as_bytes())?;
    to.write_all(b"\r\n")?;
    if request.version2 {
        to.write_all(b"Git-Protocol: version=2\r\n")?;
    }
    if request.asks {
        to.write_all(b"\r\n")?;
        return to.flush();
    }
    if request.gzip {
        to.write_all(b"Content-Encoding: gzip\r\n")?;
    }
    write!(
        to,
        "Content-Type: application/x-{service}-request\r\nTransfer-Encoding: chunked\r\n\r\n"
    )?;
    let mut to = Chunks(to);
    if let Some(p) = push {
        to.write_all(&p.bytes)?;
    }
    copy(body, &mut to, |_| ())?;
    to.end()
}

/// Writes a good answer to the Space: our own head, and GitHub's body.
fn answer_with(
    space: &mut impl Write,
    kind: &str,
    from: &mut impl Read,
    see: impl FnMut(&[u8]),
) -> io::Result<()> {
    write!(space, "HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nCache-Control: no-cache\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n")?;
    let mut to = Chunks(&mut *space);
    copy(from, &mut to, see)?;
    to.end()
}

/// Carries everything from `from` to `to`, piece by piece, and shows each piece to `see`.
fn copy(from: &mut impl Read, to: &mut impl Write, mut see: impl FnMut(&[u8])) -> io::Result<()> {
    let mut piece = vec![0; PIECE];
    loop {
        match from.read(&mut piece)? {
            0 => return Ok(()),
            n => {
                see(&piece[..n]);
                to.write_all(&piece[..n])?;
                to.flush()?;
            }
        }
    }
}
