// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Sends files between Spaces, and between a Space and the Mac.
//!
//! Files in a Space, or Finder on the Mac, offers the files. The user picks the target in the app's
//! sheet and confirms there. Then the bytes go from the source through the host to the target. A
//! send arrives whole or not at all, and a move deletes at the source only after the target has
//! everything.
//!
//! How it works:
//! 1. [`Sends::add`] makes a [`SendJob`] from the offer. The app's sheet opens, and
//!    [`Desktop::send_targets`] lists the targets with what the policy says about each.
//! 2. The user confirms, and [`Desktop::send_go`] carries the send out. Nothing is read from the
//!    source before that.
//! 3. The sheet asks for [`Desktop::sends`] again and again, and shows each [`State`]. A finished
//!    send is forgotten after a while.
//!
//! Where it fits:
//! - `going.rs` carries out a confirmed send; `clean.rs` removes the place and time from pictures
//!   on the way into a persona.
//! - Offers from a Space arrive in `elsewhere.rs`, those from Finder in [`Desktop::send_from_mac`].
//! - The app's side is `crates/host/src/engine/sends.rs`. The Space's side is the agent.

mod clean;
mod going;

use crate::answers::Did;
use crate::outbox::Outbox;
use crate::{Desktop, Error};
use sealedoff_engine::pictures;
use sealedoff_policy::{Endpoint, Verdict};
use sealedoff_protocol::{folders_first, HostMsg, SendEntry, SendMode, INCOMING, SEND_RESERVE};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long a send that has ended is kept, so that the sheet can still show it.
const FORGET_AFTER: Duration = Duration::from_secs(600);

/// What a source Space sends after the host has asked it for its files. `Data` is the next piece of
/// file `index`; `Finished` says whether the Space has done what was asked at the end, such as
/// deleting its files.
pub(crate) enum Piece {
    Data {
        index: u32,
        data: Vec<u8>,
        last: bool,
    },
    Finished {
        ok: bool,
    },
}

/// Where a send comes from.
pub(crate) enum Origin {
    /// Space `id`, whose Files offered the files under the number `request`. `writer` leads to the
    /// Space, and `pieces` to the thread that waits for its bytes.
    Space {
        id: String,
        request: u32,
        writer: Arc<Outbox>,
        pieces: Mutex<Option<SyncSender<Piece>>>,
    },
    /// The Mac: the files and folders that the user chose in Finder.
    Mac { paths: Vec<PathBuf> },
}

/// Where a send goes: to a Space, to Downloads on the Mac, or to a new throwaway.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "id")]
pub enum Target {
    Space(String),
    Mac,
    Throwaway,
}

/// How far a send has got, for the sheet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "state")]
pub enum State {
    /// The send waits for the user to pick a target.
    Choosing,
    /// The target is being unlocked, perhaps with Touch ID.
    Unlocking,
    Sending {
        done: u64,
    },
    Done {
        target: Target,
        landed: Vec<String>,
        /// How many pictures had the place and time they were taken removed.
        cleaned: u32,
    },
    /// The send failed. `key` is the reason, as a key in words/en.js, and `need` a number of bytes
    /// that goes with it.
    Failed {
        key: String,
        need: u64,
    },
    Cancelled,
    /// The user said no. Nothing was read from the source.
    Declined,
}

/// One send, from its offer to its end.
pub struct SendJob {
    pub id: u64,
    pub(crate) origin: Origin,
    pub(crate) mode: Mutex<SendMode>,
    pub(crate) entries: Vec<SendEntry>,
    /// For a send from the Mac, the path of each entry.
    pub(crate) mac_paths: Vec<PathBuf>,
    pub(crate) state: Mutex<State>,
    /// The user pressed Cancel. The thread that carries the send out looks at this between pieces.
    pub(crate) cancel: AtomicBool,
    /// When the send last got further. A source that sends nothing for too long is given up.
    pub(crate) touched: Mutex<Instant>,
    /// The switch "Remove where and when it was taken". It is on at first, and counts only if the
    /// target is a persona.
    pub(crate) clean: AtomicBool,
    /// The folder inside `From other Spaces` that the files go to. Its name is kept from the start
    /// of the send, since the source Space may be renamed later, or SealedOff's language changed.
    pub(crate) folder: Mutex<Option<String>>,
}

