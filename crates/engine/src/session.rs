// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Speaks for the engine on the control channel to the agent inside a Space or a builder VM.
//!
//! The channel is a vsock connection on which the engine asks and the agent answers. What comes
//! from a guest is only data: the decoder checks every message, a rate limit holds it, and each
//! answer has a time limit, so that a guest can neither flood the engine nor keep it waiting for
//! good (VM-3).
//!
//! How it works:
//! 1. [`Session::open`] waits for the agent's hello and answers it.
//! 2. Each function sends one request and waits for the kind of message that answers it. Other
//!    messages in between are skipped.
//! 3. Files go in pieces. A Space's packed home is sent only piece by piece as the engine asks for
//!    it.
//!
//! Where it fits:
//! - The Mac host session (`crates/desktop-macos`) opens one for each running Space, to start apps,
//!   move files and open links; `spacefile.rs` uses one to move a Space file's files.
//! - `templates/build.rs` and `templates/catalog.rs` use one to work in a builder VM.
//! - The messages are defined in the crate `sealedoff_protocol`; the other end is the crate
//!   `guest-agent`.

use crate::EngineError;
use sealedoff_hypervisor::Channel;
use sealedoff_protocol::{
    encode, Decoder, GuestMsg, HostMsg, ProjectEnd, RateLimiter, RateLimits, StartupState,
    StartupWhat, ABILITY_PAUSE,
};
use sealedoff_spacefile::code::Code;
use std::time::{Duration, Instant};

/// The vsock port on which a guest's agent listens for the engine.
pub const CONTROL_PORT: u32 = 1024;

/// How long an agent has for an answer, whatever else it sends meanwhile: an agent that only shows
/// it is alive must not hold up the caller, and everything that waits behind it, for good.
const ANSWER: Duration = Duration::from_secs(60);
/// The same for work that may honestly take long: writing out files sent from another Space, or
/// listing apps with their icons.
const LONG_ANSWER: Duration = Duration::from_secs(15 * 60);
/// The same for one piece of a Space file's files, or for all of them to be unpacked. Writing
/// gigabytes to a disk takes time, but an agent that says nothing for this long is not working.
const HOME_ANSWER: Duration = Duration::from_secs(30 * 60);
/// How long a Space has to find a device it was handed; a drive's disk takes seconds to appear.
const DEVICE_ANSWER: Duration = Duration::from_secs(25);
/// How long a Space has to finish with a device that is about to go. After that it is taken away
/// all the same.
const DEVICE_LEAVING: Duration = Duration::from_secs(10);
/// The same for a builder's packages, which take long; the builder's steps are watched for
/// progress.
const BUILD_ANSWER: Duration = Duration::from_secs(4 * 3600);

/// What a builder's answer is about, as the agent writes it in the answer's title.
const ABOUT_SYSTEM: &str = "system";
/// The title of an answer about the catalog, which is only sent when fetching it failed.
const ABOUT_CATALOG: &str = "catalog";
/// The answer for a change that was made. Any answer but this and [`UNCHANGED`] says what went
/// wrong.
const CHANGED: &str = "changed";
/// The answer for an update that moved nothing.
const UNCHANGED: &str = "unchanged";

/// What receives a builder's progress: the stage, how much is done, and the total.
type OnProgress = Box<dyn FnMut(sealedoff_protocol::Stage, u64, u64) + Send>;

/// One control channel to the agent of a Space or of a builder, after its hello. Every message from
/// the guest is checked and held to its rate limit before a caller sees it.
pub struct Session {
    /// The connection to the guest.
    channel: Box<dyn Channel>,
    /// Puts the bytes from the guest together into messages, and checks each.
    decoder: Decoder<GuestMsg>,
    /// How many messages of each kind the guest may still send now.
    limiter: RateLimiter,
    /// What the agent says it is. Only for the activity log; never trusted for identity.
    pub agent: String,
    /// What receives a builder's `Progress` messages, which `recv` never returns.
    progress: Option<OnProgress>,
    /// The moment by which the guest must have sent the hello or the answer.
    deadline: Option<Instant>,
    /// The Space whose guest this is, for the development log.
    space: String,
    /// How many pieces of a packed home were asked for and have not come yet. A piece that was not
    /// asked for is dropped.
    pulls: u32,
    /// What the agent said that it can do. `None` until it was asked.
    abilities: Option<Vec<String>>,
}

