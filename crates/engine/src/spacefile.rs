// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Adds a Space from a Space file, and gives such a Space its files.
//!
//! A Space file is one file that describes a Space and may hold its files. It comes from somebody
//! else, so nothing in it is used before the whole file was read and checked. What it asks for is
//! one short list ([`sealedoff_spacefile::card::Asks`]). That list becomes the Space's own
//! settings, each shown one to one on its page, and nothing else in the file reaches a setting. A
//! Space is added whole or not at all: if anything stops an add, the Space is removed again with
//! its key and its template.
//!
//! How it works:
//! 1. [`read`] reads and checks the whole file. It hashes the file and may stretch a password, so
//!    it is slow and never runs while the engine's lock is held.
//! 2. [`SpaceManager::file_plan`] says what the Add sheet shows, and makes nothing.
//! 3. [`SpaceManager::file_add`] makes the Space, with a template of its own if the card adds apps.
//! 4. If the file holds files, [`SpaceManager::file_job`] starts the Space's VM without a network,
//!    [`fill`] sends the files in, and [`SpaceManager::file_filled`] marks the Space as whole.
//!
//! Where it fits:
//! - Called by the app (`crates/host/src/spacefile.rs`), which frees the engine's lock between
//!   the steps, and by the developer's CLI through [`add`].
//! - The format, its checks and its refusal codes are the crate `sealedoff_spacefile`. Saving a
//!   Space as a Space file is in `spacefile/save.rs`.

mod save;

pub use save::{pack, save, write, Saved, Script, Spool};

use crate::appliances::{ApplianceKind, Internet};
use crate::kinds::Kind;
use crate::look::{Color, Symbol};
use crate::{EngineError, SpaceManager, SpaceRecord};
use sealedoff_policy::{Endpoint, Level, Network, Settings, Verdict};
use sealedoff_spacefile::archive::Hashing;
use sealedoff_spacefile::card::{self, Card, Part, PartKind, QuestionKind};
use sealedoff_spacefile::container::{self, Opened};
use sealedoff_spacefile::seal::{Cost, Keys, Opener, Sealer};
use sealedoff_spacefile::sheet::{self, Line, Who};
use sealedoff_spacefile::{words, Code, Refusal, Where};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::path::Path;
use std::sync::Arc;

/// Returns the largest a Space file may be: its parts, and room for the card and the mark.
fn max_file() -> u64 {
    PartKind::Programs.max_bytes()
        + PartKind::Startup.max_bytes()
        + PartKind::Files.max_bytes()
        + (1 << 20)
}

/// The most templates there may be between a Space's own and the stock one it began as, so that a
/// record whose templates name each other in a circle does not loop for ever.
const MOST_TEMPLATES_BETWEEN: usize = 64;

/// Where a Space came from, kept in its sealed record. Nothing here is a setting: it says what was
/// added, who made it as far as the file says, and what the Space opens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Origin {
    /// The Space file's id and version.
    pub id: String,
    /// The version that the maker gave the file.
    pub version: String,
    /// SHA-256 of the file's card.
    pub card: String,
    /// The key the file was marked with, and the website its card named. The website is a claim
    /// that is not checked here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maker: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub website: Option<String>,
    /// When it was added (seconds since 1970).
    pub at: u64,
    /// What the Space opens, with each answer already filled in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open: Vec<Entry>,
    /// The answers given when the Space was added, by question; never a secret one.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub answers: BTreeMap<String, String>,
    /// The Space's files are not all in it yet. If SealedOff quits while this is so, the Space is
    /// removed at the next start, because a Space is added whole or not at all.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pending: bool,
}

/// One thing that a Space from a Space file opens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// The app, as its template names it.
    pub app: String,
    /// The address the app opens at; `None`: just the app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
}

/// A Space file that was read and checked whole. It keeps the file open, because its files are read
/// again when they go into the Space.
pub struct FileRead {
    /// What was read of it: its card, its mark and its hashes.
    pub opened: Opened,
    /// The file that was read, still open. By now another file may be at its path.
    file: Arc<File>,
    /// How the file was opened, with the key made from its password if it has one. Its parts are
    /// read again through this, and must still be the parts that were checked.
    session: container::Session,
}

impl std::fmt::Debug for FileRead {
    /// Writes a fixed text, so that neither the file's name nor the key made from its password gets
    /// into a log.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a Space file, read")
    }
}

/// Returns the refusal for a file that could not be read to its end.
fn ended() -> Refusal {
    Refusal::file(Code::ReaderEnded)
}

/// Returns the websites that the kits of `card` need.
fn kit_sites(card: &Card) -> impl Iterator<Item = &'static str> + '_ {
    let kits = card.apps.kits.iter().filter_map(|k| crate::kits::get(k));
    kits.flat_map(|k| k.sites.iter().copied())
}

/// Returns the websites a Space from `card` reaches if it has a list: those that the card asks for, and
/// those without which its kits would not work.
fn reached(card: &Card) -> Vec<String> {
    let mut all = card.asks.websites.clone();
    if card.asks.internet == card::Internet::Listed {
        for s in kit_sites(card) {
            if !all.iter().any(|w| w == s) {
                all.push(s.to_string());
            }
        }
    }
    all
}

/// Reads the start-up script out of a Space file that was checked, packed as it is.
fn packed_startup(read: &FileRead) -> Result<Option<(Vec<u8>, crate::startup::Packed)>, Refusal> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let card = &read.opened.card;
    let Some(part) = card.part(PartKind::Startup) else {
        return Ok(None);
    };
    let from = At {
        file: read.file.clone(),
        at: 0,
    };
    let mut data = Vec::new();
    read.session
        .part(from, card, PartKind::Startup)
        .and_then(|p| {
            p.take(PartKind::Startup.max_bytes() + 1)
                .read_to_end(&mut data)
        })
        .map_err(|_| ended())?;
    // The file could have been written to since it was checked.
    if crate::hex(&Sha256::digest(&data)) != part.sha256 {
        return Err(Refusal::file(Code::FileChanged));
    }
    let unpacks_to = crate::startup::Packed {
        entries: part.entries,
        bytes: part.bytes,
    };
    Ok(Some((data, unpacks_to)))
}

/// An open file with a read position of its own, so that another holder of the same open file can't
/// move where this reads.
struct At {
    /// The open file, shared with whoever else reads it.
    file: Arc<File>,
    /// Where the next read starts, in bytes.
    at: u64,
}

impl std::io::Read for At {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = std::os::unix::fs::FileExt::read_at(&*self.file, buf, self.at)?;
        self.at += n as u64;
        Ok(n)
    }
}

impl std::io::Seek for At {
    fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
        let (from, by) = match to {
            std::io::SeekFrom::Start(n) => (n, 0),
            std::io::SeekFrom::Current(d) => (self.at, d),
            std::io::SeekFrom::End(d) => (self.file.metadata()?.len(), d),
        };
        self.at = from
            .checked_add_signed(by)
            .ok_or(std::io::ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}

/// Opens a file the user chose. It must be an ordinary file, never a folder, a device or a pipe.
fn ordinary(path: &Path) -> Result<File, Refusal> {
    use std::os::unix::fs::OpenOptionsExt;
    // Open without blocking, because opening a pipe would otherwise wait until somebody writes to
    // it.
    let f = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| Refusal::file(Code::NotAFile))?;
    let meta = f.metadata().map_err(|_| ended())?;
    if !meta.is_file() {
        return Err(Refusal::file(Code::NotAFile));
    }
    if meta.len() > max_file() {
        return Err(Refusal::file(Code::TooBig));
    }
    Ok(f)
}

/// Reads and checks a whole Space file. This is slow, because it hashes the file and stretches a
/// password.
pub fn read(path: &Path, password: Option<&str>) -> Result<FileRead, Refusal> {
    read_open(&Arc::new(ordinary(path)?), password)
}