/// One send as the sheet shows it.
#[derive(Debug, Clone, Serialize)]
pub struct SendView {
    pub id: u64,
    /// The source: the id of a Space, or "mac".
    pub from: String,
    pub mode: SendMode,
    /// The names that the user selected, without what is inside folders.
    pub names: Vec<String>,
    pub files: u32,
    pub folders: u32,
    pub bytes: u64,
    /// Going by the names of the files: how many pictures SealedOff can clean of the place and
    /// time, how many pictures and videos it can't, and whether it will clean them for a persona.
    pub pictures: u32,
    pub unclean: u32,
    pub clean: bool,
    /// The folder that the files go to, once a send into a Space has started.
    pub folder: Option<String>,
    #[serde(flatten)]
    pub state: State,
}

/// Returns whether `name` looks like a picture that [`pictures::clean`] can clean. This is for the
/// count on the sheet, before anything is read. During the send, a file's first bytes count as well
/// as its name.
fn cleanable_name(name: &str) -> bool {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    matches!(
        ext.as_deref(),
        Some("jpg" | "jpeg" | "jpe" | "png" | "webp" | "heic" | "heif" | "avif")
    )
}

/// A possible target of a send, as the sheet shows it.
#[derive(Debug, Clone, Serialize)]
pub struct Check {
    pub target: Target,
    pub verdict: Verdict,
    /// The target is not open. Sending to it opens it first.
    pub locked: bool,
    /// The source is less well protected than the target, such as for a file from Incognito into
    /// Work. The sheet warns about it.
    pub lower_guard: bool,
    /// The target is a persona, so the sheet offers to remove where and when a picture was taken.
    pub persona: bool,
    /// How many bytes the target lacks for this send. 0 means that the send fits, or that this is
    /// not known until the target is open.
    pub need: u64,
}

/// Adds up the sizes of `entries`. Returns `u64::MAX` if the sum is larger than that.
fn total_bytes(entries: &[SendEntry]) -> u64 {
    entries
        .iter()
        .try_fold(0u64, |t, e| t.checked_add(e.bytes))
        .unwrap_or(u64::MAX)
}

/// All sends, by their number.
#[derive(Default)]
pub struct Sends {
    /// The number of the last send made.
    next: AtomicU64,
    jobs: Mutex<BTreeMap<u64, Arc<SendJob>>>,
    /// How many milliseconds to wait after each piece from a Space, for the tests that click
    /// through the app. With a wait, a send is still running when they press Cancel, however fast
    /// the Mac is.
    #[cfg(feature = "self-test")]
    pace_ms: AtomicU64,
}

impl SendJob {
    /// Ends the send, because the user pressed Cancel. A send that is under way ends at its next
    /// piece. A send that was confirmed but has not begun yet ends here, and never begins.
    fn cancelled(&self) {
        self.cancel.store(true, Ordering::SeqCst);
        let mut state = self.state.lock().unwrap();
        if matches!(*state, State::Choosing) {
            *state = State::Cancelled;
            drop(state);
            *self.touched.lock().unwrap() = Instant::now();
            self.end_at_source();
        }
    }

    /// Moves the send from waiting for the user to being under way, which can happen only once.
    ///
    /// Returns false if it was confirmed before (a second click) or cancelled in the meantime.
    /// Fails if it was declined or has failed.
    fn begin(&self) -> Result<bool, Error> {
        let mut state = self.state.lock().unwrap();
        match *state {
            State::Choosing => *state = State::Unlocking,
            State::Unlocking | State::Sending { .. } | State::Done { .. } | State::Cancelled => {
                return Ok(false)
            }
            State::Failed { .. } | State::Declined => return Err("this send is not waiting".into()),
        }
        *self.touched.lock().unwrap() = Instant::now();
        Ok(true)
    }

