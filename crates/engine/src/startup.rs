// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps a Space's start-up script, decides whether it may run, and remembers how it went.
//!
//! A start-up script is a small folder of files. Its file `run` is run as root inside the Space at
//! each start, before the apps open, and sets the Space up: names, certificates, servers. It is the
//! one program of a Space that is root, and only if the Space's owner let it be: the folder arrives
//! switched off, and the yes is for that very folder, by its hash.
//!
//! The folder is kept on the Mac, in a sealed record, and handed to the Space at each start. So no
//! program in the Space can change what runs, and a folder that was changed behind the engine's
//! back is not run.
//!
//! How it works:
//! 1. [`SpaceManager::set_startup`] takes a folder and the names that are the Space's own. The
//!    firewall never looks those names up for the Space and lets nothing out to them
//!    ([`own_names`]), whether the script is on, off or has failed: a script that did not make a
//!    name its Space's own must not leave it to the internet.
//! 2. [`SpaceManager::allow_startup`] gives the yes, and [`SpaceManager::stop_startup`] takes it
//!    away. A Space that may run a script is handed no device.
//! 3. [`SpaceManager::startup_folder`] returns the folder for a start, if the yes stands and the
//!    folder is the one it was given for.
//! 4. [`SpaceManager::startup_ran`] keeps how a run went and what it printed, for a few runs.
//! 5. A clone gets a copy of the folder, the names and the yes ([`SpaceManager::copy_startup`]): it
//!    is the same script, let run by the same owner on the same Mac. What the runs printed is not
//!    copied.
//!
//! Where it fits:
//! - `session.rs` sends the folder to the Space's agent and asks how the run goes;
//!   `crates/guest-agent/src/startup.rs` runs it.
//! - `firewall/mod.rs` puts the names into the Space's rules, and `devices.rs` asks
//!   [`SpaceRecord::runs_as_root`].
//! - `crates/desktop-macos/src/startup.rs` runs the script when the app opens a Space, and
//!   `crates/host/src/engine/startup.rs` has the app's commands: the engine itself has the user
//!   choose the folder and asks for the yes.
//! - The developer's command line (`crates/cli/src/startup.rs`) calls all of it too.

use crate::record::SpaceRecord;
use crate::sealed::Record;
use crate::{EngineError, SpaceManager};
use sealedoff_firewall::{Action, Place, Rule};
use sealedoff_netbroker::clean_host_name;
use sealedoff_protocol::{
    startup_mode_ok, startup_path_ok, StartupState, StartupWhat, MAX_STARTUP_BYTES,
    MAX_STARTUP_FILES, STARTUP_CHECK, STARTUP_PACKED, STARTUP_RUN,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The most names a Space may call its own.
pub const MAX_NAMES: usize = 16;

/// How many runs are remembered.
pub const MAX_RUNS: usize = 5;

/// The ids of the firewall rules for a Space's own names count down from here, so that they are
/// none of the ids the Space's other rules have.
const FIRST_RULE: u32 = u32::MAX;

/// Why a start-up script was not taken, or may not run.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum StartupError {
    #[error("{0} can't have a start-up script: {1}")]
    NotThisSpace(String, &'static str),
    #[error("{0} has no start-up script")]
    None(String),
    #[error("the start-up folder has no file `run` that can be run")]
    NoRun,
    #[error("the start-up folder is too large: at most {MAX_STARTUP_FILES} files and 16 MiB")]
    TooLarge,
    #[error("{0} can't be a file of a start-up folder")]
    File(String),
    #[error("{0} can't be a name of a Space's own: a website's name, and more than an ending")]
    Name(String),
    #[error("a Space has at most {MAX_NAMES} names of its own")]
    Names,
    #[error("{1} is a website {0} is to reach, or one that a kit in it needs")]
    NameInUse(String, String),
    #[error("the start-up folder kept for {0} is not the one that was set: set it again")]
    Changed(String),
}

/// One file of a start-up folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupFile {
    /// Its path in the folder, with `/` between the names.
    pub path: String,
    /// 0o755 for a file that can be run, else 0o644.
    pub mode: u32,
    pub data: Vec<u8>,
}