impl Session {
    /// Waits for the agent's hello and answers it.
    pub fn open(channel: Box<dyn Channel>, session_id: u64) -> Result<Self, EngineError> {
        Self::open_within(channel, session_id, None)
    }

    /// Opens a session like [`Self::open`], but the hello must come within `within`, whatever else
    /// the guest sends first: a guest that sends Progress or trickles bytes must not keep every
    /// other Space from opening. The channel's own read timeout bounds each read.
    pub fn open_within(
        channel: Box<dyn Channel>,
        session_id: u64,
        within: Option<Duration>,
    ) -> Result<Self, EngineError> {
        // Nothing is known of the guest yet; the deadline counts from now.
        let mut s = Self {
            channel,
            decoder: Decoder::new(),
            limiter: RateLimiter::new(RateLimits::default()),
            agent: String::new(),
            progress: None,
            deadline: within.map(|w| Instant::now() + w),
            space: "-".into(),
            pulls: 0,
            abilities: None,
        };
        // The first message must be the hello.
        let first = s.recv();
        s.deadline = None;
        match first? {
            GuestMsg::Hello { agent } => s.agent = agent,
            _ => {
                return Err(EngineError::Protocol(
                    "the agent did not say hello first".into(),
                ))
            }
        }
        s.send(&HostMsg::HelloAck {
            session: session_id,
        })?;
        Ok(s)
    }

    /// Sets the Space whose guest this is, for the development log.
    pub fn of_space(mut self, id: &str) -> Self {
        self.space = id.into();
        self
    }

    /// Sets `f` as the receiver of every `Progress` the guest sends from now on.
    pub fn on_progress(
        &mut self,
        f: impl FnMut(sealedoff_protocol::Stage, u64, u64) + Send + 'static,
    ) {
        self.progress = Some(Box::new(f));
    }

    /// Sends the guest a message.
    pub fn send(&mut self, msg: &HostMsg) -> Result<(), EngineError> {
        let frame = encode(msg).map_err(|e| EngineError::Protocol(e.to_string()))?;
        self.channel.write_all(&frame)?;
        Ok(())
    }

    /// Returns the guest's next message. Messages over the rate limit are dropped, and `Progress`
    /// goes to its own receiver.
    pub fn recv(&mut self) -> Result<GuestMsg, EngineError> {
        let mut buf = [0u8; 4096];
        loop {
            // A guest that keeps sending other messages must not extend its time.
            if self.deadline.is_some_and(|d| Instant::now() >= d) {
                return Err(EngineError::Protocol(
                    "the agent did not answer in time".into(),
                ));
            }
            while let Some(msg) = self
                .decoder
                .next_msg()
                .map_err(|e| EngineError::Protocol(e.to_string()))?
            {
                // A piece of the packed home is counted against the pieces asked for, not against
                // the rate limit: a guest can't send more pieces than the host asked for.
                if matches!(msg, GuestMsg::HomeData { .. }) {
                    if self.pulls == 0 {
                        continue;
                    }
                    self.pulls -= 1;
                } else if !self.limiter.allow(&msg) {
                    continue;
                }
                // Progress goes to its own receiver and is no answer.
                if let GuestMsg::Progress { stage, done, total } = msg {
                    if let Some(p) = self.progress.as_mut() {
                        p(stage, done, total);
                    }
                    continue;
                }
                return Ok(msg);
            }
            // No whole message is left, so read more bytes.
            let n = self.channel.read(&mut buf)?;
            if n == 0 {
                return Err(EngineError::Protocol("the agent closed the channel".into()));
            }
            self.decoder.push(&buf[..n]);
        }
    }

    /// Waits at most `within` for the first message that `pick` accepts; other messages are
    /// skipped.
    #[track_caller]
    fn wait_for<T>(
        &mut self,
        within: Duration,
        mut pick: impl FnMut(GuestMsg) -> Option<T>,
    ) -> Result<T, EngineError> {
        let (asked, by) = (Instant::now(), std::panic::Location::caller());
        self.deadline = Some(asked + within);
        // The deadline counts for the whole wait, not for each message.
        let got = loop {
            match self.recv().map(&mut pick) {
                Ok(None) => {}
                Ok(Some(t)) => break Ok(t),
                Err(e) => break Err(e),
            }
        };
        self.deadline = None;
        // The development log names answers that took long, with the line that asked.
        let slow = Duration::from_millis(250);
        sealedoff_devlog::took("agent", &self.space, asked, slow, || {
            let how = if got.is_ok() {
                "answered"
            } else {
                "gave no answer to"
            };
            format!("the guest {how} {}:{}", by.file(), by.line())
        });
        got
    }