/// Reads and checks a Space file that is open already: a program handed it over, and its path is
/// not known.
pub fn read_open(file: &Arc<File>, password: Option<&str>) -> Result<FileRead, Refusal> {
    let timed = sealedoff_devlog::span("spacefile", "-", || "read a Space file".into());
    // The log below names a refusal only by its code, never the file's name or anything its maker
    // wrote.
    let read = (|| {
        // A handed-over file gets the same checks as one opened by its path.
        let meta = file.metadata().map_err(|_| Refusal::file(Code::NotAFile))?;
        if !meta.is_file() {
            return Err(Refusal::file(Code::NotAFile));
        }
        if meta.len() > max_file() {
            return Err(Refusal::file(Code::TooBig));
        }
        // Read from the start, whatever the other program has read of it, and check every part.
        let mut f = At {
            file: file.clone(),
            at: 0,
        };
        let session = container::Session::begin(&mut f, password)?;
        let opened = session.check(&mut f)?;
        Ok(FileRead {
            opened,
            file: file.clone(),
            session,
        })
    })();
    timed.end(read.as_ref().err().map(|r| r.code.as_str()).as_ref());
    read
}

/// A question as the Add sheet asks it, in the user's language.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Asked {
    /// The id by which the answer is given back.
    pub id: String,
    /// What sort of answer it takes: plain words, one of its choices, yes or no, a website, or a
    /// secret.
    pub kind: QuestionKind,
    /// The question, and below a longer explanation if there is one.
    pub label: String,
    pub help: Option<String>,
    /// The answer that is filled in already, if there is one.
    pub default: Option<String>,
    /// The answers to choose from, for a question of that kind.
    pub choices: Vec<String>,
    /// Whether it may be left without an answer.
    pub optional: bool,
}

/// One part that a Space file holds besides its card, such as the Space's files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Holds {
    /// Which part: the Space's files or a maker's programs.
    pub kind: PartKind,
    /// How many files and folders it holds, and below how many bytes.
    pub entries: u64,
    pub bytes: u64,
}

/// What the Add sheet shows about a Space file, before anything is added.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Plan {
    /// SHA-256 of the whole file. Adding requires it, so what is added is the file the sheet was
    /// shown for.
    pub file: String,
    /// The size of the file in bytes.
    pub size: u64,
    /// Whether the file is locked with a password.
    pub locked: bool,
    /// The id and the version that the maker gave the file.
    pub id: String,
    pub version: String,
    /// The maker's words, in the user's language when the card has them in it.
    pub name: String,
    /// The maker's description, if there is one.
    pub about: Option<String>,
    /// Who made it, as far as this can be said.
    pub who: Who,
    /// The key the file is marked with, shown in Advanced.
    pub maker: Option<String>,
    /// Lines that say what the Space starts as: its internet, what may leave it, how it opens.
    pub starts: Vec<Line>,
    /// The line that every sheet has: that the Space gets nothing from the Mac unasked, and where
    /// what the user puts into it can go.
    pub promise: Line,
    /// The parts it holds besides its card.
    pub holds: Vec<Holds>,
    /// The stock template the Space's apps start from; `packages` and `kits` are added to it.
    pub template: String,
    pub packages: Vec<String>,
    pub kits: Vec<String>,
    /// Whether its apps must be fetched and built before its first start.
    pub builds: bool,
    /// What the user is asked before the Space is added.
    pub questions: Vec<Asked>,
    /// The name, colour and symbol the Space would get if nothing is changed.
    pub free_name: String,
    pub color: Color,
    pub symbol: Symbol,
    /// Lines about the start-up script it brings; none if it brings none. The script is off until the user lets it run, which the
    /// engine asks once the Space is added.
    pub startup: Vec<Line>,
    /// The name of a Space already added from the same Space file.
    pub already: Option<String>,
}

/// What the user chose on the Add sheet.
#[derive(Debug, Clone, Default)]
pub struct Choice {
    /// The name, colour and symbol the user gave it; `None` takes what the sheet suggested.
    pub name: Option<String>,
    pub color: Option<Color>,
    pub symbol: Option<Symbol>,
    /// Answers by question id.
    pub answers: BTreeMap<String, String>,
}

/// Why a Space file was not added.
#[derive(Debug, thiserror::Error)]
pub enum FileError {
    /// The Space file is refused, or this Mac lacks something it needs.
    #[error("{0}")]
    Refused(Refusal),
    /// A question has no answer or one it doesn't take, or an answer is for a question the card
    /// doesn't have.
    #[error("the answer to {0:?} is missing, or is none it takes")]
    Answer(String),
    /// The engine itself failed.
    #[error(transparent)]
    Engine(#[from] EngineError),
}

impl From<Refusal> for FileError {
    fn from(r: Refusal) -> Self {
        FileError::Refused(r)
    }
}

/// Returns the settings of a Space as its card asks for them. What a card can't ask for is as in
/// the preset Ask first.
fn settings_of(asks: &card::Asks) -> Settings {
    let mut s = Level::AskFirst.settings();
    s.network = match asks.internet {
        card::Internet::Any => Network::Direct,
        card::Internet::Listed => Network::Allowlist,
        card::Internet::None => Network::None,
    };
    let verdict = |c: card::Crossing| match c {
        card::Crossing::Ask => Verdict::Ask,
        card::Crossing::Block => Verdict::Block,
    };
    s.paste_out = verdict(asks.copying_out);
    s.files = verdict(asks.files);
    s.unlock = match asks.unlock {
        card::Unlock::TouchIdOnce => sealedoff_policy::Unlock::WithSealedOff,
        card::Unlock::TouchIdEveryTime => sealedoff_policy::Unlock::TouchIdEveryOpen,
    };
    s
}

/// Returns how a Space that is not airgapped reaches the internet, as the card asks.
fn internet_of(asks: &card::Asks) -> Internet {
    match asks.connection {
        card::Connection::Normal => Internet::Normal,
        card::Connection::Tor => Internet::Through(vec![ApplianceKind::Tor]),
        card::Connection::Pihole => Internet::Through(vec![ApplianceKind::PiHole]),
        // The user must give the VPN's file, and until then the Space reaches nothing.
        card::Connection::Vpn => Internet::Off,
    }
}

impl SpaceManager {
    /// Sets the version of SealedOff this is, as the app says. A Space file made for a newer
    /// version is not added.
    pub fn set_version(&mut self, version: &str) {
        self.version = card::Version::parse(version);
    }

    /// Returns the languages in which a card's words are looked for, best first.
    fn languages(&self) -> Vec<String> {
        vec![sealedoff_words::Words::load().tag().to_string()]
    }

    /// Returns the Space that was already added from Space file `id`, marked by the same key (or by
    /// none).
    fn space_from(&self, id: &str, maker: Option<&str>) -> Option<&SpaceRecord> {
        self.spaces().find(|r| {
            r.origin
                .as_ref()
                .is_some_and(|o| o.id == id && o.maker.as_deref() == maker)
        })
    }

    /// Checks that this Mac has what the card needs, before anything is made.
    fn file_fits(&self, card: &Card) -> Result<(), Refusal> {
        // SealedOff itself must be ready: its records open, and the terms agreed to.
        if self.is_shut() {
            return Err(Refusal::file(Code::RecordsNotTrusted));
        }
        if self.require_terms().is_err() {
            return Err(Refusal::file(Code::TermsFirst));
        }
        // The file must not need a newer version of SealedOff.
        if let (Some(ours), Some(needs)) = (&self.version, card::Version::parse(&card.needs)) {
            if needs > *ours {
                return Err(Refusal::new(Code::NewerFormat, Where::Card, "needs"));
            }
        }
        // This version must know every kit and the template that the card names.
        if let Some(i) = card
            .apps
            .kits
            .iter()
            .position(|k| crate::kits::get(k).is_none())
        {
            return Err(Refusal::new(
                Code::NoSuchKit,
                Where::Card,
                format!("apps.kits[{i}]"),
            ));
        }
        if self.template(&card.apps.template).is_err() {
            return Err(Refusal::new(Code::NoSuchApp, Where::Card, "apps.template"));
        }
        // A secret may be asked only by a maker whose website was checked. This version checks no
        // website yet, so a Space file that asks for a secret is refused as one for a newer
        // SealedOff.
        if card
            .questions
            .iter()
            .any(|q| q.kind == QuestionKind::Secret)
        {
            return Err(Refusal::new(Code::NewerFormat, Where::Card, "questions"));
        }
        // A name can't be the Space's own and a website that one of its kits needs.
        for (i, n) in card.startup.iter().flat_map(|s| &s.names).enumerate() {
            let under = sealedoff_firewall::is_under;
            if kit_sites(card).any(|s| under(s, n) || under(n, s)) {
                return Err(Refusal::new(
                    Code::Startup,
                    Where::Card,
                    format!("startup.names[{i}]"),
                ));
            }
        }
        // This version does not carry a maker's own programs into a Space, so a file with programs
        // is refused as one for a newer SealedOff, before anything is made.
        if card.programs.is_some() || card.part(PartKind::Programs).is_some() {
            return Err(Refusal::new(Code::NewerFormat, Where::Card, "programs"));
        }
        Ok(())
    }