/// What a packed start-up folder unpacks to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Packed {
    pub entries: u64,
    pub bytes: u64,
}

/// A start-up folder on its way into its Space: its files, or the one file it is packed in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Handed {
    pub files: Vec<StartupFile>,
    pub packed: Option<Packed>,
}

/// What a Space's record says about its start-up script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    /// The SHA-256 of the folder and the names.
    pub sha256: String,
    /// The names that are the Space's own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    pub files: u32,
    pub bytes: u64,
    /// Whether the folder has a `check`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub check: bool,
    /// What it unpacks to, if it came in a Space file. It is then kept as it came, packed, and is opened
    /// only inside the Space; nobody on the Mac has looked into it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub packed: Option<Packed>,
    /// The hash the owner's yes was given for. The script may run only while this is the folder's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowed: Option<String>,
}

impl Kept {
    /// Returns whether the owner let this very folder run.
    pub fn may_run(&self) -> bool {
        self.allowed.as_deref() == Some(self.sha256.as_str())
    }
}

/// How one run went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ran {
    /// When it began, in seconds since 1970.
    pub at: u64,
    /// `script` or `check`.
    pub what: String,
    /// `ended`, `timedOut` or `notStarted`.
    pub state: String,
    /// What it ended with, if it ended by itself.
    pub exit: i32,
    pub seconds: u32,
    /// What it printed. Bytes that are no text are shown as such.
    pub output: String,
    /// Whether it printed more than was kept.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cut: bool,
}

impl Ran {
    /// Returns what is kept of a run that has just gone as the Space `said`.
    pub fn of(what: StartupWhat, said: &crate::session::StartupSaid) -> Ran {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        Ran {
            at: now.saturating_sub(said.seconds.into()),
            what: what_word(what).into(),
            state: state_word(said.state).into(),
            exit: said.exit,
            seconds: said.seconds,
            output: String::from_utf8_lossy(&said.output).into_owned(),
            cut: said.cut,
        }
    }

    /// Returns whether it ended by itself with 0.
    pub fn ok(&self) -> bool {
        self.state == state_word(StartupState::Ended) && self.exit == 0
    }
}

/// Returns the word for `state` in records and answers.
pub fn state_word(state: StartupState) -> &'static str {
    match state {
        StartupState::NotRun => "notRun",
        StartupState::Running => "running",
        StartupState::Ended => "ended",
        StartupState::TimedOut => "timedOut",
        StartupState::NotStarted => "notStarted",
    }
}

/// Returns the word for `what` in records and answers.
pub fn what_word(what: StartupWhat) -> &'static str {
    match what {
        StartupWhat::Script => "script",
        StartupWhat::Check => "check",
    }
}

impl SpaceRecord {
    /// Returns whether a program of this Space may be root: it has a start-up script that its owner
    /// let run.
    pub fn runs_as_root(&self) -> bool {
        self.startup.as_ref().is_some_and(Kept::may_run)
    }
}

/// Returns the firewall rules that keep `r`'s own names from the internet. They come before every
/// other rule of the Space, so that nothing the Space allows opens one of them.
pub(crate) fn own_names(r: &SpaceRecord) -> Vec<Rule> {
    let names = r.startup.iter().flat_map(|s| &s.names);
    names
        .zip(0u32..)
        .map(|(name, i)| Rule {
            id: FIRST_RULE - i,
            action: Action::Block,
            to: Place::Name(name.clone()),
            ports: Default::default(),
            note: String::new(),
            on: true,
        })
        .collect()
}

/// Returns the folder and the names as the bytes that are kept and hashed: the names, then each file
/// with its path, mode and length before its contents.
fn pack(files: &[StartupFile], names: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    let text = |out: &mut Vec<u8>, s: &str| {
        out.extend((s.len() as u32).to_le_bytes());
        out.extend(s.as_bytes());
    };
    out.extend((names.len() as u32).to_le_bytes());
    for n in names {
        text(&mut out, n);
    }
    out.extend((files.len() as u32).to_le_bytes());
    for f in files {
        text(&mut out, &f.path);
        out.extend(f.mode.to_le_bytes());
        out.extend((f.data.len() as u64).to_le_bytes());
        out.extend(&f.data);
    }
    out
}

