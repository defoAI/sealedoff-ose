// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Carries out a send that the user has confirmed.
//!
//! The source is not trusted: a Space could send more bytes than it offered, or stop in the middle.
//! So the bytes are checked against the sizes in the offer. The target writes into a hidden place
//! and puts the files where they belong only at the end. If anything goes wrong before that, the
//! target keeps nothing.
//!
//! How it works ([`Desktop::send_go`]):
//! 1. The policy is asked once more. If it blocks the send, that is recorded and nothing is read.
//! 2. The target is opened, and must have room ([`Desktop::sink_for`]).
//! 3. The source's files are read and written to the target ([`Desktop::stream`]). Pictures for a
//!    persona are cleaned on the way.
//! 4. The target makes the files visible ([`Desktop::commit`]).
//! 5. A move now deletes at the source ([`Desktop::finish`]), and the Audit log gets its line.
//!
//! Where it fits:
//! - The app calls `send_go` on a thread of its own, when the user confirms the sheet.
//! - `mod.rs` has the offer, the targets and the state; pieces from a Space come through
//!   [`super::Sends::piece`].
//! - Writing on the Mac is done by `MacSink` in `crates/engine/src/files.rs`.

use super::clean::Pictures;
use super::{mac_downloads, Origin, Piece, SendJob, State, Target};
use crate::answers::{port, session, Did};
use crate::{Desktop, Error, Strings};
use sealedoff_engine::files::{MacSink, Sent};
use sealedoff_engine::session::Session;
use sealedoff_engine::SpaceManager;
use sealedoff_policy::{Endpoint, Verdict};
use sealedoff_protocol::{
    plain_name, HostMsg, Landing, SendEntry, SendMode, INCOMING, MAX_FILE_CHUNK, MAX_PUT_FILE,
    SEND_RESERVE,
};
use std::io::Read;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long to wait for the next piece from the source before the send fails. A chosen limit.
const PIECE_WAIT: Duration = Duration::from_secs(30);

/// How long the target may take for one read or write.
const TARGET_WAIT: Duration = Duration::from_secs(300);

/// The target of a send while it is being written: a Space's agent, a folder on the Mac, or memory.
pub(crate) enum Sink {
    Space {
        session: Session,
        transfer: u32,
        landing: Landing,
    },
    Mac(Option<MacSink>),
    /// One file for a new throwaway. It is held in memory, since the throwaway is only made at the
    /// end, and may have at most [`MAX_PUT_FILE`] bytes.
    Buffer(Vec<u8>),
}

impl Sink {
    /// Begins the next file or folder.
    pub(crate) fn entry(&mut self, e: &SendEntry) -> Result<(), Error> {
        match self {
            Sink::Space {
                session,
                transfer,
                landing,
            } => {
                let path = landing
                    .of(&e.path, e.folder)
                    .ok_or("a path that lands nowhere")?;
                session.receive_entry(*transfer, &path, e.folder, e.modified)?
            }
            Sink::Mac(s) => s
                .as_mut()
                .expect("open")
                .entry(&e.path, e.folder, e.modified)?,
            Sink::Buffer(_) => {}
        }
        Ok(())
    }

    /// Writes the next bytes of the current file. `last` ends the file.
    pub(crate) fn data(&mut self, data: &[u8], last: bool) -> Result<(), Error> {
        match self {
            Sink::Space {
                session, transfer, ..
            } => session.receive_data(*transfer, data, last)?,
            Sink::Mac(s) => s.as_mut().expect("open").data(data)?,
            Sink::Buffer(b) => {
                if (b.len() + data.len()) as u64 > MAX_PUT_FILE {
                    return Err("too large for a throwaway".into());
                }
                b.extend_from_slice(data)
            }
        }
        Ok(())
    }

    /// Gives the send up. The target removes what it has written.
    fn abort(&mut self) {
        match self {
            Sink::Space {
                session, transfer, ..
            } => {
                let _ = session.receive_abort(*transfer);
            }
            Sink::Mac(s) => drop(s.take()),
            Sink::Buffer(b) => b.clear(),
        }
    }
}

