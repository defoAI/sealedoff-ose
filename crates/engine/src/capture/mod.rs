// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Captures what a Space sends and gets, when the user asks for it.
//!
//! A capture shows where a Space connects, what was let out and what was stopped, and by which
//! firewall. It is made on the Mac's side of the Space's network link, so neither the Space nor an
//! appliance can see or change it.
//!
//! What always holds:
//! - It is started by the user for one Space, with a time after which it ends. None of that can be
//!   changed while it runs.
//! - The windows of the Space say so on their frame while it runs.
//! - It is in memory only, until the user saves it to a file. It goes when it is cleared, when all
//!   Spaces are locked and when SealedOff quits.
//! - Starting one and saving one are noted in the Audit log.
//!
//! The files beside this one:
//! - `watch.rs`: follows the link and says what became of each connection.
//! - `file.rs`: writes a capture as a file that Wireshark opens.
//!
//! Where it fits:
//! - Called by `crates/host/src/engine/firewall.rs` and `crates/cli/src/firewall.rs`. An assistant
//!   can neither start a capture nor read one.
//! - `packets.rs` is the older record of a Space's packets, written to a file as they come.

mod file;
mod watch;

use crate::{EngineError, SpaceManager};
use sealedoff_policy::Endpoint;
use serde::Serialize;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
pub use watch::{Line, Outcome, Watch, What, RECENT};

/// The most bytes of frames that a capture holds: 64 MB. It is in memory.
pub const MAX_BYTES: usize = 64 << 20;
/// How long a capture may run: an hour.
pub const MAX_SECS: u32 = 3600;
/// The most lines a capture has.
pub const MAX_LINES: usize = 20_000;
/// The most captures there are at once, running or kept.
pub const MAX_CAPTURES: usize = 4;

/// Why a capture ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Ended {
    /// The user stopped it.
    Stopped,
    /// Its time was over.
    Time,
    /// It reached [`MAX_BYTES`] or [`MAX_LINES`].
    Full,
    /// The Space stopped.
    SpaceStopped,
}

/// One frame, as it is kept.
#[derive(Debug)]
struct Kept {
    /// When it passed, in microseconds since 1970.
    at: u64,
    /// Whether the Space sent it.
    sent: bool,
    /// The line it belongs to.
    line: Option<usize>,
    /// Where its bytes begin and end.
    from: usize,
    to: usize,
}

/// A capture: its lines, and the frames.
#[derive(Debug)]
pub struct Capture {
    /// When it started, in seconds since 1970, and by the clock that measures its time.
    started: u64,
    since: Instant,
    /// After how many seconds it ends.
    secs: u32,
    /// Whether only what was stopped is kept.
    stopped_only: bool,
    ended: Option<Ended>,
    /// How long it ran, once it has ended.
    ran: Duration,
    lines: Vec<Line>,
    frames: Vec<Kept>,
    bytes: Vec<u8>,
}

/// A capture as the screen shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CaptureView {
    pub space: String,
    pub started: u64,
    /// For how many seconds it has run, and after how many it ends.
    pub ran: u64,
    pub secs: u32,
    pub stopped_only: bool,
    pub ended: Option<Ended>,
    pub bytes: u64,
    /// How many lines it has, of which `lines` may hold only the last.
    pub count: usize,
    pub lines: Vec<Line>,
}

impl Capture {
    fn new(secs: u32, stopped_only: bool) -> Self {
        Capture {
            started: crate::now(),
            since: Instant::now(),
            secs,
            stopped_only,
            ended: None,
            ran: Duration::ZERO,
            lines: Vec::new(),
            frames: Vec::new(),
            bytes: Vec::new(),
        }
    }

    /// Returns whether it is still running, and ends it if its time is over.
    fn runs(&mut self) -> bool {
        if self.ended.is_none() && self.since.elapsed() >= Duration::from_secs(self.secs.into()) {
            self.end(Ended::Time);
        }
        self.ended.is_none()
    }

    /// Ends it. Only the first reason is kept.
    fn end(&mut self, why: Ended) {
        if self.ended.is_none() {
            self.ended = Some(why);
            self.ran = self.since.elapsed();
        }
    }

    /// Adds a line, and returns its number.
    fn line(&mut self, l: Line) -> Option<usize> {
        if self.lines.len() >= MAX_LINES {
            self.end(Ended::Full);
            return None;
        }
        self.lines.push(l);
        Some(self.lines.len() - 1)
    }