    /// Ends the send, because the user chose *Don't copy*. Does nothing once the send is under way.
    fn declined(&self) {
        let mut state = self.state.lock().unwrap();
        if matches!(*state, State::Choosing) {
            *state = State::Declined;
            drop(state);
            *self.touched.lock().unwrap() = Instant::now();
            self.end_at_source();
        }
    }

    /// Tells the source that the send is over, so that it can let go of the files.
    fn end_at_source(&self) {
        self.tell(&HostMsg::SendCancel {
            request: self.request(),
        });
        self.no_more_pieces();
    }

    /// Takes no more pieces from the source.
    fn no_more_pieces(&self) {
        if let Origin::Space { pieces, .. } = &self.origin {
            *pieces.lock().unwrap() = None;
        }
    }

    /// Returns the source as the policy knows it.
    fn endpoint(&self) -> Endpoint {
        match &self.origin {
            Origin::Space { id, .. } => Endpoint::Space(id.clone()),
            Origin::Mac { .. } => Endpoint::Mac,
        }
    }

    /// Returns how many files there are, without folders.
    fn files(&self) -> u32 {
        self.entries.iter().filter(|e| !e.folder).count() as u32
    }

    /// Returns the size of all files together. A sum too large to hold counts as the largest
    /// number, not as a small one, so no check for room lets it pass.
    fn bytes(&self) -> u64 {
        total_bytes(&self.entries)
    }

    /// Sets the state that the sheet shows, and notes the time.
    fn set(&self, s: State) {
        *self.state.lock().unwrap() = s;
        *self.touched.lock().unwrap() = Instant::now();
    }

    /// Counts the files whose name satisfies `f`.
    fn count_names(&self, f: impl Fn(&str) -> bool) -> u32 {
        self.entries
            .iter()
            .filter(|e| !e.folder && e.path.last().is_some_and(|n| f(n)))
            .count() as u32
    }

    /// Returns the send as the sheet shows it.
    fn view(&self) -> SendView {
        SendView {
            id: self.id,
            from: match &self.origin {
                Origin::Space { id, .. } => id.clone(),
                Origin::Mac { .. } => "mac".into(),
            },
            mode: *self.mode.lock().unwrap(),
            names: self
                .entries
                .iter()
                .filter(|e| e.path.len() == 1)
                .map(|e| e.path[0].clone())
                .collect(),
            files: self.files(),
            folders: self.entries.iter().filter(|e| e.folder).count() as u32,
            bytes: self.bytes(),
            pictures: self.count_names(cleanable_name),
            unclean: self.count_names(|n| pictures::may_carry(n) && !cleanable_name(n)),
            clean: self.clean.load(Ordering::SeqCst),
            folder: self.folder.lock().unwrap().clone(),
            state: self.state.lock().unwrap().clone(),
        }
    }

    /// Sends `msg` to the source, if it is a Space.
    fn tell(&self, msg: &HostMsg) {
        if let Origin::Space { writer, .. } = &self.origin {
            writer.send(msg);
        }
    }

    /// Returns the number under which the source Space knows this send, or 0 for the Mac.
    fn request(&self) -> u32 {
        match &self.origin {
            Origin::Space { request, .. } => *request,
            Origin::Mac { .. } => 0,
        }
    }
}