/// Waits for the next piece from a source Space. Returns the index of its file, its bytes, and
/// whether it is the last of that file.
///
/// Fails if the user cancels, if the source sends nothing for too long, or if its connection ends.
fn next_piece(job: &SendJob, pieces: &Receiver<Piece>) -> Result<(u32, Vec<u8>, bool), Failure> {
    loop {
        if job.cancel.load(Ordering::SeqCst) {
            return Err(Failure::Cancelled);
        }
        match pieces.recv_timeout(Duration::from_millis(250)) {
            Ok(Piece::Data { index, data, last }) => return Ok((index, data, last)),
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) => {
                if job.touched.lock().unwrap().elapsed() > PIECE_WAIT {
                    return Err(Failure::Key("send.stalled", 0));
                }
            }
            Err(RecvTimeoutError::Disconnected) => return Err(Failure::Key("send.failed", 0)),
        }
    }
}

/// Opens the file at `path` on the Mac, which was an ordinary file when it was offered. If a
/// symbolic link has taken its place since, the link is not followed and this fails.
fn plain_file(path: &std::path::Path) -> Result<std::fs::File, Failure> {
    use std::os::unix::fs::OpenOptionsExt;
    let f = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(Failure::other)?;
    if !f.metadata().map_err(Failure::other)?.is_file() {
        return Err(Failure::Key("send.changed", 0));
    }
    Ok(f)
}

/// Returns how the Audit log calls a send that arrived. A move whose source did not delete its
/// files (`let_go` is false) counts as a copy.
fn what_crossed(mode: SendMode, let_go: bool) -> Sent {
    match mode {
        SendMode::Move if let_go => Sent::Moved,
        _ => Sent::Copied,
    }
}

/// What the user has to know before a send goes.
pub struct Asked {
    /// Whether the settings of both sides leave it to the user.
    pub asks: bool,
    /// Whether they stop it.
    pub blocked: bool,
    pub from: Endpoint,
    /// Where it goes. A new throwaway has no id yet, so its id is empty.
    pub to: Endpoint,
    pub files: u32,
    pub bytes: u64,
}

impl Desktop {
    /// Sends `id` to `target`, which the user has picked. With `always`, the user is not asked
    /// again about this source and target. `agreed` says whether they said yes to just this. Without
    /// it, only what the settings of both sides allow by themselves is sent.
    ///
    /// Runs until the send has ended, so it is not called on the main thread. Does nothing if the
    /// send is under way already. The sheet shows how far it is and what went wrong.
    pub fn send_go(
        self: &Arc<Self>,
        id: u64,
        target: Target,
        always: bool,
        agreed: bool,
    ) -> Result<(), Error> {
        let job = self.sends.get(id).ok_or("no such send")?;
        if !job.begin()? {
            return Ok(());
        }
        let out = self.go(&job, target, always, agreed);
        if out.is_err() {
            job.end_at_source();
            job.set(State::Failed {
                key: "send.failed".into(),
                need: 0,
            });
        }
        out
    }

    /// Returns what the user has to be asked about send `id` to `target`, or `None` if there is no such
    /// send. `m` is the engine, whose lock the caller holds.
    pub fn send_asked(&self, m: &SpaceManager, id: u64, target: &Target) -> Option<Asked> {
        let job = self.sends.get(id)?;
        let from = job.endpoint();
        let to = match target {
            Target::Space(s) => Endpoint::Space(s.clone()),
            Target::Mac => Endpoint::Mac,
            Target::Throwaway => Endpoint::Space(String::new()),
        };
        // As `send_targets` and `go` decide it.
        let verdict = match (target, &from) {
            (Target::Throwaway, Endpoint::Mac) => Verdict::Ask,
            (Target::Throwaway, Endpoint::Space(s)) => m.space(s).map_or(Verdict::Block, |r| {
                sealedoff_policy::file_to_throwaway(&r.settings()).verdict
            }),
            _ => m.file_crossing(&from, &to).verdict,
        };
        Some(Asked {
            asks: verdict == Verdict::Ask,
            blocked: verdict == Verdict::Block,
            files: job.files(),
            bytes: job.bytes(),
            from,
            to,
        })
    }