    /// Changes line `i`, and returns its number.
    fn change(&mut self, i: usize, f: impl FnOnce(&mut Line)) -> Option<usize> {
        f(self.lines.get_mut(i)?);
        Some(i)
    }

    /// Keeps a frame that belongs to line `of`, if it belongs to one.
    fn frame(&mut self, frame: &[u8], sent: bool, of: Option<usize>) {
        // Of a connection that was let out, a capture of what was stopped keeps nothing. What was
        // kept before that was known is left out of the file.
        let let_out = of
            .and_then(|i| self.lines.get(i))
            .is_some_and(|l| l.outcome == Outcome::LetOut);
        if self.stopped_only && (let_out || of.is_none()) {
            return;
        }
        if self.bytes.len() + frame.len() > MAX_BYTES {
            return self.end(Ended::Full);
        }
        let from = self.bytes.len();
        self.bytes.extend_from_slice(frame);
        self.frames.push(Kept {
            at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_micros() as u64),
            sent,
            line: of,
            from,
            to: self.bytes.len(),
        });
    }

    /// Returns whether line `l` is one that this capture is for.
    fn wants(&self, l: &Line) -> bool {
        !self.stopped_only || l.outcome != Outcome::LetOut
    }

    /// Returns it as the screen shows it, with its last `most` lines, the newest first.
    fn view(&mut self, space: &str, most: usize) -> CaptureView {
        let ran = match self.runs() {
            true => self.since.elapsed(),
            false => self.ran,
        };
        let wanted = || self.lines.iter().filter(|l| self.wants(l));
        CaptureView {
            space: space.into(),
            started: self.started,
            ran: ran.as_secs(),
            secs: self.secs,
            stopped_only: self.stopped_only,
            ended: self.ended,
            bytes: self.bytes.len() as u64,
            count: wanted().count(),
            lines: wanted().rev().take(most).cloned().collect(),
        }
    }
}

/// Does `f` with a capture, whatever became of the thread that used it last.
fn with<T>(c: &Mutex<Capture>, f: impl FnOnce(&mut Capture) -> T) -> T {
    f(&mut c.lock().unwrap_or_else(|e| e.into_inner()))
}

impl SpaceManager {
    /// Starts a capture of Space `id`, which ends by itself after `secs` seconds. With
    /// `stopped_only`, only what does not get out is kept. An earlier capture of the Space is
    /// replaced, unless it is still running. Fails for a throwaway, because nothing about one is
    /// kept.
    pub fn start_capture(
        &mut self,
        id: &str,
        secs: u32,
        stopped_only: bool,
    ) -> Result<(), EngineError> {
        self.require_terms()?;
        let r = self.record(id)?;
        if r.throwaway {
            return Err(EngineError::NeverRecorded);
        }
        let name = r.name.clone();
        let net = self.running.get(id).and_then(|x| x.net.clone());
        let net = net.ok_or(EngineError::NoNetwork(name))?;
        if self.captured(id) {
            return Err(EngineError::Recording);
        }
        self.captures.remove(id);
        if self.captures.len() >= MAX_CAPTURES {
            return Err(EngineError::TooMany("captures"));
        }
        let c = Arc::new(Mutex::new(Capture::new(
            secs.clamp(1, MAX_SECS),
            stopped_only,
        )));
        net.watch
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .capture(Some(c.clone()));
        self.captures.insert(id.into(), c);
        let me = Endpoint::Space(id.into());
        self.note_or_say("feed.net.recording", me, Endpoint::Mac, None, None);
        Ok(())
    }

    /// Returns whether a capture of Space `id` is running, which its windows show.
    pub fn captured(&self, id: &str) -> bool {
        self.captures
            .get(id)
            .is_some_and(|c| with(c, Capture::runs))
    }

    /// Stops the capture of Space `id`. What it holds stays until it is cleared.
    pub fn stop_capture(&mut self, id: &str) {
        self.end_capture(id, Ended::Stopped);
    }

    /// Ends the capture of Space `id`, for the reason given.
    pub(crate) fn end_capture(&self, id: &str, why: Ended) {
        if let Some(c) = self.captures.get(id) {
            with(c, |c| {
                // Its time may have been over before.
                c.runs();
                c.end(why);
            });
        }
    }