impl Sends {
    /// Adds an offer that is complete, which then waits for the user.
    ///
    /// Returns `None` if a file lies in a folder that the offer doesn't name, since the sheet could
    /// not say then what would really arrive. Each entry from the Mac comes with its path.
    pub(crate) fn add(
        &self,
        origin: Origin,
        mode: SendMode,
        entries: Vec<(SendEntry, Option<PathBuf>)>,
    ) -> Option<Arc<SendJob>> {
        let (entries, paths): (Vec<_>, Vec<_>) = entries.into_iter().unzip();
        if !folders_first(&entries) {
            return None;
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let job = Arc::new(SendJob {
            id,
            origin,
            mode: Mutex::new(mode),
            entries,
            mac_paths: paths.into_iter().flatten().collect(),
            state: Mutex::new(State::Choosing),
            cancel: AtomicBool::new(false),
            touched: Mutex::new(Instant::now()),
            clean: AtomicBool::new(true),
            folder: Mutex::new(None),
        });
        let mut jobs = self.jobs.lock().unwrap();
        // Forget the sends that ended a while ago.
        jobs.retain(|_, j| {
            let s = j.state.lock().unwrap().clone();
            let live = matches!(
                s,
                State::Choosing | State::Unlocking | State::Sending { .. }
            );
            live || j.touched.lock().unwrap().elapsed() < FORGET_AFTER
        });
        jobs.insert(id, job.clone());
        Some(job)
    }

    /// Returns whether a send from the Mac is waiting for the user already.
    pub(crate) fn choosing_from_mac(&self) -> bool {
        self.jobs.lock().unwrap().values().any(|j| {
            matches!(&j.origin, Origin::Mac { .. })
                && matches!(*j.state.lock().unwrap(), State::Choosing)
        })
    }

    /// Returns whether a send from Space `space` is waiting for the user already. A Space may have
    /// one at a time.
    pub(crate) fn choosing_from(&self, space: &str) -> bool {
        self.jobs.lock().unwrap().values().any(|j| {
            matches!(&j.origin, Origin::Space { id, .. } if id == space)
                && matches!(*j.state.lock().unwrap(), State::Choosing)
        })
    }

    /// Returns send `id`.
    pub(crate) fn get(&self, id: u64) -> Option<Arc<SendJob>> {
        self.jobs.lock().unwrap().get(&id).cloned()
    }

    /// Passes on a piece that Space `space` sent for its request `request`. The piece is dropped if
    /// no thread is waiting for it.
    pub(crate) fn piece(&self, space: &str, request: u32, piece: Piece) {
        let job = self.jobs.lock().unwrap().values().find(|j| {
            matches!(&j.origin, Origin::Space { id, request: r, .. } if id == space && *r == request)
        }).cloned();
        if let Some(j) = job {
            if let Origin::Space { pieces, .. } = &j.origin {
                let tx = pieces.lock().unwrap().clone();
                if let Some(tx) = tx {
                    // This blocks until the target has caught up, which makes the source wait too.
                    let _ = tx.send(piece);
                }
            }
        }
    }
}

/// Returns the folder for a send to the Mac: Downloads. In a debug build a test can name another in
/// `SEALEDOFF_DOWNLOADS`.
pub fn mac_downloads() -> PathBuf {
    std::env::var_os("SEALEDOFF_DOWNLOADS")
        .filter(|_| cfg!(debug_assertions))
        .map(PathBuf::from)
        .unwrap_or_else(|| sealedoff_engine::home().join("Downloads"))
}

impl Desktop {
    /// Returns the sends for the sheet, oldest first.
    pub fn sends(&self) -> Vec<SendView> {
        self.sends
            .jobs
            .lock()
            .unwrap()
            .values()
            .map(|j| j.view())
            .collect()
    }

    /// Offers files on the Mac in the sheet, because the user chose *Send to a Space…* in Finder.
    /// Returns the send's number.
    pub fn send_from_mac(&self, paths: Vec<PathBuf>, mode: SendMode) -> Result<u64, Error> {
        let entries = sealedoff_engine::files::mac_entries(&paths)?;
        if entries.is_empty() {
            return Err("nothing to send".into());
        }
        let job = self
            .sends
            .add(
                Origin::Mac { paths },
                mode,
                entries.into_iter().map(|(e, p)| (e, Some(p))).collect(),
            )
            .ok_or("a folder is missing from the list")?;
        // The user is waiting for the sheet, so it comes to the front.
        self.asked_to_send(job.id, true);
        Ok(job.id)
    }