    /// Does the work of [`Self::send_go`], and sets the state for the sheet at the end.
    fn go(
        self: &Arc<Self>,
        job: &Arc<SendJob>,
        target: Target,
        always: bool,
        agreed: bool,
    ) -> Result<(), Error> {
        let from = job.endpoint();
        let to = match &target {
            Target::Space(s) => Endpoint::Space(s.clone()),
            Target::Mac => Endpoint::Mac,
            // The throwaway is not made yet, so it has no id. This empty one is not used to look
            // anything up, or recorded.
            Target::Throwaway => Endpoint::Space(String::new()),
        };
        // Ask the policy again. The sheet's answer may be out of date.
        let checks = self.send_targets(job.id)?;
        let Some(check) = checks.into_iter().find(|c| c.target == target) else {
            return Err("not a target for this send".into());
        };
        let mode = *job.mode.lock().unwrap();
        let whose = match &from {
            Endpoint::Space(id) => id.as_str(),
            Endpoint::Mac => "mac",
        };
        // Writes the send's line in the Audit log. A send into a throwaway gets none.
        let note = |how: Sent, asked: bool| {
            if target == Target::Throwaway {
                return;
            }
            let m = self.engine.lock().unwrap();
            let kept = m.record_files(how, asked, &from, &to, job.files(), job.bytes());
            if let Err(e) = kept {
                sealedoff_devlog::event!(Error, "send", whose, "not in Activity: {e}");
            }
        };
        // The policy blocks this send: record it, and stop before anything is read.
        if check.verdict == Verdict::Block {
            note(Sent::Refused, false);
            job.end_at_source();
            job.set(State::Failed {
                key: "send.blocked".into(),
                need: 0,
            });
            return Ok(());
        }
        // The settings may have become stricter since the app asked for this.
        if check.verdict == Verdict::Ask && !agreed {
            return Err("nobody said yes to this send".into());
        }
        // The user doesn't want to be asked again about this source and target.
        if always && check.verdict == Verdict::Ask && target != Target::Throwaway {
            self.engine
                .lock()
                .unwrap()
                .always_allow_files(from.clone(), to.clone())?;
        }
        // A picture for a persona loses where and when it was taken, unless the user turned that
        // off on the sheet.
        let persona = match &target {
            Target::Space(t) => self
                .engine
                .lock()
                .unwrap()
                .space(t)
                .is_some_and(|r| r.is_persona()),
            _ => false,
        };
        let clean = persona && job.clean.load(Ordering::SeqCst);
        let mut pictures = Pictures::new(clean);
        // Do the send. The log says how many files and bytes, never which files.
        let timed = sealedoff_devlog::span("send", whose, || {
            format!("send files={} bytes={}", job.files(), job.bytes())
        });
        let landed = self.run(job, &target, &mut pictures);
        // Everything has arrived. Only now does a move delete at the source.
        let let_go = landed.is_ok() && self.finish(job, mode);
        if landed.is_ok() {
            // The files are at the target, so the line is written whatever the source says of its
            // own files.
            note(
                what_crossed(mode, let_go),
                check.verdict == Verdict::Ask && !always,
            );
            if persona {
                let m = self.engine.lock().unwrap();
                let kept = m.record_pictures(&from, &to, pictures.cleaned, pictures.kept);
                if let Err(e) = kept {
                    sealedoff_devlog::event!(Error, "send", whose, "not in Activity: {e}");
                }
            }
        }
        job.no_more_pieces();
        let result = match landed {
            // The files arrived, but the source could not delete its own. The sheet says so, and
            // the target keeps its copy.
            Ok(_) if !let_go => Err(Failure::Key("send.moveKept", 0)),
            other => other,
        };
        timed.end(
            result
                .as_ref()
                .err()
                .map(|e| match e {
                    Failure::Cancelled => "cancelled",
                    Failure::Key(key, _) => key,
                    Failure::Other(_) => "an error",
                })
                .as_ref(),
        );
        // Tell the sheet how it ended.
        job.set(match result {
            Ok(names) => State::Done {
                target,
                landed: names,
                cleaned: pictures.cleaned,
            },
            Err(Failure::Cancelled) => State::Cancelled,
            Err(Failure::Key(key, need)) => State::Failed {
                key: key.into(),
                need,
            },
            Err(Failure::Other(e)) => {
                sealedoff_devlog::event!(Error, "send", whose, "failed: {e}");
                State::Failed {
                    key: "send.failed".into(),
                    need: 0,
                }
            }
        });
        Ok(())
    }