    /// Checks whether a Space from `card` gets a template of its own, because the card adds
    /// something to the stock template it names.
    fn file_needs_template(card: &Card) -> bool {
        !card.apps.packages.is_empty() || !card.apps.kits.is_empty()
    }

    /// Returns what the Add sheet shows for a Space file that was read. Nothing is made yet.
    pub fn file_plan(&self, read: &FileRead) -> Result<Plan, Refusal> {
        let o = &read.opened;
        let card = &o.card;
        self.file_fits(card)?;
        // The card's words in the user's language, or else in the card's own.
        let langs = self.languages();
        let langs: Vec<&str> = langs.iter().map(String::as_str).collect();
        let (name, about) = card.words_for(&langs);
        let words = langs.iter().find_map(|t| {
            card.lang
                .get(*t)
                .or_else(|| card.lang.get(t.split('-').next()?))
        });
        // Each question, with its label and its help translated where the card has a translation.
        let questions = card
            .questions
            .iter()
            .map(|q| {
                let own = words.and_then(|l| l.questions.get(&q.id));
                Asked {
                    id: q.id.clone(),
                    kind: q.kind,
                    label: own
                        .and_then(|w| w.label.clone())
                        .unwrap_or_else(|| q.label.clone()),
                    help: own.and_then(|w| w.help.clone()).or_else(|| q.help.clone()),
                    default: q.default.clone(),
                    choices: q.choices.clone(),
                    optional: q.optional,
                }
            })
            .collect();
        let maker = o.mark.as_ref().map(|m| m.key.text());
        // The Space waits for a build if its card adds apps, or if the stock template is not built
        // yet.
        let builds = Self::file_needs_template(card)
            || self
                .template(&card.apps.template)
                .is_ok_and(|t| t.needs_build_now(&self.signed()));
        // The websites of its kits are on the Space's list too, so the sheet names them with the
        // card's own.
        let mut reaching = card.clone();
        reaching.asks.websites = reached(card);
        // Put the sheet together. The lines about what the Space does come from the file's own
        // crate, which every maker's tool uses too.
        Ok(Plan {
            file: o.sha256.clone(),
            size: o.size,
            locked: o.locked.is_some(),
            id: card.id.clone(),
            version: card.version.clone(),
            name: name.to_string(),
            about: about.map(str::to_string),
            who: sheet::who(card, o.mark.is_some()),
            starts: sheet::starts(&reaching),
            promise: sheet::promise(&reaching),
            startup: sheet::startup(card),
            holds: sheet::holds(card)
                .into_iter()
                .map(|(kind, entries, bytes)| Holds {
                    kind,
                    entries,
                    bytes,
                })
                .collect(),
            // What its apps come from, and whether they have to be built first.
            template: card.apps.template.clone(),
            packages: card.apps.packages.clone(),
            kits: card.apps.kits.clone(),
            builds,
            questions,
            // How it would look if the user changes nothing.
            free_name: self.free_space_name(name),
            color: self.file_color(card),
            symbol: card
                .symbol
                .as_deref()
                .and_then(Symbol::parse)
                .unwrap_or(Kind::Other.defaults().symbol),
            already: self
                .space_from(&card.id, maker.as_deref())
                .map(|r| r.name.clone()),
            maker,
        })
    }

    /// Returns `want`, or else `want 2`, `want 3` and so on: the first name that no Space has.
    fn free_space_name(&self, want: &str) -> String {
        let taken = |n: &str| {
            self.spaces().any(|r| crate::look::same_name(&r.name, n))
                || self.copying.values().any(|c| crate::look::same_name(c, n))
        };
        let want = sealedoff_protocol::first_seen(want, crate::look::MAX_NAME - 3);
        (1..)
            .map(|i| {
                if i == 1 {
                    want.to_string()
                } else {
                    format!("{want} {i}")
                }
            })
            .find(|n| !taken(n))
            .expect("some name is free")
    }

    /// Returns the card's colour, unless a Space has it already or it is red; otherwise a colour is
    /// suggested as for any new Space.
    fn file_color(&self, card: &Card) -> Color {
        match card.color.as_deref().and_then(Color::parse) {
            Some(c) if c != Color::Red && !self.spaces().any(|r| r.color == c) => c,
            _ => self.suggested_color(Kind::Other),
        }
    }

    /// Adds a Space from a Space file that was read: makes its key, seals its home under it, and
    /// gives it the settings that the sheet showed. `planned` is the file the sheet was shown for
    /// ([`Plan::file`]); if the file is another by now, it is refused.
    pub fn file_add(
        &mut self,
        read: &FileRead,
        planned: &str,
        choice: Choice,
    ) -> Result<SpaceRecord, FileError> {
        self.require_terms()?;
        // The file must still be the one the user saw.
        let o = &read.opened;
        let card = &o.card;
        if o.sha256 != planned {
            return Err(Refusal::file(Code::FileChanged).into());
        }
        self.file_fits(card)?;
        // Check every answer against its question before anything is made.
        let mut answers = BTreeMap::new();
        for q in &card.questions {
            let given = choice
                .answers
                .get(&q.id)
                .map(|a| a.trim())
                .filter(|a| !a.is_empty());
            match given.or(q.default.as_deref()) {
                Some(a) if q.takes(a) => {
                    answers.insert(q.id.clone(), (q.kind, a.to_string()));
                }
                None if q.optional => {}
                _ => return Err(FileError::Answer(q.id.clone())),
            }
        }
        let asked = |id: &String| card.questions.iter().any(|q| &q.id == id);
        if let Some(other) = choice.answers.keys().find(|k| !asked(k)) {
            return Err(FileError::Answer(other.clone()));
        }
        let website = |id: &str| {
            answers
                .get(id)
                .filter(|(k, _)| *k == QuestionKind::Website)
                .map(|(_, a)| a.clone())
        };
        // Fill the answers into the addresses the Space opens.
        let mut open = Vec::new();
        for e in &card.open {
            let address = match &e.address {
                None => None,
                // An entry whose address needs an answer that nobody gave is left out.
                Some(a) => match card::Address::filled(a, website) {
                    Some(filled) => Some(filled),
                    None => continue,
                },
            };
            open.push(Entry {
                app: e.app.clone(),
                address,
            });
        }
        // What the Space may reach: the card's list with what its kits need, and each website the user gave as an answer.
        let mut reach = reached(card);
        if card.asks.internet == card::Internet::Listed {
            for (kind, a) in answers.values() {
                if *kind == QuestionKind::Website && !reach.contains(a) {
                    reach.push(a.clone());
                }
            }
        }
        let startup = packed_startup(read)?;
        // Everything is checked. Make the template first, then the Space on it.
        let template = self.file_template(card)?;
        let made = self.file_space(card, o, &template, choice, open, &answers, reach, startup);
        if made.is_err() && template != card.apps.template {
            // The template was made for this Space alone, so it is removed again.
            self.templates.templates.remove(&template);
            self.write_back("templates", Self::save_templates);
        }
        made
    }