    /// Returns the capture of Space `id`, running or ended, with its last `most` lines.
    pub fn capture(&self, id: &str, most: usize) -> Option<CaptureView> {
        self.captures.get(id).map(|c| with(c, |c| c.view(id, most)))
    }

    /// Throws the capture of Space `id` away. A running one ends.
    pub fn clear_capture(&mut self, id: &str) {
        if let Some(net) = self.running.get(id).and_then(|x| x.net.as_ref()) {
            net.watch
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .capture(None);
        }
        self.captures.remove(id);
    }

    /// Throws every capture away, because all Spaces are locked.
    pub(crate) fn clear_captures(&mut self) {
        for id in self.captures.keys().cloned().collect::<Vec<_>>() {
            self.clear_capture(&id);
        }
    }

    /// Writes the capture of Space `id` to `path`, a new file that Wireshark opens. With
    /// `headers_only`, the content of connections is left out. The file is an ordinary one: every
    /// program of this Mac's user can read it. That it was saved is noted in the feed.
    pub fn save_capture(
        &mut self,
        id: &str,
        path: &Path,
        headers_only: bool,
    ) -> Result<(), EngineError> {
        self.record(id)?;
        let c = self.captures.get(id).ok_or(EngineError::NoCapture)?;
        with(c, |c| file::write(c, path, headers_only))?;
        let me = Endpoint::Space(id.into());
        self.note_or_say("feed.net.saved", me, Endpoint::Mac, None, None);
        Ok(())
    }

    /// Returns what Space `id` was refused last, the newest at the end. It is in memory only, and
    /// goes when the Space stops.
    pub fn stopped_last(&self, id: &str) -> Vec<Line> {
        let net = self.running.get(id).and_then(|x| x.net.as_ref());
        net.map(|n| n.watch.lock().unwrap_or_else(|e| e.into_inner()).recent())
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::firewall::{typed, Action, Reach, Rule, Rules};
    use sealedoff_netbroker::{dns, GATEWAY, GUEST};
    use std::net::{Ipv4Addr, SocketAddrV4};

    const SITE: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 7);
    const SYN: u8 = 2;
    const RST: u8 = 4;
    const ACK: u8 = 16;

    /// Makes a frame with an IPv4 packet of protocol `proto`.
    fn ip(proto: u8, from: Ipv4Addr, to: Ipv4Addr, l4: &[u8]) -> Vec<u8> {
        let mut f = vec![0u8; 12];
        f.extend([8, 0, 0x45, 0]);
        f.extend(((20 + l4.len()) as u16).to_be_bytes());
        f.extend([0, 0, 0, 0, 64, proto, 0, 0]);
        f.extend(from.octets());
        f.extend(to.octets());
        f.extend(l4);
        f
    }

    fn tcp(from: SocketAddrV4, to: SocketAddrV4, flags: u8, content: &[u8]) -> Vec<u8> {
        let mut p = from.port().to_be_bytes().to_vec();
        p.extend(to.port().to_be_bytes());
        p.extend([0; 8]);
        p.extend([5 << 4, flags, 0, 0, 0, 0, 0, 0]);
        p.extend(content);
        ip(6, *from.ip(), *to.ip(), &p)
    }

    fn udp(from: SocketAddrV4, to: SocketAddrV4, content: &[u8]) -> Vec<u8> {
        let mut p = from.port().to_be_bytes().to_vec();
        p.extend(to.port().to_be_bytes());
        p.extend(((8 + content.len()) as u16).to_be_bytes());
        p.extend([0, 0]);
        p.extend(content);
        ip(17, *from.ip(), *to.ip(), &p)
    }

    /// A Space's link that is watched, with the answers of whatever is behind it made up.
    struct Link {
        w: Watch,
        c: Arc<Mutex<Capture>>,
        port: u16,
    }

    impl Link {
        fn new(stopped_only: bool) -> Link {
            let mut w = Watch::default();
            let mut r = Rules::new(Reach::Listed);
            r.allow = vec!["client.example".into()];
            let rule = |id, action, (to, ports): (_, _)| Rule {
                id,
                action,
                to,
                ports,
                note: String::new(),
                on: true,
            };
            r.rules = vec![
                rule(
                    7,
                    Action::Block,
                    typed::rule("client.example", "25").unwrap(),
                ),
                rule(
                    8,
                    Action::Allow,
                    typed::rule("203.0.113.0/24", "80-9999").unwrap(),
                ),
            ];
            w.set_rules(r);
            let c = Arc::new(Mutex::new(Capture::new(60, stopped_only)));
            w.capture(Some(c.clone()));
            Link { w, c, port: 40000 }
        }