    /// Pings the agent, and returns how long the answer took.
    pub fn ping(&mut self, seq: u64) -> Result<Duration, EngineError> {
        let t = Instant::now();
        self.send(&HostMsg::Ping { seq })?;
        self.wait_for(ANSWER, |m| {
            matches!(m, GuestMsg::Pong { seq: s } if s == seq).then_some(())
        })?;
        Ok(t.elapsed())
    }

    /// Returns the agent's next answer, which is the body of a `Notification`.
    #[track_caller]
    fn reply(&mut self) -> Result<String, EngineError> {
        self.wait_for(ANSWER, |m| match m {
            GuestMsg::Notification { body, .. } => Some(body),
            _ => None,
        })
    }

    /// Gives a throwaway a file, read-only in its Downloads. Returns the agent's answer: "saved
    /// `<name>`", or what went wrong.
    pub fn put_file(&mut self, name: &str, bytes: &[u8]) -> Result<String, EngineError> {
        let chunks: Vec<&[u8]> = if bytes.is_empty() {
            vec![&[]]
        } else {
            bytes.chunks(sealedoff_protocol::MAX_FILE_CHUNK).collect()
        };
        for (i, c) in chunks.iter().enumerate() {
            self.send(&HostMsg::PutFile {
                name: name.into(),
                data: c.to_vec(),
                first: i == 0,
                last: i + 1 == chunks.len(),
            })?;
        }
        self.reply()
    }

    /// Opens a file given with [`Self::put_file`], in the app for its type.
    pub fn open_file(&mut self, name: &str) -> Result<String, EngineError> {
        self.send(&HostMsg::OpenFile { name: name.into() })?;
        self.reply()
    }

    /// Opens a link in the Space's browser.
    pub fn open_link(&mut self, url: &str) -> Result<String, EngineError> {
        self.send(&HostMsg::OpenLink { url: url.into() })?;
        self.reply()
    }

    /// Tells the Space that the user handed it a device, which is now attached. Returns whether the
    /// Space's user can use the device and, for a drive, whether it could be read.
    pub fn device(&mut self, drive: bool) -> Result<(bool, bool), EngineError> {
        self.send(&HostMsg::Device { drive })?;
        self.wait_for(DEVICE_ANSWER, |m| match m {
            GuestMsg::DeviceReady { found, readable } => Some((found, readable)),
            _ => None,
        })
    }

    /// Tells the Space that its device is about to go. Returns whether the Space finished with it
    /// (a drive is written out and closed). The device goes whatever the answer is, and also when
    /// none comes in time.
    pub fn device_leaving(&mut self) -> Result<bool, EngineError> {
        self.send(&HostMsg::DeviceLeaving)?;
        self.wait_for(DEVICE_LEAVING, |m| match m {
            GuestMsg::DeviceDone { clean } => Some(clean),
            _ => None,
        })
    }

    /// Asks a Space that is to receive files how many bytes are free in its home.
    pub fn room(&mut self) -> Result<u64, EngineError> {
        self.send(&HostMsg::Room)?;
        self.wait_for(ANSWER, |m| match m {
            GuestMsg::Room { free } => Some(free),
            _ => None,
        })
    }

    /// Sends the files of a Space file, packed as they are in that file, to be unpacked into the
    /// home. `from` must give exactly `size` bytes with the hash `sha256`; otherwise the last piece
    /// is never sent, and the guest does not count what came as complete. Returns the code of the
    /// rule the files broke, or none.
    pub fn home_unpack(
        &mut self,
        from: &mut dyn std::io::Read,
        size: u64,
        sha256: &str,
        entries: u64,
        bytes: u64,
    ) -> Result<Option<String>, EngineError> {
        use sha2::Digest;
        // Tell the guest what will come, so that it can check it.
        self.send(&HostMsg::HomeUnpack {
            size,
            entries,
            bytes,
        })?;
        // Send the bytes on as they are read, and work out their hash meanwhile.
        let mut hash = sha2::Sha256::new();
        let mut sent = 0u64;
        let mut buf = vec![0u8; sealedoff_protocol::MAX_FILE_CHUNK];
        loop {
            let n = from.read(&mut buf)?;
            if n == 0 {
                break;
            }
            sent += n as u64;
            if sent > size {
                break;
            }
            hash.update(&buf[..n]);
            self.send(&HostMsg::HomeBytes {
                data: buf[..n].to_vec(),
                last: false,
            })?;
        }
        let same = crate::hex(&hash.finalize()) == sha256;
        if sent != size || !same {
            // This is not the part that the file's card promised, so the guest is never told that
            // it is complete.
            return Ok(Some(Code::PartDiffers.as_str().into()));
        }
        self.send(&HostMsg::HomeBytes {
            data: Vec::new(),
            last: true,
        })?;
        self.wait_for(HOME_ANSWER, |m| match m {
            GuestMsg::HomeUnpacked { code } => Some((!code.is_empty()).then_some(code)),
            _ => None,
        })
    }