    /// Returns the template for `card`: the stock one it names, or a new one made from that with
    /// the card's own additions.
    fn file_template(&mut self, card: &Card) -> Result<String, FileError> {
        if !Self::file_needs_template(card) {
            return Ok(card.apps.template.clone());
        }
        // Copy the stock template, and add the card's packages and kits.
        let name = self.free_template_name(&card.name);
        let mut t = self
            .copy_of_template(&card.apps.template, &name, false)
            .map_err(|e| match e {
                EngineError::TooManyTemplates(_) => {
                    FileError::Refused(Refusal::file(Code::TooManyTemplates))
                }
                e => FileError::Engine(e),
            })?;
        for p in &card.apps.packages {
            if !t.recipe.contains(p) {
                t.recipe.push(p.clone());
            }
        }
        for k in &card.apps.kits {
            if !t.kits.contains(k) {
                t.kits.push(k.clone());
            }
        }
        // The template looks like the Space it is for.
        t.symbol = card.symbol.as_deref().and_then(Symbol::parse);
        // Save the new template, or put the list back as it was.
        let id = t.id.clone();
        let before = self.templates.clone();
        self.templates.templates.insert(id.clone(), t);
        self.save_templates_or(before)?;
        Ok(id)
    }

    /// Makes the Space that `card` describes on `template`; on an error nothing of it is left.
    #[expect(
        clippy::too_many_arguments,
        reason = "one caller, which has worked each of them out; a struct would only name them twice"
    )]
    fn file_space(
        &mut self,
        card: &Card,
        o: &Opened,
        template: &str,
        choice: Choice,
        open: Vec<Entry>,
        answers: &BTreeMap<String, (QuestionKind, String)>,
        reach: Vec<String>,
        startup: Option<(Vec<u8>, crate::startup::Packed)>,
    ) -> Result<SpaceRecord, FileError> {
        let langs = self.languages();
        let langs: Vec<&str> = langs.iter().map(String::as_str).collect();
        // The user's choices come first, then the card's, then what is free.
        let name = match &choice.name {
            Some(n) => n.clone(),
            None => self.free_space_name(card.words_for(&langs).0),
        };
        let color = choice
            .color
            .filter(|c| *c != Color::Red)
            .unwrap_or_else(|| self.file_color(card));
        let symbol = choice
            .symbol
            .filter(|s| card::SYMBOLS.contains(&s.key()))
            .or_else(|| card.symbol.as_deref().and_then(Symbol::parse));
        let asks = &card.asks;
        // Make the Space as any other is made, with the settings the card asks for.
        let made = self.create_space(crate::SpaceChoices {
            name: Some(&name),
            template,
            color: Some(color),
            symbol,
            airgapped: asks.airgapped,
            start: Some(settings_of(asks)),
            ..crate::SpaceChoices::of(Kind::Other)
        })?;
        let id = made.id.clone();
        let done = (|| -> Result<SpaceRecord, FileError> {
            // Give it what a Space made by hand does not have: the card's list, its kits, and where
            // it came from.
            let r = self.spaces.get_mut(&id).expect("made above");
            r.allowlist = reach
                .into_iter()
                .filter(|n| sealedoff_protocol::host_name_ok(n))
                .collect();
            r.disposable = asks.erase_each_time;
            if !asks.airgapped {
                r.internet = internet_of(asks);
            }
            r.kits = card.apps.kits.clone();
            r.project = card.start.as_ref().and_then(|s| s.github.clone());
            r.origin = Some(Origin {
                id: card.id.clone(),
                version: card.version.clone(),
                card: o.card_sha256.clone(),
                maker: o.mark.as_ref().map(|m| m.key.text()),
                website: card.maker.as_ref().map(|m| m.website.clone()),
                at: crate::now(),
                open,
                answers: answers
                    .iter()
                    .filter(|(_, (kind, _))| *kind != QuestionKind::Secret)
                    .map(|(id, (_, a))| (id.clone(), a.clone()))
                    .collect(),
                // Pending until [`fill`] has put its files in.
                pending: card.part(PartKind::Files).is_some(),
            });
            self.save()?;
            // Its start-up script is kept, and is off: the engine asks about it next.
            if let Some((data, unpacks_to)) = startup {
                let names = card.startup.as_ref().map(|s| s.names.as_slice());
                self.set_startup_packed(&id, data, unpacks_to, names.unwrap_or_default())?;
            }
            let record = self.spaces.get(&id).expect("made above").clone();
            // The feed says that the Space was added once it is whole. If it has files,
            // [`Self::file_filled`] says so later.
            if !record.origin.as_ref().is_some_and(|o| o.pending) {
                self.note_or_say(
                    "feed.spacefile.added",
                    Endpoint::Mac,
                    Endpoint::Space(id.clone()),
                    None,
                    None,
                );
            }
            Ok(record)
        })();
        // A Space that could not be saved whole is removed again.
        if done.is_err() {
            if let Err(e) = self.delete(&id) {
                crate::error::say(format_args!(
                    "{id}: a Space added in part was not taken away: {}",
                    e.for_log()
                ));
            }
        }
        done
    }

    /// Starts Space `id`'s VM only to move a Space file's files in or out: with no network device,
    /// and with the signed base as its root. Returns the channel to its agent.
    /// [`Self::file_job_over`] ends it.
    pub fn file_job(
        &mut self,
        id: &str,
    ) -> Result<Box<dyn sealedoff_hypervisor::Channel>, EngineError> {
        if self.running.contains_key(id) {
            return Err(EngineError::Running(id.into()));
        }
        self.not_paused(id)?;
        self.file_jobs.insert(id.to_string());
        let started = self
            .start(id)
            .and_then(|()| self.connect(id, crate::appliances::CONTROL_PORT));
        if started.is_err() {
            self.file_job_over(id);
        }
        started
    }

    /// Ends the VM that [`Self::file_job`] started, whether or not the job succeeded.
    pub fn file_job_over(&mut self, id: &str) {
        if self.file_jobs.remove(id) && self.running.contains_key(id) {
            if let Err(e) = self.lock(id) {
                crate::error::say(format_args!(
                    "{id}: the VM for its files was not stopped: {}",
                    e.for_log()
                ));
            }
        }
    }

    /// Marks Space `id` as whole, once all of its files are in it: from now on it is a Space like
    /// any other.
    pub fn file_filled(&mut self, id: &str) -> Result<SpaceRecord, EngineError> {
        let r = self
            .spaces
            .get_mut(id)
            .ok_or_else(|| EngineError::NoSuchSpace(id.into()))?;
        if let Some(o) = r.origin.as_mut() {
            o.pending = false;
        }
        let r = r.clone();
        self.save()?;
        self.note_or_say(
            "feed.spacefile.added",
            Endpoint::Mac,
            Endpoint::Space(id.to_string()),
            None,
            None,
        );
        Ok(r)
    }

    /// Removes a Space that could not be given its files, with a template that was made for it
    /// alone.
    pub fn file_abandon(&mut self, id: &str) {
        self.file_job_over(id);
        let template = self.spaces.get(id).and_then(|r| r.template.clone());
        if let Err(e) = self.delete(id) {
            crate::error::say(format_args!(
                "{id}: a Space added in part was not taken away: {}",
                e.for_log()
            ));
            return;
        }
        if let Some(t) = template {
            let own = self.templates.templates.get(&t).is_some_and(|t| !t.stock);
            if own
                && !self
                    .spaces
                    .values()
                    .any(|r| r.template.as_deref() == Some(t.as_str()))
            {
                self.templates.templates.remove(&t);
                self.write_back("templates", Self::save_templates);
            }
        }
    }

    /// Removes, at start, a Space whose files never all arrived because SealedOff quit or crashed.
    pub(crate) fn tidy_files(&mut self) {
        let left: Vec<String> = self
            .spaces
            .values()
            .filter(|r| r.origin.as_ref().is_some_and(|o| o.pending))
            .map(|r| r.id.clone())
            .collect();
        for id in left {
            sealedoff_devlog::event!(Warn, "spacefile", &id, "half added: taken away");
            self.file_abandon(&id);
        }
    }

    /// Returns what Space `id` opens because its Space file said so: each an app, with an address
    /// if there is one.
    pub fn file_opens(&self, id: &str) -> Vec<Entry> {
        self.spaces
            .get(id)
            .and_then(|r| r.origin.as_ref())
            .map(|o| o.open.clone())
            .unwrap_or_default()
    }

    /// Returns the app of Space `id` that a Space file calls `app`, either by its id or by its
    /// package.
    pub fn file_app(&self, id: &str, app: &str) -> Result<String, EngineError> {
        let record = self.record(id)?;
        let apps = record
            .template
            .as_deref()
            .map(|t| self.template_apps(t))
            .unwrap_or_default();
        apps.iter()
            .find(|a| a.id == app || a.package == app)
            .filter(|a| record.apps.contains(&a.id))
            .map(|a| a.id.clone())
            .ok_or_else(|| EngineError::AppOff {
                app: app.into(),
                space: record.name.clone(),
            })
    }
}