    /// Tells the app to show the sheet for send `id`, in front of other windows only with
    /// `forward`.
    pub(crate) fn asked_to_send(&self, id: u64, forward: bool) {
        if let Some(f) = self.on_send.lock().unwrap().as_ref() {
            f(id, forward);
        }
    }

    /// Returns the possible targets of send `id`, each with what the policy says about it: every
    /// other Space, the Mac if the send comes from a Space, and a new throwaway if it is one file
    /// from a Space.
    pub fn send_targets(&self, id: u64) -> Result<Vec<Check>, Error> {
        let job = self.sends.get(id).ok_or("no such send")?;
        let from = job.endpoint();
        let eng = self.engine.lock().unwrap();
        // How well each side is protected, by its own settings. The Mac counts as 1.
        let guard_of = |e: &Endpoint| match e {
            Endpoint::Space(s) => eng.space(s).map_or(1, |r| r.settings().guard().min(2)),
            Endpoint::Mac => 1,
        };
        let from_incognito = matches!(&from, Endpoint::Space(s) if eng.space(s).is_some_and(|r| r.kind == sealedoff_engine::kinds::Kind::Incognito));
        let mut out = Vec::new();
        // The Spaces, without the source itself and without throwaways that exist already.
        for r in eng.spaces().filter(|r| !r.throwaway) {
            let to = Endpoint::Space(r.id.clone());
            if to == from {
                continue;
            }
            out.push(Check {
                target: Target::Space(r.id.clone()),
                verdict: eng.file_crossing(&from, &to).verdict,
                locked: !self.space(&r.id).is_some_and(|_| !eng.is_paused(&r.id)),
                lower_guard: from_incognito || guard_of(&from) < r.settings().guard().min(2),
                persona: r.is_persona(),
                need: 0,
            });
        }
        // The Mac and a new throwaway, for files that come from a Space.
        if from != Endpoint::Mac {
            out.push(Check {
                target: Target::Mac,
                verdict: eng.file_crossing(&from, &Endpoint::Mac).verdict,
                locked: false,
                lower_guard: false,
                persona: false,
                need: sealedoff_engine::free_bytes(&mac_downloads())
                    .map(|free| {
                        job.bytes()
                            .saturating_add(SEND_RESERVE)
                            .saturating_sub(free)
                    })
                    .unwrap_or(0),
            });
            if job.files() == 1 && job.entries.len() == 1 {
                // Whether a file may go to a throwaway depends only on the source Space's settings.
                // If that Space is gone, the answer is no.
                let verdict = match &from {
                    Endpoint::Space(s) => eng.space(s).map_or(Verdict::Block, |r| {
                        sealedoff_policy::file_to_throwaway(&r.settings()).verdict
                    }),
                    Endpoint::Mac => Verdict::Ask,
                };
                out.push(Check {
                    target: Target::Throwaway,
                    verdict,
                    locked: false,
                    lower_guard: false,
                    persona: false,
                    need: 0,
                });
            }
        }
        // An open Space can say how much room it has; another one only once it opens. The engine's
        // lock is free while the Space is asked, since a Space that never answers would otherwise
        // hold up every other one, and the Mac's locking.
        drop(eng);
        for c in &mut out {
            if let Target::Space(id) = &c.target {
                c.need = self
                    .space(id)
                    .and_then(|v| v.session.try_lock().ok().and_then(|mut s| s.room().ok()))
                    .map_or(0, |free| {
                        let free = self.no_more_than_the_mac(free);
                        job.bytes().saturating_sub(free)
                    });
            }
        }
        Ok(out)
    }

    /// Sets whether send `id` copies or moves. Only a send from the Mac can be changed; a Space has
    /// chosen already.
    pub fn send_mode(&self, id: u64, mode: SendMode) -> Result<(), Error> {
        let job = self.sends.get(id).ok_or("no such send")?;
        if matches!(job.origin, Origin::Mac { .. }) {
            *job.mode.lock().unwrap() = mode;
        }
        Ok(())
    }