    /// Has the guest pack its home, and writes at most `most` packed bytes to `out`. Returns what
    /// the guest said of it: the code of the rule that packing broke (or none), and how many
    /// entries, bytes and left-out things there were.
    pub fn home_pack(
        &mut self,
        out: &mut dyn std::io::Write,
        most: u64,
    ) -> Result<(Option<String>, u64, u64, u64), EngineError> {
        self.send(&HostMsg::HomePack)?;
        let mut got = 0u64;
        loop {
            // Ask for one piece at a time, until the guest says it was the last.
            self.pulls += 1;
            self.send(&HostMsg::HomePull)?;
            let (data, last) = self.wait_for(HOME_ANSWER, |m| match m {
                GuestMsg::HomeData { data, last } => Some((data, last)),
                _ => None,
            })?;
            // Stop a guest that sends more than is allowed.
            got += data.len() as u64;
            if got > most {
                return Ok((Some(Code::TooMuch.as_str().into()), 0, 0, 0));
            }
            out.write_all(&data)?;
            if last {
                break;
            }
        }
        self.wait_for(HOME_ANSWER, |m| match m {
            GuestMsg::HomePacked {
                code,
                entries,
                bytes,
                left_out,
            } => Some(((!code.is_empty()).then_some(code), entries, bytes, left_out)),
            _ => None,
        })
    }

    /// Announces files from another Space, which will arrive in `From other Spaces/<from>/`.
    pub fn receive_start(&mut self, transfer: u32, from: &str) -> Result<(), EngineError> {
        self.send(&HostMsg::ReceiveStart {
            transfer,
            from: from.into(),
        })
    }

    /// Sends the name of the next file or folder; a file's bytes follow with
    /// [`Self::receive_data`].
    pub fn receive_entry(
        &mut self,
        transfer: u32,
        path: &[String],
        folder: bool,
        modified: u64,
    ) -> Result<(), EngineError> {
        self.send(&HostMsg::ReceiveEntry {
            transfer,
            path: path.to_vec(),
            folder,
            modified,
        })
    }

    /// Sends part of the current file's bytes; `last` marks the end of the file.
    pub fn receive_data(
        &mut self,
        transfer: u32,
        data: &[u8],
        last: bool,
    ) -> Result<(), EngineError> {
        self.send(&HostMsg::ReceiveData {
            transfer,
            data: data.to_vec(),
            last,
        })
    }

    /// Says that everything was sent. Returns the names the top-level entries were given, or `None`
    /// if the guest could not receive the files.
    pub fn receive_commit(&mut self, transfer: u32) -> Result<Option<Vec<String>>, EngineError> {
        self.send(&HostMsg::ReceiveCommit { transfer })?;
        self.wait_for(LONG_ANSWER, |m| match m {
            GuestMsg::Received {
                transfer: t,
                ok,
                names,
            } if t == transfer => Some(ok.then_some(names)),
            _ => None,
        })
    }

    /// Returns whether the agent has the ability `what`. It is asked once for each connection.
    ///
    /// An agent before 0.7.0 would close the connection over the question, so it isn't asked. That is
    /// the one thing its version is read for: everything newer says itself what it can do.
    pub fn can(&mut self, what: &str) -> Result<bool, EngineError> {
        if self.abilities.is_none() {
            let version = self.agent.rsplit(' ').next().unwrap_or_default();
            let mut parts = version.split('.').map(|n| n.parse::<u32>().unwrap_or(0));
            let is = (parts.next().unwrap_or(0), parts.next().unwrap_or(0));
            self.abilities = Some(if is < (0, 7) {
                Vec::new()
            } else {
                self.send(&HostMsg::Abilities)?;
                self.wait_for(ANSWER, |m| match m {
                    GuestMsg::Abilities { known } => Some(known),
                    _ => None,
                })?
            });
        }
        let known = self.abilities.iter().flatten();
        Ok(known.into_iter().any(|a| a == what))
    }