        fn look_up(&mut self, name: &str, ips: &[Ipv4Addr], exists: bool) {
            self.port += 1;
            let (me, dns) = (
                SocketAddrV4::new(GUEST, self.port),
                SocketAddrV4::new(GATEWAY, 53),
            );
            let q = dns::query_a(name, self.port);
            self.w.sent(&udp(me, dns, &q));
            let a = dns::respond(&dns::parse(&q).unwrap(), ips, exists);
            self.w.got(&udp(dns, me, &a));
        }

        /// Opens a connection that is accepted or refused, and sends content both ways if it opens.
        fn connect(&mut self, to: Ipv4Addr, port: u16, accepted: bool) {
            self.port += 1;
            let (me, to) = (
                SocketAddrV4::new(GUEST, self.port),
                SocketAddrV4::new(to, port),
            );
            self.w.sent(&tcp(me, to, SYN, b""));
            self.w.sent(&tcp(me, to, SYN, b""));
            if accepted {
                self.w.got(&tcp(to, me, SYN | ACK, b""));
                self.w.sent(&tcp(me, to, ACK, b"a secret"));
                self.w.got(&tcp(to, me, ACK, b"an answer of 22 bytes!"));
            } else {
                self.w.got(&tcp(to, me, RST | ACK, b""));
            }
        }

        fn view(&self) -> CaptureView {
            with(&self.c, |c| c.view("work", 100))
        }
    }

    #[test]
    fn a_line_says_what_became_of_it_and_what_stopped_it() {
        let mut l = Link::new(false);
        l.look_up("git.client.example", &[SITE], true);
        l.connect(SITE, 443, true);
        l.connect(SITE, 25, false);
        l.look_up("tracker.example.net", &[], false);
        l.w.sent(&udp(
            SocketAddrV4::new(GUEST, 5000),
            SocketAddrV4::new(SITE, 443),
            b"quic",
        ));
        let mut v = l.view();
        v.lines.reverse();
        assert_eq!((v.count, v.ended), (4, None));
        let [out, stopped, name, quic] = &v.lines[..] else {
            panic!("{:#?}", v.lines)
        };
        assert_eq!(out.name.as_deref(), Some("git.client.example"));
        assert_eq!((out.outcome, out.up, out.down), (Outcome::LetOut, 8, 22));
        assert_eq!(
            (stopped.outcome, stopped.port),
            (Outcome::Stopped, Some(25))
        );
        let by = stopped.by.as_ref().unwrap();
        assert_eq!((by.what, by.rule), ("rule", Some(7)));
        assert_eq!((name.what, name.outcome), (What::Lookup, Outcome::Stopped));
        assert_eq!(name.name.as_deref(), Some("tracker.example.net"));
        assert_eq!(name.by.as_ref().unwrap().rule, None, "the starting point");
        assert_eq!((quic.what, quic.outcome), (What::Packet, Outcome::Stopped));
        assert_eq!(
            l.w.recent().len(),
            3,
            "what was stopped is kept without a capture"
        );
        l.look_up("tracker.example.net", &[], false);
        assert_eq!(l.w.recent().last().unwrap().again, 1);
    }