/// Reads the files from what [`pack`] wrote. Returns `None` for bytes it did not write.
fn unpack(mut b: &[u8]) -> Option<Vec<StartupFile>> {
    fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
        let (head, rest) = b.split_at_checked(n)?;
        *b = rest;
        Some(head)
    }
    fn number(b: &mut &[u8]) -> Option<u32> {
        Some(u32::from_le_bytes(take(b, 4)?.try_into().ok()?))
    }
    fn text(b: &mut &[u8]) -> Option<String> {
        let n = number(b)? as usize;
        String::from_utf8(take(b, n)?.to_vec()).ok()
    }
    for _ in 0..number(&mut b)? {
        text(&mut b)?;
    }
    let mut files = Vec::new();
    for _ in 0..number(&mut b)? {
        let path = text(&mut b)?;
        let mode = number(&mut b)?;
        let len = u64::from_le_bytes(take(&mut b, 8)?.try_into().ok()?);
        let data = take(&mut b, usize::try_from(len).ok()?)?.to_vec();
        files.push(StartupFile { path, mode, data });
    }
    b.is_empty().then_some(files)
}

/// The file of the folder that lists names of the Space's own, one to a line. A line that begins with
/// `#` is a comment.
pub const NAMES_FILE: &str = sealedoff_spacefile::source::STARTUP_NAMES;

/// Returns the names that the folder itself lists, as they are written.
fn names_in(files: &[StartupFile]) -> Vec<String> {
    let list = files.iter().find(|f| f.path == NAMES_FILE);
    let text = list.map(|f| String::from_utf8_lossy(&f.data).into_owned());
    sealedoff_spacefile::source::names_listed(&text.unwrap_or_default())
}

/// Reads the folder at `from` on this Mac as a start-up folder. A file that can be run stays one.
/// What the Mac or an editor leaves in a folder is left out. Anything but files and folders is
/// refused, a link too: the folder has to be whole by itself. It stops as soon as there is more than
/// a start-up folder may hold, so that a wrong folder is not read through.
pub fn read_folder(from: &std::path::Path) -> Result<Vec<StartupFile>, EngineError> {
    use std::io::Read;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    const NOT_ITS: &[&str] = &[".DS_Store", "__pycache__", ".git"];
    let (mut out, mut bytes) = (Vec::new(), 0u64);
    let mut dirs = vec![(from.to_path_buf(), String::new())];
    while let Some((dir, under)) = dirs.pop() {
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if NOT_ITS.iter().any(|n| name == *n) {
                continue;
            }
            let shown = format!("{under}{}", name.to_string_lossy());
            let Some(name) = name.to_str() else {
                return Err(StartupError::File(shown).into());
            };
            let (path, kind) = (format!("{under}{name}"), entry.file_type()?);
            if kind.is_dir() {
                dirs.push((entry.path(), format!("{path}/")));
                if dirs.len() > MAX_STARTUP_FILES {
                    return Err(StartupError::TooLarge.into());
                }
                continue;
            }
            if !kind.is_file() {
                return Err(StartupError::File(path).into());
            }
            let file = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(entry.path())?;
            let can_run = file.metadata()?.permissions().mode() & 0o111 != 0;
            // One byte more than there is room for shows that it is too much.
            let mut data = Vec::new();
            file.take(MAX_STARTUP_BYTES - bytes + 1)
                .read_to_end(&mut data)?;
            bytes += data.len() as u64;
            if bytes > MAX_STARTUP_BYTES || out.len() >= MAX_STARTUP_FILES {
                return Err(StartupError::TooLarge.into());
            }
            let mode = if can_run { 0o755 } else { 0o644 };
            out.push(StartupFile { path, mode, data });
        }
    }
    Ok(out)
}