    /// Says that a project called `name` follows, with at most so many entries and bytes.
    pub fn project_start(
        &mut self,
        name: &str,
        entries: u64,
        bytes: u64,
    ) -> Result<(), EngineError> {
        self.send(&HostMsg::ProjectStart {
            name: name.into(),
            entries,
            bytes,
        })
    }

    /// Sends the next part of the packed project.
    pub fn project_bytes(&mut self, data: &[u8]) -> Result<(), EngineError> {
        self.send(&HostMsg::ProjectBytes {
            data: data.to_vec(),
        })
    }

    /// Says that the project is complete and how much it had, and returns what became of it.
    pub fn project_end(&mut self, entries: u64, bytes: u64) -> Result<ProjectEnd, EngineError> {
        self.send(&HostMsg::ProjectDone { entries, bytes })?;
        self.wait_for(LONG_ANSWER, |m| match m {
            GuestMsg::ProjectEnded(end) => Some(end),
            _ => None,
        })
    }

    /// Gives up a send: the guest deletes what it has written of it.
    pub fn receive_abort(&mut self, transfer: u32) -> Result<(), EngineError> {
        self.send(&HostMsg::ReceiveAbort { transfer })
    }

    /// Opens the Files app at `path` under the home. A file is shown selected in its folder.
    pub fn open_files(&mut self, path: &[String]) -> Result<String, EngineError> {
        self.send(&HostMsg::OpenFiles {
            path: path.to_vec(),
        })?;
        self.reply()
    }

    /// Turns "Open links in a new throwaway" on or off in the guest (PO-3).
    pub fn link_rule(&mut self, on: bool) -> Result<String, EngineError> {
        self.send(&HostMsg::LinkRule { on })?;
        self.reply()
    }

    /// Asks the agent to start a catalog app; returns its answer.
    pub fn launch(&mut self, app_id: &str) -> Result<String, EngineError> {
        self.send(&HostMsg::Launch {
            app_id: app_id.into(),
        })?;
        self.reply()
    }

    /// Has the Space write everything to its disk, before a pause. This waits for five seconds at
    /// most: what an app has not written by then is in its memory, which the pause keeps too. An agent
    /// that doesn't know the message is not asked.
    pub fn write_out(&mut self) -> Result<(), EngineError> {
        if !self.can(ABILITY_PAUSE)? {
            return Ok(());
        }
        self.send(&HostMsg::WriteOut)?;
        self.wait_for(Duration::from_secs(5), |m| {
            matches!(m, GuestMsg::WrittenOut).then_some(())
        })
    }

