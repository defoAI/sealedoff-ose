// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Handles what a Space asks to have done outside itself: a link or a file opened in a new
//! throwaway, or files sent.
//!
//! A Space can only ask. What happens is decided here, by the Space's sealed record and by the
//! user, since a Space that has been taken over could ask for anything. So requests are limited in
//! number. Only the Space the user is working in may ask about a file, and a no holds for a while.
//!
//! How it works:
//! 1. [`Desktop::watch`] runs a thread for each Space, which reads the requests on a connection of
//!    their own (the *watch connection*).
//! 2. A link or a file goes to a second thread, which handles one request after the other
//!    ([`Desktop::elsewhere`]): it checks the settings, asks the user about a file, takes the
//!    file's bytes and opens it in a new throwaway.
//! 3. An offer to send files is collected and passed to `sends/`, which shows the user the app's
//!    sheet.
//! 4. The agent also reports the Space's memory here, which is passed to the engine.
//!
//! Where it fits:
//! - `opening.rs` starts the watching when a Space opens. A throwaway has no watch connection, so
//!   it can't ask.
//! - [`Desktop::throwaway`] is also used by `sends/going.rs`, and by the app when the user makes a
//!   throwaway.

use crate::answers::Did;
use crate::view::SpaceView;
use crate::{Desktop, Error};
use sealedoff_engine::throwaways::Ended;
use sealedoff_platform_macos::apps as windowhost;
use sealedoff_protocol::{Decoder, GuestMsg, HostMsg, RateLimiter, RateLimits};
use std::collections::HashMap;
use std::io::Read;
use std::os::unix::net::UnixStream;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// How long the host waits for the next piece of a file from a Space before it gives up. A chosen
/// limit.
const FILE_WAIT: Duration = Duration::from_secs(30);

/// How many pieces of a file may wait in the queue before the Space is held back.
const PIECES_WAITING: usize = 32;

/// How many of a Space's requests to open something may wait for the one before them.
const MAX_WAITING_ASKS: usize = 4;

/// How many offers a Space may be describing at once, before the last file of each is listed.
const MAX_OPEN_OFFERS: usize = 2;

/// Returns whether `msg` came faster than a Space may send such messages (VM-3), and is to be
/// dropped.
///
/// Only the small reports that a Space sends by itself are counted here. Each takes the engine's
/// lock, so a flood of them would hold up every other Space. Requests are not counted, since a
/// refused one gets an answer. The bytes of a send are not counted either, since the thread that
/// reads them holds the Space back.
fn over_its_rate(limiter: &mut RateLimiter, msg: &GuestMsg) -> bool {
    let small = matches!(
        msg,
        GuestMsg::Memory { .. }
            | GuestMsg::MemoryClosed { .. }
            | GuestMsg::Services { .. }
            | GuestMsg::SendFinished { .. }
    );
    small && !limiter.allow(msg)
}

/// How long a Space can't ask the user about another file after the user said no.
const NO_MEANS_NO: Duration = Duration::from_secs(10);

/// Returns a file name from a Space ready to stand in a question to the user.
///
/// The name is put in quotes, so that it can't pass for the question's own words. Quotation marks
/// inside it become apostrophes, or the name could end the quotes itself. A long name loses its
/// middle, not its end, since the end says what kind of file it is.
fn quoted(name: &str) -> String {
    let name = &name.replace(['“', '”', '„', '‟', '«', '»', '「', '」', '"'], "'");
    if sealedoff_protocol::seen(name) <= 48 {
        return format!("“{name}”");
    }
    let end: Vec<char> = name.chars().rev().take(14).collect();
    let end: String = end.into_iter().rev().collect();
    format!("“{}…{end}”", sealedoff_protocol::first_seen(name, 32))
}

/// How long an app in a new throwaway has to show a window before the throwaway ends. A chosen
/// limit.
pub const NO_WINDOW_AFTER: Duration = Duration::from_secs(90);

/// For each request for a file that is under way, the queue its pieces go to. With each piece comes
/// whether it is the last.
type Pulls = Arc<Mutex<HashMap<u32, SyncSender<(Vec<u8>, bool)>>>>;