    /// Brings all files to the target, and returns the names they have there. If anything fails,
    /// the target keeps nothing, and the source is told that the send is over.
    fn run(
        self: &Arc<Self>,
        job: &Arc<SendJob>,
        target: &Target,
        pictures: &mut Pictures,
    ) -> Result<Vec<String>, Failure> {
        let mut sink = None;
        let landed = (|| {
            if job.cancel.load(Ordering::SeqCst) {
                return Err(Failure::Cancelled);
            }
            let sink = sink.insert(self.sink_for(job, target)?);
            job.set(State::Sending { done: 0 });
            self.stream(job, sink, pictures)?;
            self.commit(job, sink)
        })();
        if landed.is_err() {
            if let Some(sink) = &mut sink {
                sink.abort();
            }
            job.end_at_source();
        }
        landed
    }

    /// Makes the target ready: opens it as its settings ask, and checks that it has room for the
    /// whole send.
    fn sink_for(self: &Arc<Self>, job: &Arc<SendJob>, target: &Target) -> Result<Sink, Failure> {
        let total = job.bytes();
        match target {
            Target::Space(t) => {
                self.open(t)
                    .map_err(|_| Failure::Key("send.unlockFailed", 0))?;
                let channel = self.dial(t, port::AGENT).map_err(Failure::other)?;
                // The agent may have to write a large file to its disk before it answers.
                channel
                    .set_read_timeout(Some(TARGET_WAIT))
                    .and_then(|()| channel.set_write_timeout(Some(TARGET_WAIT)))
                    .map_err(Failure::other)?;
                let mut session = Session::open_within(
                    Box::new(channel),
                    session::SEND,
                    Some(crate::GUEST_ANSWER),
                )
                .map_err(Failure::other)?;
                let free = session.room().map_err(Failure::other)?;
                let free = self.no_more_than_the_mac(free);
                // The agent has already taken its own reserve off the free space it reports.
                if total > free {
                    return Err(Failure::Key("send.noRoom", total - free));
                }
                let from = match &job.origin {
                    Origin::Space { id, .. } => Some(self.name_of(&Endpoint::Space(id.clone()))),
                    Origin::Mac { .. } => None,
                };
                // The files go to a folder named after the source.
                let from = folder_from(&self.strings, from.as_deref());
                *job.folder.lock().unwrap() = Some(from.clone());
                // This session carries one transfer only, so its number just has to be the same in
                // each message.
                let transfer = job.id as u32;
                session
                    .receive_start(transfer, &from)
                    .map_err(Failure::other)?;
                Ok(Sink::Space {
                    session,
                    transfer,
                    landing: Landing::in_a_space(),
                })
            }
            Target::Mac => {
                let dir = mac_downloads();
                let need = total.saturating_add(SEND_RESERVE);
                if let Some(f) = sealedoff_engine::free_bytes(&dir).filter(|&f| need > f) {
                    return Err(Failure::Key("send.noRoomMac", need - f));
                }
                let sink = MacSink::start(&dir, job.id).map_err(Failure::other)?;
                Ok(Sink::Mac(Some(sink)))
            }
            Target::Throwaway => Ok(Sink::Buffer(Vec::new())),
        }
    }