    /// Sets the switch "Remove where and when it was taken" for send `id`, until the send starts.
    pub fn send_clean(&self, id: u64, clean: bool) -> Result<(), Error> {
        let job = self.sends.get(id).ok_or("no such send")?;
        if matches!(*job.state.lock().unwrap(), State::Choosing) {
            job.clean.store(clean, Ordering::SeqCst);
        }
        Ok(())
    }

    /// Sets how long to wait after each piece from a Space, for the tests that click through the
    /// app. See `pace_ms`.
    #[cfg(feature = "self-test")]
    pub fn set_send_pace(&self, per_piece: Duration) {
        self.sends
            .pace_ms
            .store(per_piece.as_millis() as u64, Ordering::Relaxed);
    }

    /// Ends send `id`, because the user chose *Don't copy*, pressed Escape or closed the sheet.
    /// Nothing was read.
    pub fn send_decline(&self, id: u64) {
        if let Some(job) = self.sends.get(id) {
            job.declined();
        }
    }

    /// Cancels send `id` while it is under way. The target keeps nothing, and the source keeps
    /// everything.
    pub fn send_cancel(&self, id: u64) {
        if let Some(job) = self.sends.get(id) {
            job.cancelled();
        }
    }

    /// Shows the files of finished send `id` where they arrived, in the Space's Files or in Finder.
    pub fn send_show(&self, id: u64) -> Result<(), Error> {
        let job = self.sends.get(id).ok_or("no such send")?;
        let state = job.state.lock().unwrap().clone();
        let State::Done {
            target,
            landed: names,
            ..
        } = state
        else {
            return Err("not sent".into());
        };
        match target {
            Target::Space(t) => {
                let from = job.folder.lock().unwrap().clone().ok_or("not sent")?;
                let path = landed_at(&from, &names);
                let v = self.space(&t).ok_or("not open")?;
                v.grant_focus();
                let out = v.session.lock().unwrap().open_files(&path)?;
                Did::Opened.or_why(out)?;
            }
            Target::Mac => {
                let first = names.first().ok_or("nothing")?;
                let it = mac_downloads().join(first);
                sealedoff_platform_macos::files::open(["-R".as_ref(), it.as_os_str()])?;
            }
            Target::Throwaway => {}
        }
        Ok(())
    }

    /// Opens Files in Space `id` at `path`, which starts at the home folder. A file is shown
    /// selected. Fails if the Space isn't open.
    pub fn open_files_at(&self, id: &str, path: &[String]) -> Result<(), Error> {
        let v = self.space(id).ok_or("not open")?;
        v.grant_focus();
        let out = v.session.lock().unwrap().open_files(path)?;
        Did::Opened.or_why(out)
    }

    /// Returns how many bytes are free in the home of Space `id`, as its agent reports. Fails if
    /// the Space isn't open.
    pub fn room(&self, id: &str) -> Result<u64, Error> {
        let v = self.space(id).ok_or("not open")?;
        let free = v.session.lock().unwrap().room()?;
        Ok(self.no_more_than_the_mac(free))
    }

    /// Has Space `id` delete everything that `service` kept. Returns whether all of it is gone. Fails if
    /// the Space isn't open.
    pub fn empty_service(
        &self,
        id: &str,
        service: sealedoff_protocol::Service,
    ) -> Result<bool, Error> {
        self.space(id).ok_or("not open")?;
        // Deleting may take minutes. On a connection of its own it keeps nobody from the Space's session,
        // through which the Space is told to close.
        let channel = self.dial(id, crate::answers::port::AGENT)?;
        let hello = Some(crate::GUEST_ANSWER);
        let mut session = sealedoff_engine::session::Session::open_within(
            Box::new(channel),
            crate::answers::session::SERVICE,
            hello,
        )?;
        Ok(session.service_empty(service)?)
    }