/// Gives the files of a Space file that was read to the Space behind `channel`, a VM started by
/// [`SpaceManager::file_job`]. The Space itself checks the files against the rules for them, and
/// the first rule broken comes back as the refusal. This is slow: it must never be called while the
/// engine's lock is held.
pub fn fill(
    channel: Box<dyn sealedoff_hypervisor::Channel>,
    read: &FileRead,
) -> Result<(), Refusal> {
    let Some(part) = read.opened.card.part(PartKind::Files) else {
        return Ok(());
    };
    let timed = sealedoff_devlog::span("spacefile", "-", || "unpack a Space file's files".into());
    let done = (|| {
        let ended = || Refusal::new(Code::ReaderEnded, Where::Files, "");
        let f = At {
            file: read.file.clone(),
            at: 0,
        };
        // Read the part again from the file that is still open; it must be the part that was
        // checked.
        let mut bytes = read
            .session
            .part(f, &read.opened.card, PartKind::Files)
            .map_err(|_| Refusal::file(Code::FileChanged))?;
        // Send it to the agent, which unpacks it into the Space's home.
        let mut session = crate::session::Session::open(channel, 1).map_err(|_| ended())?;
        // The Space answers with nothing, or with the code of the rule that the files broke.
        match session.home_unpack(
            &mut bytes,
            part.size,
            &part.sha256,
            part.entries,
            part.bytes,
        ) {
            Ok(None) => Ok(()),
            Ok(Some(code)) => Err(Refusal::new(
                Code::parse(&code).unwrap_or(Code::Packed),
                Where::Files,
                "",
            )),
            Err(_) => Err(ended()),
        }
    })();
    timed.end(
        done.as_ref()
            .err()
            .map(|r: &Refusal| r.code.as_str())
            .as_ref(),
    );
    done
}