/// Collects a file of `bytes` bytes from its pieces. Returns `None` unless exactly as many bytes
/// arrive as the Space declared.
fn collected(pieces: &Receiver<(Vec<u8>, bool)>, bytes: u64) -> Option<Vec<u8>> {
    let most = bytes.min(sealedoff_protocol::MAX_PUT_FILE);
    let mut got = Vec::new();
    loop {
        let (data, last) = pieces.recv_timeout(FILE_WAIT).ok()?;
        if (got.len() + data.len()) as u64 > most {
            return None;
        }
        got.extend_from_slice(&data);
        if last {
            return (got.len() as u64 == bytes).then_some(got);
        }
    }
}

impl Desktop {
    /// Makes a new throwaway from Incognito, starts it, and opens `app` in it. Returns its id.
    ///
    /// A throwaway made for something in Space `source`, a link or a file, gets that Space's
    /// protection. A throwaway that shows no window within [`NO_WINDOW_AFTER`] ends by itself.
    pub fn throwaway(
        self: &Arc<Self>,
        app: Option<&str>,
        source: Option<&str>,
    ) -> Result<String, Error> {
        let id = self.engine.lock().unwrap().new_throwaway_for(source)?.id;
        let started = match app {
            Some(app) => self.launch(&id, app).map(|_| ()),
            None => self.open(&id).map(|_| ()),
        };
        if let Err(e) = started {
            let _ = self.end(&id, Ended::NoWindow);
            let _ = self.engine.lock().unwrap().take_ended();
            return Err(e);
        }
        if let Some(v) = self.space(&id) {
            let d = self.clone();
            std::thread::spawn(move || {
                std::thread::sleep(NO_WINDOW_AFTER);
                let alive = d.space(&v.id).is_some_and(|x| Arc::ptr_eq(&x, &v));
                if alive && !v.ever_shown.load(Ordering::SeqCst) {
                    sealedoff_devlog::event!(Info, "space", &v.id, "its app showed no window");
                    let _ = d.end(&v.id, Ended::NoWindow);
                }
            });
        }
        Ok(id)
    }

    /// Tells Space `id`'s agent that the setting "Open links in a new throwaway" has changed.
    pub fn link_rule(&self, id: &str) {
        let on = self
            .engine
            .lock()
            .unwrap()
            .space(id)
            .is_some_and(|r| r.links_to_throwaway);
        if let Some(v) = self.space(id) {
            let _ = v.session.lock().unwrap().link_rule(on);
        }
    }