/// Returns `files` in the order of their paths, if they can be a start-up folder.
fn checked(mut files: Vec<StartupFile>) -> Result<Vec<StartupFile>, StartupError> {
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let bytes: u64 = files.iter().map(|f| f.data.len() as u64).sum();
    if files.len() > MAX_STARTUP_FILES || bytes > MAX_STARTUP_BYTES {
        return Err(StartupError::TooLarge);
    }
    for (i, f) in files.iter().enumerate() {
        let twice = i > 0 && files[i - 1].path == f.path;
        if twice || !startup_path_ok(&f.path) || !startup_mode_ok(f.mode) {
            return Err(StartupError::File(f.path.clone()));
        }
    }
    let run = files.iter().find(|f| f.path == STARTUP_RUN);
    if !run.is_some_and(|f| f.mode == 0o755 && !f.data.is_empty()) {
        return Err(StartupError::NoRun);
    }
    Ok(files)
}

impl SpaceManager {
    /// Returns the sealed record that holds Space `id`'s start-up folder, or its runs.
    fn startup_record(id: &str, which: &str) -> String {
        format!("startup/{id}/{which}")
    }

    /// Returns whether Space `id` can have a start-up script.
    pub fn takes_startup(&self, id: &str) -> bool {
        matches!(self.startup_refusal(id), Ok(None))
    }