    /// Reads the frames of a pcapng file: how long each was, what is kept, and its comment.
    fn read(path: &Path) -> Vec<(usize, Vec<u8>, Option<String>)> {
        let b = std::fs::read(path).unwrap();
        let n = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap()) as usize;
        let (mut at, mut out) = (0, Vec::new());
        while at < b.len() {
            let len = n(at + 4);
            assert_eq!(len % 4, 0);
            assert_eq!(n(at + len - 4), len, "the length stands at both ends");
            if n(at) == 1 {
                assert!(n(at + 12) >= 65536, "tcpdump opens no frame that is longer");
            }
            if n(at) == 6 {
                let kept = n(at + 20);
                let frame = b[at + 28..at + 28 + kept].to_vec();
                let mut o = at + 28 + kept.next_multiple_of(4);
                let mut said = None;
                while o < at + len - 4 {
                    let (k, l) = (n(o) & 0xffff, n(o) >> 16);
                    if k == 1 {
                        said = Some(String::from_utf8(b[o + 4..o + 4 + l].to_vec()).unwrap());
                    }
                    o += 4 + l.next_multiple_of(4);
                }
                out.push((n(at + 24), frame, said));
            }
            at += len;
        }
        out
    }

    #[test]
    fn a_saved_capture_has_the_answers_and_without_content_no_content() {
        let d = tempfile::tempdir().unwrap();
        let mut l = Link::new(false);
        l.look_up("git.client.example", &[SITE], true);
        l.connect(SITE, 443, true);
        l.connect(SITE, 25, false);
        let has = |frames: &[(usize, Vec<u8>, Option<String>)], what: &[u8]| {
            frames
                .iter()
                .any(|f| f.1.windows(what.len()).any(|w| w == what))
        };
        let (all, heads) = (d.path().join("all"), d.path().join("heads"));
        with(&l.c, |c| file::write(c, &all, false)).unwrap();
        with(&l.c, |c| file::write(c, &heads, true)).unwrap();
        let (all, heads) = (read(&all), read(&heads));
        assert_eq!((all.len(), heads.len()), (10, 10));
        assert!(has(&all, b"a secret") && !has(&heads, b"a secret"));
        assert!(has(&heads, b"client"), "a lookup stays whole");
        assert!(
            all.iter().zip(&heads).all(|(a, h)| a.0 == h.0),
            "and says how long it was"
        );
        let said: Vec<_> = all.iter().filter_map(|f| f.2.clone()).collect();
        assert_eq!(
            said,
            [
                "allow name=git.client.example",
                "block by=rule rule=7 name=git.client.example"
            ]
        );
        assert!(with(&l.c, |c| file::write(c, &d.path().join("all"), false)).is_err());
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(d.path().join("all"))
            .unwrap()
            .permissions();
        assert_eq!(mode.mode() & 0o777, 0o600);
    }

    #[test]
    fn a_capture_of_what_was_stopped_holds_nothing_that_went_out() {
        let d = tempfile::tempdir().unwrap();
        let mut l = Link::new(true);
        l.look_up("git.client.example", &[SITE], true);
        l.connect(SITE, 443, true);
        l.connect(SITE, 25, false);
        let v = l.view();
        assert_eq!((v.count, v.lines[0].port), (1, Some(25)));
        let path = d.path().join("stopped");
        with(&l.c, |c| file::write(c, &path, false)).unwrap();
        let frames = read(&path);
        assert_eq!(frames.len(), 3, "the two tries and the refusal");
        assert!(!frames
            .iter()
            .any(|f| f.1.windows(8).any(|w| w == b"a secret")));
    }

    #[test]
    fn a_capture_ends_by_itself_and_then_holds_no_more() {
        let mut l = Link::new(false);
        with(&l.c, |c| c.secs = 0);
        l.connect(SITE, 443, true);
        let v = l.view();
        assert_eq!((v.ended, v.count, v.bytes), (Some(Ended::Time), 0, 0));
        let mut l = Link::new(false);
        l.connect(SITE, 443, true);
        with(&l.c, |c| c.bytes.resize(MAX_BYTES, 0));
        l.connect(SITE, 443, true);
        assert_eq!(l.view().ended, Some(Ended::Full));
    }

    /// Frames come from inside the Space, so any bytes may arrive.
    #[test]
    fn rubbish_never_hurts() {
        let mut l = Link::new(false);
        let mut x = 7u64;
        let good = tcp(
            SocketAddrV4::new(GUEST, 1),
            SocketAddrV4::new(SITE, 2),
            SYN,
            b"",
        );
        let q = dns::query_a("a.example", 9);
        let ask = udp(
            SocketAddrV4::new(GUEST, 1),
            SocketAddrV4::new(GATEWAY, 53),
            &q,
        );
        for n in 0..20_000 {
            let mut f = if n % 2 == 0 {
                good.clone()
            } else {
                ask.clone()
            };
            for _ in 0..3 {
                x = x
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                let i = (x >> 33) as usize % f.len();
                f[i] = (x >> 25) as u8;
            }
            f.truncate((x >> 40) as usize % (f.len() + 1));
            l.w.sent(&f);
            l.w.got(&f);
        }
        assert!(l.view().count <= 20_000 && l.w.recent().len() <= RECENT);
    }
}