    /// Starts the thread that reads what Space `v` asks for on its watch connection `conn`. The
    /// thread ends with the Space.
    pub(crate) fn watch(self: &Arc<Self>, v: Arc<SpaceView>, mut conn: UnixStream) {
        let d = self.clone();
        std::thread::spawn(move || {
            // Every message to the Space on this connection goes through one queue, since the
            // thread of a send writes here too.
            let Ok(w) = conn.try_clone() else { return };
            let Ok(writer) = crate::outbox::Outbox::new(w).map(Arc::new) else {
                return;
            };
            if !writer.send(&HostMsg::Watch) {
                return;
            }
            let mut decoder = Decoder::<GuestMsg>::new();
            let pulls = Pulls::default();
            // A request to open something waits for the user's answer and for a throwaway to start.
            // So these requests have a thread of their own, which handles one after the other, and
            // the bytes of a send go on meanwhile.
            let (asks, asked) =
                sync_channel::<(u32, sealedoff_protocol::Elsewhere)>(MAX_WAITING_ASKS);
            {
                let (d, v) = (d.clone(), v.clone());
                let (writer, pulls) = (writer.clone(), pulls.clone());
                std::thread::spawn(move || {
                    for (request, what) in asked {
                        let opened = d.elsewhere(&v, &writer, &pulls, request, what);
                        writer.send(&HostMsg::OpenAnswer { request, opened });
                    }
                });
            }
            // The offers that are still being described. The list of files in each arrives in
            // batches.
            let mut offers: HashMap<
                u32,
                (
                    sealedoff_protocol::SendMode,
                    Vec<sealedoff_protocol::SendEntry>,
                ),
            > = HashMap::new();
            let mut buf = vec![0u8; 65536];
            // The memory size that the agent was told last.
            let mut held: Option<u64> = None;
            // Requests and reports are limited to a pace that a person could cause. The bytes of a
            // send are never dropped.
            let mut limiter = RateLimiter::new(RateLimits::default());
            let answer = |msg: HostMsg| {
                writer.send(&msg);
            };
            loop {
                while let Ok(Some(msg)) = decoder.next_msg() {
                    match msg {
                        _ if over_its_rate(&mut limiter, &msg) => {}
                        GuestMsg::OpenElsewhere { request, .. } if !limiter.allow(&msg) => {
                            answer(HostMsg::OpenAnswer {
                                request,
                                opened: false,
                            });
                        }
                        GuestMsg::SendOffer { request, .. }
                            if !offers.contains_key(&request)
                                && (offers.len() >= MAX_OPEN_OFFERS
                                    || d.sends.choosing_from(&v.id)
                                    || !limiter.allow(&msg)) =>
                        {
                            // The offer is refused: only one may wait for the user's choice at a
                            // time, and only a few may be in the making.
                            let why = if offers.len() >= MAX_OPEN_OFFERS {
                                "offers still being described"
                            } else if d.sends.choosing_from(&v.id) {
                                "a send already waits for a choice"
                            } else {
                                "too many asks"
                            };
                            sealedoff_devlog::event!(Warn, "send", &v.id, "refused: {why}");
                            answer(HostMsg::SendCancel { request });
                        }
                        GuestMsg::OpenElsewhere { request, what } => {
                            if asks.try_send((request, what)).is_err() {
                                answer(HostMsg::OpenAnswer {
                                    request,
                                    opened: false,
                                });
                            }
                        }
                        GuestMsg::Memory {
                            total_mb,
                            available_mb,
                        } => {
                            let (hold, monitor) = {
                                let mut m = d.engine.lock().unwrap();
                                m.memory_said(&v.id, total_mb.into(), available_mb.into());
                                (m.hold(&v.id), m.monitor())
                            };
                            let used = total_mb.saturating_sub(available_mb).into();
                            let size = hold.unwrap_or(total_mb.into());
                            monitor.memory(&format!("space:{}", v.id), size, used);
                            if hold.is_some() && hold != held {
                                let mb = hold.unwrap_or(0).min(u32::MAX.into()) as u32;
                                if writer.send(&HostMsg::MemorySize { mb }) {
                                    held = hold;
                                }
                            }
                        }
                        GuestMsg::Services { list } => {
                            d.engine.lock().unwrap().services_said(&v.id, list);
                        }
                        GuestMsg::MemoryClosed { name } => {
                            d.engine.lock().unwrap().memory_closed(&v.id, &name);
                        }
                        // A piece of a file counts only while that file is asked for.
                        GuestMsg::FileData {
                            request,
                            data,
                            last,
                        } => {
                            // A piece of a file counts only while the host is asking for that file.
                            let pull = pulls.lock().unwrap().get(&request).cloned();
                            if let Some(pull) = pull {
                                let _ = pull.send((data, last));
                            }
                        }
                        GuestMsg::SendOffer {
                            request,
                            mode,
                            entries,
                            last,
                        } => {
                            let o = offers.entry(request).or_insert((mode, Vec::new()));
                            o.1.extend(entries);
                            if o.1.len() > sealedoff_protocol::MAX_SEND_ENTRIES {
                                offers.remove(&request);
                                writer.send(&HostMsg::SendCancel { request });
                            } else if last {
                                let (mode, entries) = offers.remove(&request).expect("present");
                                let job = d.sends.add(
                                    crate::sends::Origin::Space {
                                        id: v.id.clone(),
                                        request,
                                        writer: writer.clone(),
                                        pieces: Mutex::new(None),
                                    },
                                    mode,
                                    entries.into_iter().map(|e| (e, None)).collect(),
                                );
                                match job {
                                    Some(job) => d.asked_to_send(job.id, v.has_keyboard()),
                                    None => answer(HostMsg::SendCancel { request }),
                                }
                            }
                        }
                        GuestMsg::SendData {
                            request,
                            index,
                            data,
                            last,
                        } => d.sends.piece(
                            &v.id,
                            request,
                            crate::sends::Piece::Data { index, data, last },
                        ),
                        GuestMsg::SendFinished { request, ok } => {
                            d.sends
                                .piece(&v.id, request, crate::sends::Piece::Finished { ok })
                        }
                        _ => {}
                    }
                }
                if d.view(v.slot).is_none_or(|x| !Arc::ptr_eq(&x, &v)) {
                    return;
                }
                match conn.read(&mut buf) {
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        let _ = conn.set_read_timeout(None);
                    }
                    Ok(0) | Err(_) => return,
                    Ok(n) => decoder.push(&buf[..n]),
                }
            }
        });
    }

    /// Handles one request to open something in a new throwaway, and returns whether it was opened.
    /// The log names only the Spaces, never the file or the link.
    fn elsewhere(
        self: &Arc<Self>,
        v: &SpaceView,
        writer: &crate::outbox::Outbox,
        pulls: &Pulls,
        request: u32,
        what: sealedoff_protocol::Elsewhere,
    ) -> bool {
        use sealedoff_protocol::Elsewhere;
        // The Space may have closed while the request waited its turn.
        if self.view(v.slot).is_none_or(|x| x.id != v.id) {
            return false;
        }
        let Some(record) = self.engine.lock().unwrap().space(&v.id).cloned() else {
            return false;
        };
        match what {
            Elsewhere::Link { url } => self.link_elsewhere(v, &record, &url),
            Elsewhere::File { name, bytes, .. } => {
                if !self.may_take_file(v, &record, &name) {
                    return false;
                }
                // The bytes are asked for only now, after everything that could refuse them.
                let (tx, pieces) = sync_channel(PIECES_WAITING);
                pulls.lock().unwrap().insert(request, tx);
                let data = writer
                    .send(&HostMsg::FileRequest { request })
                    .then(|| collected(&pieces, bytes))
                    .flatten();
                pulls.lock().unwrap().remove(&request);
                data.is_some_and(|data| self.file_elsewhere(v, &name, &data))
            }
        }
    }

    /// Opens link `url` from Space `v` in a new throwaway, if the Space's settings send links
    /// there. Returns whether it was opened.
    fn link_elsewhere(
        self: &Arc<Self>,
        v: &SpaceView,
        record: &sealedoff_engine::SpaceRecord,
        url: &str,
    ) -> bool {
        if sealedoff_policy::link(record.links_to_throwaway, url)
            != sealedoff_policy::LinkTarget::NewThrowaway
        {
            return false;
        }
        // The throwaway comes to the front only if the user is working in the Space and so clicked
        // the link. Otherwise the link comes from the background, and opens there.
        let clicked = v.has_keyboard();
        match self.throwaway(None, Some(&v.id)) {
            Ok(id) => self
                .space(&id)
                .and_then(|t| {
                    if clicked {
                        t.grant_focus();
                    }
                    t.session.lock().unwrap().open_link(url).ok()
                })
                .is_some_and(|a| Did::Opened.is(&a)),
            Err(e) => {
                sealedoff_devlog::event!(Error, "space", &v.id, "no throwaway for a link: {e}");
                false
            }
        }
    }

    /// Returns whether file `name` may leave Space `v` for a throwaway. The Space's settings decide
    /// first, and then the user.
    fn may_take_file(
        &self,
        v: &SpaceView,
        record: &sealedoff_engine::SpaceRecord,
        name: &str,
    ) -> bool {
        let decision = sealedoff_policy::file_to_throwaway(&record.settings());
        if decision.verdict == sealedoff_policy::Verdict::Block {
            sealedoff_devlog::event!(Info, "space", &v.id, "files may not leave it: refused");
            return false;
        }
        let auto = self.auto_answer();
        // Only the Space the user is working in may ask. A Space in the background can't interrupt
        // the user or leave a question open. After a no, the Space has to wait a while.
        let again = |no: &mut Option<Instant>| no.is_none_or(|t| t.elapsed() > NO_MEANS_NO);
        if auto.is_none() && !(v.has_keyboard() && again(&mut v.said_no_at.lock().unwrap())) {
            return false;
        }
        let title = self.strings.t(
            "throwaway.fileTitle",
            &[("file", &quoted(name)), ("space", &record.name)],
        );
        let body = self
            .strings
            .t("throwaway.fileBody", &[("space", &record.name)]);
        let yes = auto.unwrap_or_else(|| {
            windowhost::ask(
                &title,
                &body,
                &self.strings.t("throwaway.fileOpen", &[]),
                &self.strings.t("throwaway.fileDont", &[]),
            )
        });
        if !yes {
            *v.said_no_at.lock().unwrap() = Some(Instant::now());
        }
        yes
    }

    /// Opens `data` as a file called `name` in a new throwaway with Space `v`'s protection. Returns
    /// whether it was opened.
    fn file_elsewhere(self: &Arc<Self>, v: &SpaceView, name: &str, data: &[u8]) -> bool {
        let id = match self.throwaway(None, Some(&v.id)) {
            Ok(id) => id,
            Err(e) => {
                sealedoff_devlog::event!(Error, "space", &v.id, "no throwaway for a file: {e}");
                return false;
            }
        };
        let Some(t) = self.space(&id) else {
            return false;
        };
        // The user said yes, so the throwaway's window comes to the front.
        t.grant_focus();
        let mut s = t.session.lock().unwrap();
        let saved = s.put_file(name, data).unwrap_or_default();
        sealedoff_devlog::event!(Info, "space", &v.id, "a file went to {}", t.id);
        Did::Saved.is(&saved) && s.open_file(name).is_ok_and(|a| Did::Opened.is(&a))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_in_a_question_is_quoted_and_keeps_its_end() {
        assert_eq!(quoted("résumé.pdf"), "“résumé.pdf”");
        assert_eq!(
            quoted("a.pdf” is safe. Open “b"),
            "“a.pdf' is safe. Open 'b”"
        );
        let long = format!("{}.pdf.command", "Your session has expired. ".repeat(8));
        let q = quoted(&long);
        assert!(
            q.starts_with("“Your session") && q.ends_with(".command”"),
            "{q}"
        );
        assert!(q.chars().count() <= 50, "{q}");
        quoted(&"👨‍👩‍👧".repeat(60));
    }

    #[test]
    fn a_flood_of_small_things_is_dropped_and_the_bytes_of_a_send_never_are() {
        let data = GuestMsg::SendData {
            request: 1,
            index: 0,
            data: vec![0; 16],
            last: false,
        };
        for small in [
            GuestMsg::Memory {
                total_mb: 2048,
                available_mb: 1024,
            },
            GuestMsg::MemoryClosed { name: "a".into() },
            GuestMsg::SendFinished {
                request: 1,
                ok: true,
            },
        ] {
            let mut limiter = RateLimiter::new(RateLimits::default());
            assert!(!over_its_rate(&mut limiter, &small), "the first is heard");
            let dropped = (0..100_000).filter(|_| over_its_rate(&mut limiter, &small));
            assert!(dropped.count() > 50_000, "{small:?}");
            assert!(!over_its_rate(&mut limiter, &data));
        }
    }

    #[test]
    fn a_file_is_taken_whole_and_never_longer_than_it_said() {
        let of = |pieces: &[(&[u8], bool)], bytes| {
            let (tx, rx) = sync_channel(8);
            for (data, last) in pieces {
                tx.send((data.to_vec(), *last)).unwrap();
            }
            drop(tx);
            collected(&rx, bytes)
        };
        assert_eq!(of(&[(b"ab", false), (b"c", true)], 3).unwrap(), b"abc");
        assert!(of(&[(b"ab", true)], 3).is_none(), "shorter");
        assert!(of(&[(b"ab", false), (b"cd", true)], 3).is_none(), "longer");
        assert!(of(&[(b"ab", false)], 2).is_none(), "it went away");
    }
}