    /// Returns why Space `id` can't have a start-up script, or `None` if it can. A script is root in
    /// its Space and stays from start to start, so it is for a Space that is kept and is one
    /// person's ordinary Space.
    fn startup_refusal(&self, id: &str) -> Result<Option<&'static str>, EngineError> {
        let r = self.record(id)?;
        Ok(if r.is_mac() {
            Some("it is a Mac")
        } else if r.throwaway {
            Some("it is a throwaway")
        } else if r.disposable {
            Some("it erases its files each time it stops")
        } else if r.is_persona() || r.persona.is_some() {
            Some("it is a persona")
        } else if r.kind == crate::kinds::Kind::Vault {
            Some("it is a Vault")
        } else if r.setup {
            Some("it is the set-up of a template")
        } else {
            None
        })
    }

    /// Returns `names` in one form, sorted and once each, if Space `id` can call them its own.
    fn startup_names(&self, id: &str, names: &[String]) -> Result<Vec<String>, EngineError> {
        let r = self.record(id)?;
        let mut out = Vec::new();
        for typed in names {
            let bad = || StartupError::Name(typed.clone());
            let name = clean_host_name(typed).ok_or_else(bad)?;
            // A name by itself, an ending that is the public's, and a name nobody may ask for.
            if !name.contains('.')
                || sealedoff_spacefile::words::is_ending(&name)
                || !sealedoff_netbroker::may_ask(&name)
            {
                return Err(bad().into());
            }
            // A name the Space is to reach, or one under or above it, can't be the Space's own too:
            // one of the two would silently not hold.
            let kits = r.kits.iter().filter_map(|k| crate::kits::get(k));
            let needed = kits.flat_map(|k| k.sites.iter().map(|s| s.to_string()));
            let clash = r.allowlist.iter().cloned().chain(needed).find(|site| {
                sealedoff_firewall::is_under(site, &name)
                    || sealedoff_firewall::is_under(&name, site)
            });
            if let Some(site) = clash {
                return Err(StartupError::NameInUse(r.name.clone(), site).into());
            }
            out.push(name);
        }
        out.sort();
        out.dedup();
        if out.len() > MAX_NAMES {
            return Err(StartupError::Names.into());
        }
        Ok(out)
    }

    /// Gives Space `id` the start-up folder `files`, and `names` as names of its own. It replaces
    /// the one before. The script is off afterwards, whatever it was: the yes is for one folder.
    pub fn set_startup(
        &mut self,
        id: &str,
        files: Vec<StartupFile>,
        names: &[String],
    ) -> Result<Kept, EngineError> {
        if let Some(why) = self.startup_refusal(id)? {
            return Err(StartupError::NotThisSpace(self.record(id)?.name.clone(), why).into());
        }
        let files = checked(files)?;
        let names = [names, &names_in(&files)].concat();
        self.keep_startup(id, files, &names, None)
    }

    /// Gives Space `id` the start-up folder that came packed in a Space file, as [`Self::set_startup`]
    /// gives it one. `data` is the part as it is in the file, and `names` are the card's. It is not
    /// opened here.
    pub(crate) fn set_startup_packed(
        &mut self,
        id: &str,
        data: Vec<u8>,
        unpacks_to: Packed,
        names: &[String],
    ) -> Result<Kept, EngineError> {
        if let Some(why) = self.startup_refusal(id)? {
            return Err(StartupError::NotThisSpace(self.record(id)?.name.clone(), why).into());
        }
        if data.len() as u64 > MAX_STARTUP_BYTES {
            return Err(StartupError::TooLarge.into());
        }
        let file = StartupFile {
            path: STARTUP_PACKED.into(),
            mode: 0o644,
            data,
        };
        self.keep_startup(id, vec![file], names, Some(unpacks_to))
    }

    /// Keeps `files` as the start-up folder of Space `id`, switched off.
    fn keep_startup(
        &mut self,
        id: &str,
        files: Vec<StartupFile>,
        names: &[String],
        packed_to: Option<Packed>,
    ) -> Result<Kept, EngineError> {
        let names = self.startup_names(id, names)?;
        let packed = pack(&files, &names);
        let kept = Kept {
            sha256: crate::hex(&Sha256::digest(&packed)),
            names,
            files: packed_to.map_or(files.len() as u32, |p| p.entries as u32),
            bytes: packed_to.map_or(files.iter().map(|f| f.data.len() as u64).sum(), |p| p.bytes),
            packed: packed_to,
            check: files
                .iter()
                .any(|f| f.path == STARTUP_CHECK && f.mode == 0o755),
            allowed: None,
        };
        // The folder is written first: a record that names a folder which is not there runs nothing,
        // and a folder without a record is only a file.
        self.root
            .write(&Self::startup_record(id, "folder"), &packed)?;
        let before = self.record(id)?.clone();
        self.spaces.get_mut(id).expect("checked above").startup = Some(kept.clone());
        self.save_change(id, before)?;
        // The names hold from now on, for a Space that is open too.
        self.judge_space(id);
        Ok(kept)
    }

    /// Lets the start-up script of Space `id` run: the yes of its owner, for the folder it has now.
    pub fn allow_startup(&mut self, id: &str) -> Result<(), EngineError> {
        self.set_startup_yes(id, true)
    }

    /// Takes the yes away: the script of Space `id` no longer runs. Its names stay the Space's own.
    pub fn stop_startup(&mut self, id: &str) -> Result<(), EngineError> {
        self.set_startup_yes(id, false)
    }

    fn set_startup_yes(&mut self, id: &str, on: bool) -> Result<(), EngineError> {
        let r = self.record(id)?;
        let Some(kept) = r.startup.clone() else {
            return Err(StartupError::None(r.name.clone()).into());
        };
        if on {
            if let Some(why) = self.startup_refusal(id)? {
                return Err(StartupError::NotThisSpace(r.name.clone(), why).into());
            }
            // The yes is for what is kept now, so it is read and held against its hash first.
            self.startup_kept(id)?;
        }
        let allowed = on.then(|| kept.sha256.clone());
        if kept.allowed == allowed {
            return Ok(());
        }
        let before = r.clone();
        let now = self.spaces.get_mut(id).expect("checked above");
        now.startup = Some(Kept { allowed, ..kept });
        self.save_change(id, before)?;
        self.startup_noted(
            id,
            if on {
                "feed.startup.on"
            } else {
                "feed.startup.off"
            },
        );
        Ok(())
    }

    /// Writes the line `key` about Space `id` into the feed and the Audit log.
    fn startup_noted(&mut self, id: &str, key: &str) {
        use sealedoff_policy::Endpoint;
        self.note_or_say(key, Endpoint::Space(id.into()), Endpoint::Mac, None, None);
    }

    /// Takes the start-up script out of Space `id`, with its names and what was kept of its runs.
    pub fn remove_startup(&mut self, id: &str) -> Result<(), EngineError> {
        let r = self.record(id)?;
        if r.startup.is_none() {
            return Err(StartupError::None(r.name.clone()).into());
        }
        let before = r.clone();
        self.spaces.get_mut(id).expect("checked above").startup = None;
        self.save_change(id, before)?;
        self.forget_startup(id);
        self.judge_space(id);
        self.startup_noted(id, "feed.startup.gone");
        Ok(())
    }

    /// Copies the start-up folder kept for Space `from` to Space `to`, for a clone. Returns whether
    /// `to` has it now: only a folder whose seal holds, and that is the one `from`'s record names, is
    /// copied.
    pub(crate) fn copy_startup(&self, from: &str, to: &str) -> bool {
        let sha = self.spaces.get(from).and_then(|r| r.startup.as_ref());
        let Record::Trusted(packed) = self.root.read(&Self::startup_record(from, "folder")) else {
            return false;
        };
        sha.is_some_and(|k| crate::hex(&Sha256::digest(&packed)) == k.sha256)
            && self
                .root
                .write(&Self::startup_record(to, "folder"), &packed)
                .is_ok()
    }

    /// Deletes what is kept of Space `id`'s start-up script beside its record.
    pub(crate) fn forget_startup(&self, id: &str) {
        for which in ["folder", "runs.json"] {
            let _ = self.root.remove(&Self::startup_record(id, which));
        }
        let _ = std::fs::remove_dir(self.dir().join("startup").join(id));
    }

    /// Returns what Space `id`'s record says about its start-up script.
    pub fn startup(&self, id: &str) -> Result<Option<&Kept>, EngineError> {
        Ok(self.record(id)?.startup.as_ref())
    }

    /// Returns the folder kept for Space `id`, if its seal holds and it is the one the record names.
    pub(crate) fn startup_kept(&self, id: &str) -> Result<Vec<StartupFile>, EngineError> {
        let r = self.record(id)?;
        let Some(kept) = &r.startup else {
            return Err(StartupError::None(r.name.clone()).into());
        };
        let changed = || StartupError::Changed(r.name.clone());
        let Record::Trusted(packed) = self.root.read(&Self::startup_record(id, "folder")) else {
            return Err(changed().into());
        };
        if crate::hex(&Sha256::digest(&packed)) != kept.sha256 {
            return Err(changed().into());
        }
        Ok(unpack(&packed).ok_or_else(changed)?)
    }

    /// Returns the folder to hand to Space `id` as it starts: `None` if it has no script or the
    /// script is off. A folder that is not the one the yes was given for is an error, and nothing
    /// runs.
    pub fn startup_folder(&mut self, id: &str) -> Result<Option<Handed>, EngineError> {
        if !self.record(id)?.runs_as_root() || self.startup_refusal(id)?.is_some() {
            return Ok(None);
        }
        let files = self.startup_kept(id)?;
        let packed = self.startup(id)?.and_then(|k| k.packed);
        self.has_root(id);
        Ok(Some(Handed { files, packed }))
    }

    /// Notes that a program of Space `id` may be root until the Space stops. It is handed no device
    /// until then, whatever becomes of the yes.
    pub fn has_root(&mut self, id: &str) {
        if let Some(r) = self.running.get_mut(id) {
            r.as_root = true;
        }
    }

    /// Returns how the last runs in Space `id` went, the newest last. A list whose seal does not
    /// hold counts as empty.
    pub fn startup_runs(&self, id: &str) -> Vec<Ran> {
        match self.root.read(&Self::startup_record(id, "runs.json")) {
            Record::Trusted(b) => serde_json::from_slice(&b).unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// Keeps how a run in Space `id` went. The oldest beyond [`MAX_RUNS`] are dropped.
    pub fn startup_ran(&self, id: &str, ran: Ran) -> Result<(), EngineError> {
        // Only a Space that has a script keeps anything of one.
        if self.record(id)?.startup.is_none() {
            return Ok(());
        }
        let mut runs = self.startup_runs(id);
        runs.push(ran);
        let drop = runs.len().saturating_sub(MAX_RUNS);
        runs.drain(..drop);
        self.root.write(
            &Self::startup_record(id, "runs.json"),
            &serde_json::to_vec(&runs)?,
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kinds::Kind;
    use crate::testkit::manager;
    use sealedoff_policy::Network;

    /// An engine with the Space Work, which reaches any website. Returns the Space's id too.
    fn work() -> (tempfile::TempDir, SpaceManager, String) {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let id = m.create(Kind::Work, None).unwrap().id;
        m.spaces.get_mut(&id).unwrap().protection.network = Network::Direct;
        (dir, m, id)
    }

    /// Returns whether Space `id` may look `name` up.
    fn may_look_up(m: &SpaceManager, id: &str, name: &str) -> bool {
        m.rules_of(m.record(id).unwrap()).may_look_up(name)
    }

    fn file(path: &str, mode: u32, data: &[u8]) -> StartupFile {
        StartupFile {
            path: path.into(),
            mode,
            data: data.to_vec(),
        }
    }

    fn folder() -> Vec<StartupFile> {
        vec![
            file("run", 0o755, b"#!/bin/sh\necho ready\n"),
            file("conf/site", 0o644, b"x"),
        ]
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// What is packed is read back as it was, and anything else is not read at all.
    #[test]
    fn a_folder_is_read_back_as_it_was_packed() {
        let files = checked(folder()).unwrap();
        let packed = pack(&files, &names(&["files.example.org"]));
        assert_eq!(unpack(&packed), Some(files));
        assert_eq!(unpack(&packed[..packed.len() - 1]), None);
        assert_eq!(unpack(&[packed.as_slice(), b"x"].concat()), None);
    }

    /// A folder needs a `run` that can be run, and holds only files that stay inside it.
    #[test]
    fn a_folder_that_can_not_be_one_is_refused() {
        assert_eq!(
            checked(vec![file("run", 0o644, b"x")]),
            Err(StartupError::NoRun)
        );
        assert_eq!(
            checked(vec![file("other", 0o755, b"x")]),
            Err(StartupError::NoRun)
        );
        for path in ["../run", "/run", "a//b"] {
            let files = vec![file("run", 0o755, b"x"), file(path, 0o644, b"x")];
            assert_eq!(
                checked(files),
                Err(StartupError::File(path.into())),
                "{path}"
            );
        }
        let twice = vec![file("run", 0o755, b"x"), file("run", 0o755, b"y")];
        assert_eq!(checked(twice), Err(StartupError::File("run".into())));
        let setuid = vec![file("run", 0o4755, b"x")];
        assert_eq!(checked(setuid), Err(StartupError::File("run".into())));
    }

    /// The script arrives off, runs only after the yes, and a new folder needs a new yes.
    #[test]
    fn the_yes_is_for_one_folder() {
        let (_dir, mut m, id) = work();
        assert_eq!(m.startup_folder(&id).unwrap(), None);
        let kept = m.set_startup(&id, folder(), &[]).unwrap();
        assert!(!kept.may_run());
        assert_eq!(m.startup_folder(&id).unwrap(), None);
        m.allow_startup(&id).unwrap();
        assert_eq!(
            m.startup_folder(&id).unwrap().unwrap().files,
            checked(folder()).unwrap()
        );
        assert!(m.record(&id).unwrap().runs_as_root());
        // Another folder: the yes is gone.
        let other = vec![file("run", 0o755, b"#!/bin/sh\necho other\n")];
        m.set_startup(&id, other, &[]).unwrap();
        assert_eq!(m.startup_folder(&id).unwrap(), None);
        m.allow_startup(&id).unwrap();
        m.stop_startup(&id).unwrap();
        assert_eq!(m.startup_folder(&id).unwrap(), None);
    }

    /// A folder that was changed behind the engine's back is not run, and says so.
    #[test]
    fn a_folder_that_is_not_the_one_kept_is_not_run() {
        let (_dir, mut m, id) = work();
        m.set_startup(&id, folder(), &[]).unwrap();
        m.allow_startup(&id).unwrap();
        let other = pack(&[file("run", 0o755, b"#!/bin/sh\nrm -rf /\n")], &[]);
        m.root
            .write(&SpaceManager::startup_record(&id, "folder"), &other)
            .unwrap();
        assert!(m.startup_folder(&id).is_err());
        m.root
            .remove(&SpaceManager::startup_record(&id, "folder"))
            .unwrap();
        assert!(m.startup_folder(&id).is_err());
    }

    /// The Space's own names are never looked up for it and nothing goes out to them, whether the
    /// script is on or off, and whatever the Space allows besides.
    #[test]
    fn its_own_names_never_reach_the_internet() {
        let (_dir, mut m, id) = work();
        m.set_startup(&id, folder(), &names(&["Files.Example.org."]))
            .unwrap();
        assert_eq!(
            m.startup(&id).unwrap().unwrap().names,
            ["files.example.org"]
        );
        for on in [false, true] {
            if on {
                m.allow_startup(&id).unwrap();
            }
            for name in ["files.example.org", "www.files.example.org"] {
                assert!(!may_look_up(&m, &id, name), "{name}, on: {on}");
            }
            assert!(may_look_up(&m, &id, "example.org"));
        }
        m.remove_startup(&id).unwrap();
        assert!(may_look_up(&m, &id, "files.example.org"));
    }

    /// The folder can list the names itself, and a folder on the Mac is read with what can be run.
    #[test]
    fn a_folder_on_the_mac_is_read_with_its_names() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let at = tempfile::tempdir().unwrap();
        let put = |path: &str, data: &[u8], mode: u32| {
            let to = at.path().join(path);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::write(&to, data).unwrap();
            std::fs::set_permissions(&to, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        put("run", b"#!/bin/sh\n", 0o700);
        put("conf/site", b"x", 0o600);
        put(
            NAMES_FILE,
            b"# the two\nfiles.example.org\n\n up.example.org \n",
            0o644,
        );
        put(".DS_Store", b"x", 0o644);
        let (_dir, mut m, id) = work();
        let files = read_folder(at.path()).unwrap();
        let kept = m.set_startup(&id, files, &[]).unwrap();
        assert_eq!(kept.names, ["files.example.org", "up.example.org"]);
        assert_eq!(kept.files, 3);
        m.allow_startup(&id).unwrap();
        let folder = m.startup_folder(&id).unwrap().unwrap().files;
        let mode = |p: &str| folder.iter().find(|f| f.path == p).unwrap().mode;
        assert_eq!((mode("run"), mode("conf/site")), (0o755, 0o644));
        // A link is refused, and so is more than a folder may hold.
        symlink("/etc/passwd", at.path().join("link")).unwrap();
        assert!(read_folder(at.path()).is_err());
        std::fs::remove_file(at.path().join("link")).unwrap();
        put("large", &vec![0; MAX_STARTUP_BYTES as usize + 1], 0o644);
        assert!(read_folder(at.path()).is_err());
    }

    /// A name has to be a website's, more than an ending, and none the Space is to reach.
    #[test]
    fn a_name_that_can_not_be_its_own_is_refused() {
        let (_dir, mut m, id) = work();
        for bad in ["localhost", "com", "co.uk", "a b.example", ""] {
            let got = m.set_startup(&id, folder(), &names(&[bad]));
            assert!(got.is_err(), "{bad}");
        }
        assert!(m.startup(&id).unwrap().is_none());
    }

    /// The last runs are kept, and no more of them than the limit.
    #[test]
    fn the_last_runs_are_kept() {
        let (_dir, mut m, id) = work();
        m.set_startup(&id, folder(), &[]).unwrap();
        for n in 0..MAX_RUNS as i32 + 2 {
            let ran = Ran {
                at: 1,
                what: what_word(StartupWhat::Script).into(),
                state: state_word(StartupState::Ended).into(),
                exit: n,
                seconds: 1,
                output: "ready\n".into(),
                cut: false,
            };
            m.startup_ran(&id, ran).unwrap();
        }
        let runs = m.startup_runs(&id);
        assert_eq!(runs.len(), MAX_RUNS);
        assert_eq!(runs.last().unwrap().exit, MAX_RUNS as i32 + 1);
        assert!(!runs.last().unwrap().ok() && m.startup_runs(&id)[0].exit == 2);
        m.remove_startup(&id).unwrap();
        assert!(m.startup_runs(&id).is_empty());
    }
}