    /// Lets the target keep the files, now that everything has arrived. Returns the names they have
    /// there.
    fn commit(self: &Arc<Self>, job: &SendJob, sink: &mut Sink) -> Result<Vec<String>, Failure> {
        match sink {
            Sink::Space {
                session, transfer, ..
            } => session
                .receive_commit(*transfer)
                .map_err(Failure::other)?
                .ok_or(Failure::Key("send.failed", 0)),
            Sink::Mac(s) => s.take().expect("open").commit().map_err(Failure::other),
            Sink::Buffer(bytes) => {
                // A throwaway is only made now. It gets the protection of the Space that the file
                // comes from.
                let name = &job.entries[0].path[0];
                let name = plain_name(name).unwrap_or_else(|| name.clone());
                let source = match &job.origin {
                    Origin::Space { id, .. } => Some(id.clone()),
                    Origin::Mac { .. } => None,
                };
                let id = self
                    .throwaway(None, source.as_deref())
                    .map_err(Failure::other)?;
                let t = self.space(&id).ok_or(Failure::Key("send.failed", 0))?;
                t.grant_focus();
                let mut s = t.session.lock().unwrap();
                let saved = s.put_file(&name, bytes).map_err(Failure::other)?;
                if !Did::Saved.is(&saved) {
                    return Err(Failure::Key("send.failed", 0));
                }
                let _ = s.open_file(&name);
                Ok(vec![name])
            }
        }
    }

    /// Reads every file from the source, in the order of the offer, and writes it to `sink`.
    fn stream(
        &self,
        job: &Arc<SendJob>,
        sink: &mut Sink,
        pictures: &mut Pictures,
    ) -> Result<(), Failure> {
        match &job.origin {
            Origin::Space {
                request,
                pieces,
                writer,
                ..
            } => {
                let (tx, rx) = sync_channel(32);
                *pieces.lock().unwrap() = Some(tx);
                if !writer.send(&HostMsg::SendPull { request: *request }) {
                    return Err(Failure::Key("send.failed", 0));
                }
                self.stream_from_a_space(job, &rx, sink, pictures)
            }
            Origin::Mac { .. } => self.stream_from_the_mac(job, sink, pictures),
        }
    }

    /// Does the part of [`Self::stream`] for a source that is a Space. Its pieces arrive in
    /// `pieces`.
    fn stream_from_a_space(
        &self,
        job: &SendJob,
        pieces: &Receiver<Piece>,
        sink: &mut Sink,
        pictures: &mut Pictures,
    ) -> Result<(), Failure> {
        let mut done = 0u64;
        for (i, e) in job.entries.iter().enumerate() {
            sink.entry(&pictures.entry(e)).map_err(Failure::Other)?;
            if e.folder {
                continue;
            }
            let mut got = 0u64;
            loop {
                let (index, data, last) = next_piece(job, pieces)?;
                got += data.len() as u64;
                // A file may never be longer than the offer said, and must have exactly that size
                // at its end.
                if index as usize != i || got > e.bytes || (last && got != e.bytes) {
                    return Err(Failure::Key("send.failed", 0));
                }
                pictures.data(sink, e, &data, last)?;
                *job.touched.lock().unwrap() = Instant::now();
                done += data.len() as u64;
                *job.state.lock().unwrap() = State::Sending { done };
                if last {
                    break;
                }
                #[cfg(feature = "self-test")]
                std::thread::sleep(Duration::from_millis(
                    self.sends.pace_ms.load(Ordering::Relaxed),
                ));
            }
        }
        Ok(())
    }