    /// Returns `free`, which a Space says it has, or what the Mac has for it if that is less.
    pub(crate) fn no_more_than_the_mac(&self, free: u64) -> u64 {
        let room = self.engine.lock().unwrap().mac_room();
        room.map_or(free, |room| free.min(room))
    }

    /// Offers files that macOS hands over from Finder.
    ///
    /// macOS does not say which program asked. So only one such offer may wait at a time, at most
    /// one is taken in a second, and the files are only offered in the sheet.
    pub fn offered_by_finder(&self, paths: Vec<PathBuf>) {
        static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
        {
            let mut last = LAST.lock().unwrap();
            if last.is_some_and(|t| t.elapsed() < Duration::from_secs(1))
                || self.sends.choosing_from_mac()
            {
                return;
            }
            *last = Some(std::time::Instant::now());
        }
        if self.send_from_mac(paths, SendMode::Copy).is_err() {
            sealedoff_devlog::event!(
                Warn,
                "send",
                "mac",
                "what Finder handed over could not be offered"
            );
        }
    }
}

/// Returns the path, from a Space's home, of the first file or folder of a finished send, for Files
/// to show.
fn landed_at(folder: &str, names: &[String]) -> Vec<String> {
    let mut path = vec![INCOMING.to_string(), folder.to_string()];
    path.extend(names.first().cloned());
    path
}

#[cfg(test)]
mod tests {
    use super::clean::tests::entry;
    use super::going::folder_from;
    use super::*;
    use crate::Strings;
    use std::os::unix::net::UnixStream;

    fn from_space(sends: &Sends, space: &str, request: u32) -> Arc<SendJob> {
        offered(sends, space, request, Vec::new()).unwrap()
    }

    fn offered(
        sends: &Sends,
        space: &str,
        request: u32,
        entries: Vec<SendEntry>,
    ) -> Option<Arc<SendJob>> {
        let (w, _r) = UnixStream::pair().unwrap();
        sends.add(
            Origin::Space {
                id: space.into(),
                request,
                writer: Arc::new(Outbox::new(w).unwrap()),
                pieces: Mutex::new(None),
            },
            SendMode::Copy,
            entries.into_iter().map(|e| (e, None)).collect(),
        )
    }

    /// An offer with something in a folder that it doesn't name is refused as a whole. For any
    /// other offer the sheet names everything at the top level.
    #[test]
    fn an_offer_that_hides_a_folder_is_refused_whole() {
        let at = |path: &[&str], folder| SendEntry {
            path: path.iter().map(|n| n.to_string()).collect(),
            folder,
            bytes: 0,
            modified: 0,
        };
        let photo = at(&["holiday.jpg"], false);
        let run = at(&["Payload", "run-me.desktop"], false);
        let sends = Sends::default();
        for entries in [
            vec![photo.clone(), run.clone()],
            // The folder comes after its content, is named as a file, or is only named one level
            // up.
            vec![photo.clone(), run.clone(), at(&["Payload"], true)],
            vec![photo.clone(), at(&["Payload"], false), run.clone()],
            vec![at(&["Payload"], true), at(&["Payload", "a", "b"], false)],
        ] {
            assert!(offered(&sends, "work", 1, entries).is_none());
        }
        assert!(!sends.choosing_from("work"), "no sheet waits");
        let job = offered(&sends, "work", 2, vec![photo, at(&["Payload"], true), run]).unwrap();
        assert_eq!(job.view().names, ["holiday.jpg", "Payload"]);
    }