/// Adds a Space from a Space file, whole: the Space is made, then its files are unpacked in a VM
/// started for that alone, with no network. This is for a caller that has the engine to itself (the
/// developer's tool, the tests); the app takes the same steps but frees its lock in between
/// (`crates/host/src/spacefile.rs`).
pub fn add(
    m: &mut SpaceManager,
    read: &FileRead,
    planned: &str,
    choice: Choice,
) -> Result<SpaceRecord, FileError> {
    let made = m.file_add(read, planned, choice)?;
    if !made.origin.as_ref().is_some_and(|o| o.pending) {
        return Ok(made);
    }
    let filled = match m.file_job(&made.id) {
        Ok(channel) => fill(channel, read).map_err(FileError::Refused),
        Err(e) => Err(FileError::Engine(e)),
    };
    m.file_job_over(&made.id);
    match filled.and_then(|()| m.file_filled(&made.id).map_err(FileError::Engine)) {
        Ok(r) => Ok(r),
        Err(e) => {
            m.file_abandon(&made.id);
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::manager;
    use sealedoff_spacefile::source;
    use std::os::unix::net::UnixStream;
    use std::thread::JoinHandle;

    const CARD: &str = r#"
id      = "example.acme.desk"
version = "1.2.0"
name    = "Acme Desk"
about   = "Trade from a Space of its own."
color   = "teal"
symbol  = "bank"

[apps]
template = "browser"

[[open]]
app     = "firefox"
address = "https://{server}/desk"

[[open]]
app     = "firefox"
address = "https://app.acme.example/"

[asks]
internet    = "listed"
websites    = ["app.acme.example"]
copying-out = "block"
files       = "ask"
unlock      = "touch-id-every-time"

[[questions]]
id    = "server"
kind  = "website"
label = "Your company's server"

[lang.de]
name = "Acme Tisch"
"#;

    fn file(dir: &Path, toml: &str, key: Option<&sealedoff_spacefile::SecretKey>) -> FileRead {
        let (card, found) = source::read(toml);
        assert!(found.is_empty(), "{found:?}");
        let card = card.unwrap();
        let mark = key.map(|k| k.mark(&card.to_bytes(), card::FORMAT));
        let bytes = container::write(
            Vec::new(),
            &card,
            mark.as_ref(),
            |_| Err(std::io::Error::other("none")),
            None,
        )
        .unwrap();
        let path = dir.join(format!("{}.sealedoff", card.id));
        std::fs::write(&path, bytes).unwrap();
        read(&path, None).unwrap()
    }

    fn answers(pairs: &[(&str, &str)]) -> Choice {
        Choice {
            answers: pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            ..Default::default()
        }
    }

    /// Goes the whole way from a Space file to a Space: what the sheet shows is what the Space
    /// gets.
    #[test]
    fn a_space_file_becomes_a_space_set_as_its_sheet_said() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let f = file(dir.path(), CARD, None);
        // The sheet shows the card, and nothing is made.
        let plan = m.file_plan(&f).unwrap();
        assert_eq!(
            (
                plan.name.as_str(),
                plan.free_name.as_str(),
                plan.color,
                plan.symbol
            ),
            ("Acme Desk", "Acme Desk", Color::Teal, Symbol::Bank)
        );
        assert_eq!(plan.who, Who::Nobody);
        assert_eq!(plan.starts[0].sites, ["app.acme.example"]);
        assert_eq!(plan.questions[0].id, "server");
        assert!(m.spaces().next().is_none(), "a plan makes nothing");

        // Added, the Space has the look and the settings from the sheet.
        let made = m
            .file_add(&f, &plan.file, answers(&[("server", "desk.corp.example")]))
            .unwrap();
        let s = made.settings();
        assert_eq!(
            (made.kind, made.name.as_str(), made.color, made.symbol),
            (Kind::Other, "Acme Desk", Color::Teal, Some(Symbol::Bank))
        );
        assert_eq!(
            (s.network, s.paste_out, s.files, s.unlock),
            (
                Network::Allowlist,
                Verdict::Block,
                Verdict::Ask,
                sealedoff_policy::Unlock::TouchIdEveryOpen
            )
        );
        // What a Space file can't ask for is never on: devices, Keep running, the microphone.
        assert!(
            s.devices.is_none()
                && !made.keep_running
                && made.microphone.is_none()
                && !made.without_asking
        );
        // The answer is on the list of websites and in the address that is opened.
        assert_eq!(made.allowlist, ["app.acme.example", "desk.corp.example"]);
        assert_eq!(made.template.as_deref(), Some("browser"));
        let origin = made.origin.clone().unwrap();
        assert_eq!(
            (origin.id.as_str(), origin.version.as_str(), origin.maker),
            ("example.acme.desk", "1.2.0", None)
        );
        assert_eq!(
            m.file_opens(&made.id),
            [
                Entry {
                    app: "firefox".into(),
                    address: Some("https://desk.corp.example/desk".into())
                },
                Entry {
                    app: "firefox".into(),
                    address: Some("https://app.acme.example/".into())
                }
            ]
        );
        // The Space has a key and a home of its own, like any Space.
        assert!(m.top_path(&made.id).exists() && made.key_mark.is_some());
        assert_eq!(m.activity(0).last().unwrap().key, "feed.spacefile.added");
        // Adding the file again gives a second Space, with the next free name and another colour.
        let again = m.file_plan(&f).unwrap();
        assert_eq!(
            (again.free_name.as_str(), again.already.as_deref()),
            ("Acme Desk 2", Some("Acme Desk"))
        );
        assert_ne!(again.color, Color::Teal);
        let second = m
            .file_add(&f, &again.file, answers(&[("server", "desk.corp.example")]))
            .unwrap();
        assert_ne!(second.id, made.id);
    }

    /// A missing answer, one of the wrong kind and one to a question that was not asked are
    /// refused, and nothing is left on the disk.
    #[test]
    fn an_answer_must_be_one_its_question_takes_or_nothing_is_made() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let f = file(dir.path(), CARD, None);
        let plan = m.file_plan(&f).unwrap();
        for bad in [
            answers(&[]),
            answers(&[("server", "not a website")]),
            answers(&[("server", "co.uk")]),
            answers(&[("server", "a.example"), ("other", "x")]),
        ] {
            assert!(matches!(
                m.file_add(&f, &plan.file, bad),
                Err(FileError::Answer(_))
            ));
        }
        assert!(m.spaces().next().is_none());
        assert!(!dir
            .path()
            .join("volumes")
            .read_dir()
            .is_ok_and(|mut d| d.next().is_some()));
    }

    /// A Space whose files never all arrived is gone at the next start, with its key, its disk and
    /// the template made for it alone. A Space that has all its files is not touched.
    #[test]
    fn a_half_added_space_is_taken_away_whole_at_the_next_start() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let toml = CARD.replace(
            "template = \"browser\"",
            "template = \"browser\"\npackages = [\"gimp\"]",
        );
        let f = file(dir.path(), &toml, None);
        let add = |m: &mut SpaceManager| {
            let plan = m.file_plan(&f).unwrap();
            m.file_add(&f, &plan.file, answers(&[("server", "a.example")]))
                .unwrap()
        };
        let whole = add(&mut m);
        let half = add(&mut m);
        let templates = m.templates().len();
        let r = m.spaces.get_mut(&half.id).unwrap();
        r.origin.as_mut().unwrap().pending = true;
        m.save().unwrap();
        assert_eq!(m.spaces().count(), 1, "not a Space yet");
        drop(m);
        let m = manager(dir.path());
        assert!(m.space(&half.id).is_none() && m.space(&whole.id).is_some());
        assert_eq!(m.templates().len(), templates - 1);
        assert!(m.template(half.template.as_deref().unwrap()).is_err());
        for gone in [
            m.top_path(&half.id),
            m.key_path(&half.id),
            m.fallback_path(&half.id),
        ] {
            assert!(!gone.exists(), "{gone:?}");
        }
    }

    /// If the template can't be recorded, neither it nor the Space it was for exists afterwards.
    #[test]
    fn a_template_that_cannot_be_written_is_not_left_behind() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let toml = CARD.replace(
            "template = \"browser\"",
            "template = \"browser\"\npackages = [\"gimp\"]",
        );
        let f = file(dir.path(), &toml, None);
        let plan = m.file_plan(&f).unwrap();
        let before = m.templates().len();
        let record = "templates/templates.json";
        crate::testkit::can_write(dir.path(), record, false);
        let answers = answers(&[("server", "a.example")]);
        assert!(m.file_add(&f, &plan.file, answers).is_err());
        crate::testkit::can_write(dir.path(), record, true);
        assert_eq!(m.templates().len(), before);
        assert!(m.spaces().next().is_none());
    }

    /// Plays the agent of a file job's VM: it packs `home`, and unpacks what it is sent unless
    /// `refuses` names a rule. The bytes it was sent come back when the engine hangs up.
    fn agent(home: &'static [u8], refuses: &'static str) -> (UnixStream, JoinHandle<Vec<u8>>) {
        use sealedoff_protocol::{encode, Decoder, GuestMsg, HostMsg};
        use std::io::{Read, Write};
        let (ours, mut s) = UnixStream::pair().unwrap();
        let at_work = std::thread::spawn(move || {
            // Say hello, then answer each request until the engine hangs up.
            let say = |s: &mut UnixStream, m: GuestMsg| {
                let _ = s.write_all(&encode(&m).unwrap());
            };
            let agent = "test".into();
            say(&mut s, GuestMsg::Hello { agent });
            let (mut d, mut buf, mut got) = (Decoder::<HostMsg>::new(), [0u8; 4096], Vec::new());
            loop {
                match s.read(&mut buf) {
                    Ok(0) | Err(_) => return got,
                    Ok(n) => d.push(&buf[..n]),
                }
                while let Ok(Some(m)) = d.next_msg() {
                    match m {
                        // Asked to pack: the whole home in one piece, then what it held.
                        HostMsg::HomePull => {
                            let data = home.to_vec();
                            say(&mut s, GuestMsg::HomeData { data, last: true });
                            let packed = GuestMsg::HomePacked {
                                code: String::new(),
                                entries: 2,
                                bytes: 5,
                                left_out: 1,
                            };
                            say(&mut s, packed);
                        }
                        // Sent files: keep them, and answer after the last piece.
                        HostMsg::HomeBytes { data, last } => {
                            got.extend(data);
                            if last {
                                let code = refuses.into();
                                say(&mut s, GuestMsg::HomeUnpacked { code });
                            }
                        }
                        _ => {}
                    }
                }
            }
        });
        (ours, at_work)
    }

    /// A Space's files go into its Space file and out of it unchanged, through the two file job
    /// VMs. If the Space refuses the files, its code comes back, and nothing is unpacked from a
    /// part that was changed.
    #[test]
    fn a_space_s_files_travel_whole_or_not_at_all() {
        const HOME: &[u8] = b"packed as only the Space reads it";
        let dir = tempfile::tempdir().unwrap();
        let (card, _) = source::read(CARD);
        let (channel, at_work) = agent(HOME, "");
        let spool = pack(Box::new(channel)).unwrap();
        at_work.join().unwrap();
        let out = dir.path().join("with files.sealedoff");
        let saved = write(&card.unwrap(), Some(spool), None, &out, None, false).unwrap();
        assert_eq!(saved.left_out, 1);

        let f = read(&out, None).unwrap();
        let (channel, at_work) = agent(b"", "");
        fill(Box::new(channel), &f).unwrap();
        assert_eq!(at_work.join().unwrap(), HOME);
        let (channel, _at_work) = agent(b"", Code::TooMuch.as_str());
        assert_eq!(fill(Box::new(channel), &f).unwrap_err().code, Code::TooMuch);

        // One byte of the part changed after the file was read, so the Space is never told that it
        // has everything.
        let mut bytes = std::fs::read(&out).unwrap();
        let at = bytes.windows(HOME.len()).position(|w| w == HOME).unwrap();
        bytes[at] ^= 1;
        let mut same = std::fs::OpenOptions::new().write(true).open(&out).unwrap();
        std::io::Write::write_all(&mut same, &bytes).unwrap();
        let (channel, _at_work) = agent(b"", "");
        assert!(fill(Box::new(channel), &f).is_err());
    }

    /// SealedOff was updated, and the base image is another one. No Space uses the template without apps,
    /// so nothing has renewed it. A Space's files can go in and out all the same.
    #[test]
    fn a_space_s_files_travel_after_an_update_too() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let id = m.create(crate::kinds::Kind::Work, None).unwrap().id;
        drop(m);
        std::fs::write(dir.path().join("base.img"), vec![8u8; 64 * 4096]).unwrap();
        let mut m = manager(dir.path());
        let old = &m
            .template(crate::templates::EMPTY_TEMPLATE)
            .unwrap()
            .current
            .sha256;
        assert_ne!(*old, m.signed(), "still as it was before the update");
        let job = m.file_job(&id).map(drop);
        m.file_job_over(&id);
        job.unwrap();
    }

    #[test]
    fn another_file_than_the_one_the_sheet_showed_is_not_added() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let f = file(dir.path(), CARD, None);
        let plan = m.file_plan(&f).unwrap();
        let other = file(dir.path(), &CARD.replace("1.2.0", "1.2.1"), None);
        let r = m.file_add(&other, &plan.file, answers(&[("server", "a.example")]));
        assert!(matches!(r, Err(FileError::Refused(r)) if r.code == Code::FileChanged));
        assert!(m.spaces().next().is_none());
    }

    #[test]
    fn a_card_that_adds_apps_gets_a_template_of_its_own_and_loses_it_if_the_space_fails() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let toml = CARD.replace(
            "template = \"browser\"",
            "template = \"browser\"\npackages = [\"gimp\"]\nkits = [\"python\"]",
        );
        let f = file(dir.path(), &toml, None);
        let plan = m.file_plan(&f).unwrap();
        assert!(plan.builds);
        let made = m
            .file_add(&f, &plan.file, answers(&[("server", "a.example")]))
            .unwrap();
        let t = m
            .template(made.template.as_deref().unwrap())
            .unwrap()
            .clone();
        assert_eq!(
            (t.name.as_deref(), t.from.as_deref(), t.stock),
            (Some("Acme Desk"), Some("browser"), false)
        );
        assert!(
            t.recipe.contains(&"firefox".to_string()) && t.recipe.contains(&"gimp".to_string())
        );
        assert_eq!(t.kits, ["python"]);
        // Its apps are turned on once the build has made them.
        assert!(made.fresh && m.templates_to_build().contains(&t.id));
        // With a name that is taken, neither the Space nor a template for it is made.
        let before = m.templates().len();
        let r = m.file_add(
            &f,
            &plan.file,
            Choice {
                name: Some("Acme Desk".into()),
                ..answers(&[("server", "a.example")])
            },
        );
        assert!(matches!(
            r,
            Err(FileError::Engine(EngineError::SpaceNameTaken(_)))
        ));
        assert_eq!(m.templates().len(), before);
    }

    #[test]
    fn what_this_mac_lacks_is_said_before_anything_is_made() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let f = file(
            dir.path(),
            &CARD.replace(
                "template = \"browser\"",
                "template = \"browser\"\nkits = [\"no-such-kit\"]",
            ),
            None,
        );
        assert_eq!(m.file_plan(&f).unwrap_err().code, Code::NoSuchKit);
        // A file made for a newer SealedOff.
        m.set_version("0.4.0");
        let ok = file(dir.path(), CARD, None);
        assert!(m.file_plan(&ok).is_ok());
        let mut newer = file(dir.path(), CARD, None);
        newer.opened.card.needs = "9.0.0".into();
        assert_eq!(m.file_plan(&newer).unwrap_err().code, Code::NewerFormat);
        // A path that is not a file at all.
        assert_eq!(read(dir.path(), None).unwrap_err().code, Code::NotAFile);
        let pipe = dir.path().join("pipe.sealedoff");
        let name = std::ffi::CString::new(pipe.to_str().unwrap()).unwrap();
        // SAFETY: the name is a C string that lives until the call returns.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        assert_eq!(read(&pipe, None).unwrap_err().code, Code::NotAFile);
        assert_eq!(
            read(&dir.path().join("missing"), None).unwrap_err().code,
            Code::NotAFile
        );
    }

    /// Each line that a card can have under `[asks]` changes one setting of the Space, and nothing
    /// else.
    #[test]
    fn each_thing_asked_for_is_one_setting() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let base = "id = \"example.a.b\"\nversion = \"1.0.0\"\nname = \"NAME\"\n[apps]\ntemplate = \"empty\"\n[asks]\n";
        let mut n = 0;
        // Adds a Space whose card has only these lines.
        let mut add = |m: &mut SpaceManager, asks: &str| {
            n += 1;
            let f = file(
                dir.path(),
                &format!(
                    "{}{asks}",
                    base.replace("NAME", &format!("S{n}"))
                        .replace("a.b", &format!("a.b{n}"))
                ),
                None,
            );
            let plan = m.file_plan(&f).unwrap();
            m.file_add(&f, &plan.file, Choice::default()).unwrap()
        };
        // A card that asks for nothing special.
        let r = add(&mut m, "");
        let s = r.settings();
        assert_eq!(
            (
                s.network,
                s.paste_out,
                s.files,
                s.unlock,
                r.internet.clone(),
                r.disposable
            ),
            (
                Network::Direct,
                Verdict::Ask,
                Verdict::Ask,
                sealedoff_policy::Unlock::WithSealedOff,
                Internet::Normal,
                false
            )
        );
        // Then one thing at a time.
        let r = add(&mut m, "internet = \"none\"\nerase-each-time = true\n");
        assert_eq!((r.settings().network, r.disposable), (Network::None, true));
        let r = add(&mut m, "airgapped = true\ninternet = \"none\"\n");
        assert!(r.airgapped() && r.settings().network == Network::None);
        let r = add(&mut m, "connection = \"tor\"\n");
        assert_eq!(r.internet, Internet::Through(vec![ApplianceKind::Tor]));
        let r = add(&mut m, "connection = \"pihole\"\n");
        assert_eq!(r.internet, Internet::Through(vec![ApplianceKind::PiHole]));
        // A Space with a VPN reaches nothing until the user gives the VPN's file.
        let r = add(&mut m, "connection = \"vpn\"\n");
        assert_eq!(r.internet, Internet::Off);
    }

    /// The key that marked the file, and the website its maker claims, are kept with the Space.
    #[test]
    fn a_marked_space_file_keeps_who_marked_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let key = sealedoff_spacefile::SecretKey::from_seed(&[9; 32]);
        let f = file(
            dir.path(),
            &format!("{CARD}\n[maker]\nwebsite = \"acme.example\"\n"),
            Some(&key),
        );
        let plan = m.file_plan(&f).unwrap();
        assert_eq!(
            plan.who,
            Who::Claims {
                site: "acme.example".into()
            }
        );
        let made = m
            .file_add(&f, &plan.file, answers(&[("server", "a.example")]))
            .unwrap();
        let o = made.origin.unwrap();
        assert_eq!(
            (o.maker, o.website.as_deref()),
            (Some(key.public().text()), Some("acme.example"))
        );
    }

    /// Saves a Space, reads the file again and adds it as a second Space. A file saved with a
    /// password is only read, with the right one and without.
    #[test]
    fn a_space_is_saved_as_it_is_set_and_comes_back_the_same() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let work = m
            .create_on(Kind::Work, Some("Client work"), "everyday")
            .unwrap();
        m.set_allowlist(&work.id, vec!["bank.example".into(), "localhost".into()])
            .unwrap();
        let r = m.spaces.get_mut(&work.id).unwrap();
        r.protection = Level::LockedDown.settings();
        m.save().unwrap();
        let (card, left_out) = m.file_card_of(&work.id).unwrap();
        // A Space file can't name `localhost` as a website.
        assert_eq!(
            (left_out, card.asks.websites.clone()),
            (1, vec!["bank.example".to_string()])
        );
        assert_eq!(
            (
                card.name.as_str(),
                card.apps.template.as_str(),
                card.asks.internet,
                card.asks.copying_out,
                card.asks.unlock
            ),
            (
                "Client work",
                "everyday",
                card::Internet::Listed,
                card::Crossing::Block,
                card::Unlock::TouchIdEveryTime
            )
        );
        assert!(card.id.starts_with("saved."));
        let out = dir.path().join("Client work.sealedoff");
        let saved = write(&card, None, None, &out, None, false).unwrap();
        assert_eq!(saved.size, std::fs::metadata(&out).unwrap().len());
        // Saving never writes over an existing file, and leaves no temporary file beside it.
        assert_eq!(
            write(&card, None, None, &out, None, false)
                .unwrap_err()
                .code,
            Code::NotSaved
        );
        assert!(!dir.path().join("Client work.sealedoff.saving").exists());
        // The saved file holds nothing of the Space's key, its id here or its files.
        let bytes = std::fs::read(&out).unwrap();
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains(&work.id) && !text.contains(work.key_mark.as_deref().unwrap()));
        // Adding it back gives another Space with the same settings and a new key.
        let f = read(&out, None).unwrap();
        let plan = m.file_plan(&f).unwrap();
        assert_eq!(plan.free_name, "Client work 2");
        let back = m.file_add(&f, &plan.file, Choice::default()).unwrap();
        let (a, b) = (m.record(&work.id).unwrap().settings(), back.settings());
        assert_eq!(
            (a.network, a.paste_out, a.files, a.unlock),
            (b.network, b.paste_out, b.files, b.unlock)
        );
        assert_eq!(back.allowlist, ["bank.example"]);
        assert_ne!(back.key_mark, work.key_mark);

        // A file locked with a password opens only with that password.
        let locked = dir.path().join("locked.sealedoff");
        write(
            &card,
            None,
            None,
            &locked,
            Some("a password for this file"),
            false,
        )
        .unwrap();
        assert_eq!(read(&locked, None).unwrap_err().code, Code::PasswordNeeded);
        assert_eq!(
            read(&locked, Some("another")).unwrap_err().code,
            Code::WrongPassword
        );
        assert!(read(&locked, Some("a password for this file")).is_ok());
    }

    /// Packs a maker's folder with a start-up script, and reads it as a user's Mac does.
    fn with_script(dir: &Path, card: &str, names: &str) -> FileRead {
        use std::os::unix::fs::PermissionsExt;
        let folder = dir.join("maker");
        let startup = folder.join("startup");
        std::fs::create_dir_all(&startup).unwrap();
        std::fs::write(folder.join("space.toml"), card).unwrap();
        std::fs::write(startup.join("run"), "#!/bin/sh\necho ready\n").unwrap();
        std::fs::write(startup.join("names"), names).unwrap();
        let may_run = std::fs::Permissions::from_mode(0o755);
        std::fs::set_permissions(startup.join("run"), may_run).unwrap();
        let packed = source::read_folder(&folder).unwrap_or_else(|e| panic!("{e:?}"));
        let path = dir.join("with-script.sealedoff");
        let out = packed.write(Vec::new(), None, None).unwrap();
        std::fs::write(&path, out).unwrap();
        read(&path, None).unwrap()
    }

    const SITE: &str = r#"