    /// Tells the Space the present time, after a pause, if its agent knows the message.
    pub fn set_clock(&mut self) -> Result<(), EngineError> {
        if !self.can(ABILITY_PAUSE)? {
            return Ok(());
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        self.send(&HostMsg::Clock {
            ms: now.as_millis() as u64,
        })
    }

    /// Starts an app of a kit. The guest is told whether the kit's assistant may work without
    /// asking, and the GitHub project the Space was started for.
    pub fn launch_kit(
        &mut self,
        app_id: &str,
        without_asking: bool,
        project: Option<String>,
    ) -> Result<String, EngineError> {
        self.send(&HostMsg::LaunchKit {
            app_id: app_id.into(),
            without_asking,
            project,
        })?;
        self.reply()
    }

    /// Adds and removes packages in a builder VM, and waits for the agent's answer. A failure comes
    /// back in the package manager's own words, as [`EngineError::Build`]; the same goes for the
    /// other requests to a builder below.
    pub fn system_change(&mut self, add: &[String], remove: &[String]) -> Result<(), EngineError> {
        self.send(&HostMsg::SystemChange {
            add: add.to_vec(),
            remove: remove.to_vec(),
        })?;
        self.changed()
    }

    /// Writes a kit's files in a builder VM, or removes the files of kits that were taken out.
    pub fn kit_files(
        &mut self,
        write: &[sealedoff_protocol::KitFile],
        remove: &[String],
    ) -> Result<(), EngineError> {
        self.send(&HostMsg::KitFiles {
            write: write.to_vec(),
            remove: remove.to_vec(),
        })?;
        self.changed()
    }

    /// Has a builder VM download, check and unpack a kit's pinned files, or remove those of kits
    /// that were taken out.
    pub fn kit_fetch(
        &mut self,
        fetch: &[sealedoff_protocol::KitFetch],
        remove: &[String],
    ) -> Result<(), EngineError> {
        self.send(&HostMsg::KitFetch {
            fetch: fetch.to_vec(),
            remove: remove.to_vec(),
        })?;
        self.changed()
    }

    /// Brings every package in a builder VM up to date. Returns the packages that changed, by name;
    /// the list is empty when none did.
    pub fn system_upgrade(
        &mut self,
    ) -> Result<Vec<sealedoff_protocol::PackageChange>, EngineError> {
        self.send(&HostMsg::SystemUpgrade)?;
        let mut changes = Vec::new();
        // The list of changes may come in several messages, before the answer.
        let body = self.wait_for(BUILD_ANSWER, |m| match m {
            GuestMsg::Updated { changes: more, .. } => {
                match capped(&mut changes, more, crate::templates::MAX_CHANGES) {
                    Err(e) => Some(Err(e)),
                    Ok(()) => None,
                }
            }
            GuestMsg::Notification { title, body } if title == ABOUT_SYSTEM => Some(Ok(body)),
            _ => None,
        })??;
        match body.as_str() {
            UNCHANGED => Ok(Vec::new()),
            // An older agent does not say which packages changed, only that something did.
            CHANGED if changes.is_empty() => Ok(vec![sealedoff_protocol::PackageChange {
                name: "packages".into(),
                old: String::new(),
                new: "newer".into(),
            }]),
            CHANGED => Ok(changes),
            _ => Err(EngineError::Build(body)),
        }
    }

    /// Has the apps in a builder VM's image translated into `languages` and no others.
    pub fn translations(&mut self, languages: &[String]) -> Result<(), EngineError> {
        self.send(&HostMsg::Translations {
            languages: languages.to_vec(),
        })?;
        self.changed()
    }

    /// Returns the apps the image holds, `max` at most.
    pub fn list_apps(
        &mut self,
        max: usize,
    ) -> Result<Vec<sealedoff_protocol::InstalledApp>, EngineError> {
        self.send(&HostMsg::ListApps)?;
        let mut all = Vec::new();
        self.wait_for(LONG_ANSWER, |m| match m {
            GuestMsg::Apps { apps, last } => match capped(&mut all, apps, max) {
                Err(e) => Some(Err(e)),
                Ok(()) => last.then_some(Ok(())),
            },
            _ => None,
        })??;
        Ok(all)
    }

    /// Fetches the repository's desktop apps (`max` at most), then their icons as checked pixels. A
    /// failure comes back in the agent's words. Each batch is handed over as it arrives, so the
    /// screen can show the list while it grows.
    pub fn fetch_catalog_with(
        &mut self,
        max: usize,
        mut on_entries: impl FnMut(&[sealedoff_protocol::CatalogEntry]),
        mut on_icons: impl FnMut(&[sealedoff_protocol::AppIcon]),
    ) -> Result<crate::templates::Catalog, EngineError> {
        self.send(&HostMsg::FetchCatalog)?;
        // What has come so far, and whether the list is complete.
        let mut all = Vec::new();
        let mut icons = Vec::new();
        let mut catalog_done = false;
        // The list comes first, in batches, then the icons.
        self.wait_for(LONG_ANSWER, |m| match m {
            GuestMsg::Catalog { entries, last } if !catalog_done => {
                // Show the batch, then add it to the list.
                on_entries(&entries);
                if let Err(e) = capped(&mut all, entries, max) {
                    return Some(Err(e));
                }
                catalog_done = last;
                None
            }
            // Icons are accepted only after the whole list, and only for the apps in it.
            GuestMsg::Icons { icons: batch, last } if catalog_done => {
                let known: Vec<_> = batch
                    .into_iter()
                    .filter(|i| all.iter().any(|e| e.id == i.id))
                    .collect();
                on_icons(&known);
                if let Err(e) = capped(&mut icons, known, max) {
                    return Some(Err(e));
                }
                last.then_some(Ok(()))
            }
            GuestMsg::Notification { title, body } if title == ABOUT_CATALOG => {
                Some(Err(EngineError::Build(body)))
            }
            _ => None,
        })??;
        Ok((all, icons, Vec::new()))
    }

    /// Returns the repository's packages without a window, `max` at most. The builder must have fetched
    /// the catalog before.
    pub fn fetch_tools(
        &mut self,
        max: usize,
    ) -> Result<Vec<sealedoff_protocol::ToolEntry>, EngineError> {
        self.send(&HostMsg::FetchTools)?;
        let mut all = Vec::new();
        self.wait_for(LONG_ANSWER, |m| match m {
            GuestMsg::Tools { entries, last } => match capped(&mut all, entries, max) {
                Err(e) => Some(Err(e)),
                Ok(()) => last.then_some(Ok(())),
            },
            GuestMsg::Notification { title, body } if title == ABOUT_CATALOG => {
                Some(Err(EngineError::Build(body)))
            }
            _ => None,
        })??;
        Ok(all)
    }

    /// Runs the script that a test brought into the home, and returns what it printed. Only an image
    /// built for the self-tests can do that.
    pub fn run_check_script(&mut self) -> Result<String, EngineError> {
        self.send(&HostMsg::Install {
            app_id: "dev.sealedoff.script-check".into(),
        })?;
        self.wait_for(LONG_ANSWER, |m| match m {
            GuestMsg::Notification { title, body } if title == "install" => Some(body),
            _ => None,
        })
    }

    /// Has the agent delete everything `service` kept, and start it again. Returns whether all of it is
    /// gone.
    pub fn service_empty(
        &mut self,
        service: sealedoff_protocol::Service,
    ) -> Result<bool, EngineError> {
        self.send(&HostMsg::ServiceEmpty { service })?;
        self.wait_for(LONG_ANSWER, |m| match m {
            GuestMsg::ServiceEmptied { ok } => Some(ok),
            _ => None,
        })
    }

    /// Waits for the builder's answer to a change, which is either done or what went wrong in its
    /// own words. Its "progress" messages in between only show that it is alive.
    #[track_caller]
    fn changed(&mut self) -> Result<(), EngineError> {
        let answer = self.wait_for(BUILD_ANSWER, |m| match m {
            GuestMsg::Notification { title, body } if title == ABOUT_SYSTEM => Some(body),
            _ => None,
        })?;
        if answer == CHANGED {
            Ok(())
        } else {
            Err(EngineError::Build(answer))
        }
    }

    /// Hands the agent the Space's start-up folder, file by file. Nothing answers: a folder that did
    /// not arrive whole is found when it is to run.
    pub fn startup_send(&mut self, folder: &crate::startup::Handed) -> Result<(), EngineError> {
        for f in &folder.files {
            let mut parts = f.data.chunks(sealedoff_protocol::MAX_FILE_CHUNK).peekable();
            let mut first = true;
            // A file with nothing in it is one part too.
            loop {
                let data = parts.next().unwrap_or_default().to_vec();
                let last = parts.peek().is_none();
                self.send(&HostMsg::StartupFile {
                    path: f.path.clone(),
                    mode: f.mode,
                    data,
                    first,
                    last,
                })?;
                first = false;
                if last {
                    break;
                }
            }
        }
        if let Some(p) = folder.packed {
            if !self.can(sealedoff_protocol::ABILITY_STARTUP_PACKED)? {
                return Err(EngineError::Protocol(
                    "its system is older than start-up scripts from a Space file: update its template"
                        .into(),
                ));
            }
            self.send(&HostMsg::StartupPacked {
                entries: p.entries,
                bytes: p.bytes,
            })?;
        }
        Ok(())
    }

    /// Returns whether the script was asked for since the Space started. A Space that was resumed from
    /// a pause has run it, and is not handed it again.
    pub fn startup_was_run(&mut self) -> Result<bool, EngineError> {
        let what = StartupWhat::Script;
        self.send(&HostMsg::StartupAsk { what, from: 0 })?;
        self.wait_for(ANSWER, |m| match m {
            GuestMsg::Startup {
                what: StartupWhat::Script,
                state,
                ..
            } => Some(state != StartupState::NotRun),
            _ => None,
        })
    }

    /// Has the agent run the start-up folder's script as root, or its check as the ordinary user,
    /// for `within` seconds at most, and waits until that has ended. `printed` is given what it
    /// prints as it comes. Returns how it went.
    pub fn startup_run(
        &mut self,
        what: StartupWhat,
        within: u32,
        mut printed: impl FnMut(&[u8]),
    ) -> Result<StartupSaid, EngineError> {
        let within = within.clamp(1, sealedoff_protocol::MAX_STARTUP_WITHIN);
        self.send(&match what {
            StartupWhat::Script => HostMsg::StartupRun { within },
            StartupWhat::Check => HostMsg::StartupCheck { within },
        })?;
        // The agent ends the run by itself when its time is over. Should the agent say nothing of
        // that, this wait ends a little later.
        let until = Instant::now() + Duration::from_secs(within.into()) + ANSWER;
        let (mut output, mut asked) = (Vec::new(), false);
        loop {
            let part = self.wait_for(ANSWER, |m| match m {
                GuestMsg::Startup {
                    what: of,
                    state,
                    exit,
                    seconds,
                    from,
                    output,
                    more,
                    cut,
                } if of == what => Some((state, exit, seconds, from, output, more, cut)),
                _ => None,
            })?;
            let (state, exit, seconds, from, bytes, more, cut) = part;
            // A part counts only where it goes on from what is here already.
            if from as usize == output.len() {
                printed(&bytes);
                output.extend(bytes);
            }
            let going = state == StartupState::Running;
            // The first answer of a run that was going before says nothing of this one.
            if !going && !more && asked {
                return Ok(StartupSaid {
                    state,
                    exit,
                    seconds,
                    output,
                    cut,
                });
            }
            if Instant::now() >= until {
                return Err(EngineError::Protocol(
                    "the Space did not say how its start-up script ended".into(),
                ));
            }
            if !more {
                std::thread::sleep(Duration::from_millis(200));
            }
            asked = true;
            let from = output.len() as u32;
            self.send(&HostMsg::StartupAsk { what, from })?;
        }
    }

    /// Returns how many messages were dropped because they were over their rate limit.
    pub fn dropped(&self) -> u64 {
        self.limiter.dropped
    }
}

/// How a run of a Space's start-up script, or of its check, went, in the Space's own words.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupSaid {
    pub state: StartupState,
    /// What it ended with; counts only when it ended by itself.
    pub exit: i32,
    pub seconds: u32,
    /// What it printed, as far as it was kept.
    pub output: Vec<u8>,
    /// Whether it printed more than was kept.
    pub cut: bool,
}