    /// Does the part of [`Self::stream`] for files on the Mac, which are read here.
    fn stream_from_the_mac(
        &self,
        job: &SendJob,
        sink: &mut Sink,
        pictures: &mut Pictures,
    ) -> Result<(), Failure> {
        let mut done = 0u64;
        let mut buf = vec![0u8; MAX_FILE_CHUNK];
        for (e, path) in job.entries.iter().zip(&job.mac_paths) {
            sink.entry(&pictures.entry(e)).map_err(Failure::Other)?;
            if e.folder {
                continue;
            }
            let mut f = plain_file(path)?;
            let mut got = 0u64;
            loop {
                if job.cancel.load(Ordering::SeqCst) {
                    return Err(Failure::Cancelled);
                }
                let n = f.read(&mut buf).map_err(Failure::other)?;
                got += n as u64;
                let last = n == 0 || got >= e.bytes;
                // The file must still have the size it had when it was offered.
                if got > e.bytes || (last && got != e.bytes) {
                    return Err(Failure::Key("send.changed", 0));
                }
                pictures.data(sink, e, &buf[..n], last)?;
                done += n as u64;
                *job.state.lock().unwrap() = State::Sending { done };
                if last {
                    break;
                }
            }
        }
        Ok(())
    }

    /// Ends the send at the source. For a move, the Space's agent deletes the files, or they go to
    /// the Bin on the Mac. Returns false if a move could not delete them.
    fn finish(&self, job: &SendJob, mode: SendMode) -> bool {
        let delete = mode == SendMode::Move;
        match &job.origin {
            Origin::Space {
                request,
                pieces,
                writer,
                ..
            } => {
                let (tx, rx) = sync_channel(4);
                *pieces.lock().unwrap() = Some(tx);
                writer.send(&HostMsg::SendFinish {
                    request: *request,
                    delete,
                });
                // Wait for the Space to say that it is done.
                let deadline = Instant::now() + PIECE_WAIT;
                while Instant::now() < deadline {
                    match rx.recv_timeout(Duration::from_millis(250)) {
                        Ok(Piece::Finished { ok }) => return ok || !delete,
                        Ok(_) | Err(RecvTimeoutError::Timeout) => continue,
                        Err(RecvTimeoutError::Disconnected) => break,
                    }
                }
                !delete
            }
            Origin::Mac { paths } => {
                if !delete {
                    return true;
                }
                paths
                    .iter()
                    .all(|p| sealedoff_platform_macos::files::trash(p))
            }
        }
    }
}

/// Returns the name of the folder that a send from Space `space` goes to (`None` for the Mac), in
/// SealedOff's language. It is a plain folder name whatever the Space is called. Invisible
/// characters that set a name apart in a sentence are left out.
pub(crate) fn folder_from(strings: &Strings, space: Option<&str>) -> String {
    let said = match space {
        Some(name) => strings.t("files.fromSpace", &[("name", &name.replace('/', "-"))]),
        None => strings.t("files.fromMac", &[]),
    };
    // In a language that puts the Space's name first, a Space called ".x" must not make a hidden
    // folder.
    let plain = sealedoff_protocol::without_hidden(&said);
    plain_name(plain.trim_start_matches('.')).unwrap_or_else(|| INCOMING.into())
}

/// Why a send did not arrive.
pub(crate) enum Failure {
    Cancelled,
    /// A reason that the sheet shows: a key in words/en.js, and a number of bytes that goes with it.
    Key(&'static str, u64),
    /// Any other error. It is only logged, and the sheet says that the send failed.
    Other(Error),
}

impl Failure {
    /// Makes a [`Failure::Other`] from any error.
    pub(crate) fn other(e: impl Into<Error>) -> Self {
        Failure::Other(e.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The source chooses what it says of its own files; it never chooses whether there is a line.
    #[test]
    fn files_that_landed_are_a_crossing_whatever_their_source_says() {
        assert_eq!(what_crossed(SendMode::Move, true), Sent::Moved);
        assert_eq!(what_crossed(SendMode::Move, false), Sent::Copied);
        assert_eq!(what_crossed(SendMode::Copy, true), Sent::Copied);
    }
}