id      = "example.acme.site"
version = "1.0.0"
name    = "Site"

[apps]
template = "empty"
kits     = ["claude"]

[asks]
internet = "listed"
websites = ["acme.example"]
"#;

    /// A Space file's start-up script arrives switched off, packed as it came; its names never reach the
    /// internet for that Space from the first moment; and saved again, the Space takes it along.
    #[test]
    fn a_start_up_script_comes_with_the_file_and_waits_for_a_yes() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let f = with_script(dir.path(), SITE, "files.example.org\n");
        let plan = m.file_plan(&f).unwrap();
        assert_eq!(plan.startup.last().unwrap().sites, ["files.example.org"]);
        let made = m.file_add(&f, &plan.file, Choice::default()).unwrap();
        let kept = made.startup.clone().unwrap();
        assert!(!kept.may_run() && kept.packed.is_some());
        assert!(m.startup_folder(&made.id).unwrap().is_none());
        let rules = m.rules_of(m.record(&made.id).unwrap());
        assert!(!rules.may_look_up("files.example.org") && rules.may_look_up("acme.example"));
        // After the yes it is handed over as the one packed file, which unpacks to the folder.
        m.allow_startup(&made.id).unwrap();
        let handed = m.startup_folder(&made.id).unwrap().unwrap();
        assert_eq!(handed.packed.unwrap().entries, 2);
        let part = f.opened.card.part(PartKind::Startup).unwrap();
        let data = &handed.files[0].data;
        assert_eq!(sealedoff_spacefile::sha256_hex(data), part.sha256);
        // Saved and added again, it is there, and off again.
        let out = dir.path().join("again.sealedoff");
        save(&mut m, &made.id, false, &out, None, false).unwrap();
        let again = read(&out, None).unwrap();
        assert_eq!(again.opened.card.part(PartKind::Startup), Some(part));
        let plan = m.file_plan(&again).unwrap();
        let second = m.file_add(&again, &plan.file, Choice::default()).unwrap();
        assert!(!second.startup.as_ref().unwrap().may_run());
        // Nothing of packing or adding is left in the state folder beside the two Spaces' own.
        m.delete(&second.id).unwrap();
        m.delete(&made.id).unwrap();
        let left = std::fs::read_dir(dir.path().join("startup")).map_or(0, |d| d.count());
        assert_eq!(left, 0);
    }

    /// A script that was chosen as a folder on this Mac travels too.
    #[test]
    fn a_folder_chosen_here_is_saved_with_the_space() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let id = m.create(Kind::Work, None).unwrap().id;
        let run = crate::startup::StartupFile {
            path: "run".into(),
            mode: 0o755,
            data: b"#!/bin/sh\necho ready\n".to_vec(),
        };
        m.set_startup(&id, vec![run], &["files.example.org".into()])
            .unwrap();
        let out = dir.path().join("work.sealedoff");
        save(&mut m, &id, false, &out, None, false).unwrap();
        let card = read(&out, None).unwrap().opened.card;
        assert_eq!(card.startup.unwrap().names, ["files.example.org"]);
        assert!(!dir.path().join(format!("startup-packing-{id}")).exists());
    }

    /// A Space that reaches only a list reaches what its kits need too, and the sheet says so. A name
    /// that a kit needs can't be the Space's own.
    #[test]
    fn the_websites_of_its_kits_are_on_the_list_and_on_the_sheet() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let f = file(dir.path(), SITE, None);
        let plan = m.file_plan(&f).unwrap();
        for site in ["acme.example", "claude.ai", "anthropic.com"] {
            assert!(plan.starts[0].sites.iter().any(|s| s == site), "{site}");
            assert!(plan.promise.sites.iter().any(|s| s == site), "{site}");
        }
        let made = m.file_add(&f, &plan.file, Choice::default()).unwrap();
        let mut list = made.allowlist.clone();
        let mut said = plan.starts[0].sites.clone();
        list.sort();
        said.sort();
        assert_eq!(list, said, "the Space reaches what the sheet said");
        let clash = with_script(dir.path(), SITE, "www.claude.ai\n");
        assert_eq!(m.file_plan(&clash).unwrap_err().code, Code::Startup);
    }

    /// Settings that a card has no words for are saved as the next stricter ones, and some kinds of
    /// Space are not saved at all.
    #[test]
    fn what_a_space_file_can_not_ask_for_is_saved_as_the_nearest_it_can() {
        let dir = tempfile::tempdir().unwrap();
        let mut m = manager(dir.path());
        let s = m
            .create_on(Kind::Personal, Some("Loose"), "everyday")
            .unwrap();
        let r = m.spaces.get_mut(&s.id).unwrap();
        r.protection = Level::Everyday.settings();
        r.keep_running = true;
        r.without_asking = true;
        m.save().unwrap();
        let (card, _) = m.file_card_of(&s.id).unwrap();
        // Everyday lets text and files out without asking; the Space file asks first instead.
        assert_eq!(
            (card.asks.copying_out, card.asks.files),
            (card::Crossing::Ask, card::Crossing::Ask)
        );
        let text = String::from_utf8(card.to_bytes()).unwrap();
        assert!(!text.contains("keep_running") && !text.contains("without_asking"));
        // A Vault, a throwaway and a Mac are not saved this way.
        let vault = m
            .create_space(crate::SpaceChoices::of(Kind::Vault))
            .unwrap();
        assert_eq!(m.file_card_of(&vault.id).unwrap_err().code, Code::NotSaved);
        assert_eq!(
            m.file_card_of("no-such-space").unwrap_err().code,
            Code::NotSaved
        );
    }
}