/// Appends a batch of a builder's list to `v`. Fails if the list would be longer than `max`.
pub(crate) fn capped<T>(v: &mut Vec<T>, more: Vec<T>, max: usize) -> Result<(), EngineError> {
    if v.len() + more.len() > max {
        return Err(EngineError::Protocol(
            "the guest sent too long a list".into(),
        ));
    }
    v.extend(more);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sealedoff_protocol::Stage;
    use std::io::Write;
    use std::os::unix::net::UnixStream;

    /// A guest that sends a Pong now and then but never the answer is waited for only so long, and
    /// the next request can still be made.
    #[test]
    fn a_guest_that_only_says_it_is_alive_never_holds_an_answer_open() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        ours.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        std::thread::spawn(move || {
            let mut t = theirs;
            let hello = GuestMsg::Hello { agent: "t".into() };
            let _ = t.write_all(&encode(&hello).unwrap());
            for seq in 0..400u64 {
                if t.write_all(&encode(&GuestMsg::Pong { seq }).unwrap())
                    .is_err()
                {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        let mut s = Session::open(Box::new(ours), 1).unwrap();
        let t0 = Instant::now();
        let never = s.wait_for(Duration::from_millis(500), |m| {
            matches!(m, GuestMsg::Notification { .. }).then_some(())
        });
        assert!(never.is_err());
        assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
        s.wait_for(Duration::from_secs(2), |m| {
            matches!(m, GuestMsg::Pong { .. }).then_some(())
        })
        .unwrap();
    }

    /// A guest that sends only Progress, and never its hello, is given up when the time for the
    /// hello is over.
    #[test]
    fn a_guest_that_only_sends_progress_never_holds_the_hello_open() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        std::thread::spawn(move || {
            let mut t = theirs;
            for i in 0..200u64 {
                let m = encode(&GuestMsg::Progress {
                    stage: Stage::Packages,
                    done: i,
                    total: 1000,
                })
                .unwrap();
                if t.write_all(&m).is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        ours.set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let t0 = Instant::now();
        let r = Session::open_within(Box::new(ours), 1, Some(Duration::from_millis(600)));
        assert!(r.is_err());
        assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
    }
}