    /// *Show in* finds the files in every language. The outer folder has the same name on every
    /// disk, and the inner one has a plain name in the language that is set at the time.
    #[test]
    fn a_send_lands_where_show_looks_in_every_language() {
        for tag in ["en", "de", "ja", "ar", "qps", "qpr"] {
            let words = Strings::of(tag, None);
            for space in [Some("仕事"), Some("عمل"), Some("Work"), Some(".a/b"), None] {
                let folder = folder_from(&words, space);
                let path = landed_at(&folder, &["請求書.pdf".into()]);
                assert!(sealedoff_protocol::send_path_ok(&path), "{tag}: {path:?}");
                assert_eq!(path[0], "From other Spaces");
            }
        }
        let long = "👨‍👩‍👧‍👦".repeat(40);
        let folder = folder_from(&Strings::of("en", None), Some(&long));
        assert!(sealedoff_protocol::file_name_ok(&folder));
    }

    /// A list made from files on the Mac always names a folder before what is in it.
    #[test]
    fn the_mac_s_own_list_is_never_refused() {
        let dir = std::env::temp_dir().join(format!("so-sends-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Photos/2026/b")).unwrap();
        for f in ["Photos/z.jpg", "Photos/2026/a.jpg", "Photos/2026/b/c", "n"] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        let paths = vec![dir.join("Photos"), dir.join("n")];
        let entries = sealedoff_engine::files::mac_entries(&paths).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(entries.len(), 7);
        let job = Sends::default().add(
            Origin::Mac { paths },
            SendMode::Copy,
            entries.into_iter().map(|(e, p)| (e, Some(p))).collect(),
        );
        assert_eq!(job.unwrap().view().names, ["Photos", "n"]);
    }

    #[test]
    fn the_sheet_counts_pictures_by_name_before_a_byte_is_read() {
        let sends = Sends::default();
        let job = offered(
            &sends,
            "work",
            1,
            ["a.JPG", "b.heic", "c.mov", "d.tiff", "e.txt", "f.png"]
                .into_iter()
                .map(|n| entry(n, 1))
                .collect(),
        )
        .unwrap();
        let v = job.view();
        assert_eq!((v.pictures, v.unclean, v.clean), (3, 2, true));
    }

    #[test]
    fn a_send_s_total_never_wraps() {
        let entry = |bytes| SendEntry {
            path: vec!["a".into()],
            folder: false,
            bytes,
            modified: 0,
        };
        assert_eq!(total_bytes(&[entry(1), entry(2)]), 3);
        assert_eq!(
            total_bytes(&[entry(u64::MAX - (1 << 30)), entry((1 << 30) + 1)]),
            u64::MAX
        );
        // The protocol refuses such sizes before they get here.
        assert!(!entry(u64::MAX - (1 << 30)).ok());
        assert!(entry(sealedoff_protocol::MAX_SEND_FILE).ok());
    }

    /// Cancel right after Copy, before the thread that copies runs, ends the send as cancelled. If
    /// it ended as declined, the sheet would wait for ever.
    #[test]
    fn a_cancel_before_the_send_begins_is_a_cancel() {
        let sends = Sends::default();
        let job = from_space(&sends, "work", 1);
        job.cancelled();
        assert!(matches!(*job.state.lock().unwrap(), State::Cancelled));
        assert!(!sends.choosing_from("work"));
    }

    /// The first answer counts: a second Copy starts nothing, and *Don't copy* comes too late after
    /// it.
    #[test]
    fn a_send_begins_once() {
        let sends = Sends::default();
        let job = from_space(&sends, "work", 1);
        assert!(job.begin().unwrap());
        assert!(!job.begin().unwrap());
        job.declined();
        assert!(matches!(*job.state.lock().unwrap(), State::Unlocking));
        let job = from_space(&sends, "work", 2);
        job.declined();
        assert!(job.begin().is_err());
    }

    /// A Space has at most one send waiting for the user.
    #[test]
    fn one_send_per_space_waits_for_the_user() {
        let sends = Sends::default();
        assert!(!sends.choosing_from("work"));
        let job = from_space(&sends, "work", 1);
        assert!(sends.choosing_from("work"));
        assert!(!sends.choosing_from("personal"), "only that Space's");
        *job.state.lock().unwrap() = State::Cancelled;
        assert!(!sends.choosing_from("work"), "decided: the next may ask");
    }
}
