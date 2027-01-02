// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! The card: the part of a Space file that the Mac reads to know what is in it.
//!
//! The card says how the Space looks, which apps to build and what it asks for. It holds the
//! maker's questions, and the size and hash of every part that follows. What a Space file may ask
//! for is one list, [`Asks`], the same for every file.
//!
//! A card is JSON in exactly the bytes that this code writes. It is read, written again and
//! compared, so no field can come twice, be unknown, or hide behind another spelling.
//!
//! How it works:
//! 1. [`Card::read`] takes the bytes, reads the fields and compares the spelling.
//! 2. [`Card::check`] then holds the card to every rule, one group of fields after another. Every
//!    broken rule becomes a [`Refusal`] with its place in the card.
//!
//! Where it fits:
//! - `container.rs` reads the card before anything else in the file. `source.rs` makes one from a
//!   maker's `space.toml` and holds it to the same rules.
//! - The engine turns [`Asks`] into the new Space's settings (`crates/engine/src/spacefile.rs`).

use crate::code::{Code, Refusal, Where};
use crate::words;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The format this code reads and writes.
pub const FORMAT: u16 = 1;
/// The newest version of the format that this code reads. It is the format of a Space file with a
/// start-up script, and of no other: see [`Card::format_needed`].
pub const NEWEST: u16 = 2;
/// The version of what a maker's program may rely on inside a Space.
pub const CONTRACT: u16 = 1;
/// The Alpine release from which this SealedOff builds every template.
pub const BASE: &str = "alpine-3.24";
/// The oldest SealedOff that can add a Space file of this format.
pub const FIRST_SEALEDOFF: &str = "0.4.0";
/// The oldest SealedOff that can add a Space file with a start-up script.
pub const FIRST_WITH_STARTUP: &str = "0.13.0";

/// The largest card, in bytes.
pub const MAX_CARD: usize = 64 << 10;
/// The longest name of a Space or of a program. Like every length of a text here, it counts
/// characters as a person sees them.
pub const MAX_NAME: usize = 40;
/// The longest line about what the Space is for.
pub const MAX_ABOUT: usize = 120;
/// The longest text of a question.
pub const MAX_LABEL: usize = 80;
/// The longest line under a question.
pub const MAX_HELP: usize = 160;
/// The longest choice of a question.
pub const MAX_CHOICE: usize = 40;
/// The most choices of a question.
pub const MAX_CHOICES: usize = 12;
/// The most questions a Space file asks.
pub const MAX_QUESTIONS: usize = 12;
/// The most names a Space file's start-up script makes the Space's own.
pub const MAX_STARTUP_NAMES: usize = 16;
/// The most websites a Space file lists.
pub const MAX_WEBSITES: usize = 32;
/// The most Alpine packages a Space file adds.
pub const MAX_PACKAGES: usize = 24;
/// The most kits a Space file adds.
pub const MAX_KITS: usize = 8;
/// The most apps a Space file opens, and the most programs of its maker that it shows as apps.
pub const MAX_OPEN: usize = 8;
/// The most other languages a card has its words in.
pub const MAX_LANGUAGES: usize = 40;
/// The longest answer to a question.
pub const MAX_ANSWER: usize = 256;
/// The longest address, in bytes.
pub const MAX_ADDRESS: usize = 512;
/// The longest path of a packed file, in bytes.
pub const MAX_PATH: usize = 1024;

/// How many bytes each character of an answer may take on average. This is enough for any writing
/// and for emoji made of several parts, and it limits how many accents can be piled on a letter.
const MOST_BYTES_SEEN: usize = 8;

/// The stock templates a Space file may start from.
pub const TEMPLATES: &[&str] = &["everyday", "browser", "developer", "empty", "passwords"];
/// The colours a Space file may suggest: all of SealedOff's except red, which is Incognito's.
pub const COLORS: &[&str] = &[
    "blue", "teal", "magenta", "amber", "green", "violet", "graphite",
];
/// The symbols a Space file may suggest: all of SealedOff's except the key (the Vault's) and the
/// laptop (a Mac Space's).
pub const SYMBOLS: &[&str] = &[
    "briefcase",
    "house",
    "bank",
    "code",
    "flask",
    "spark",
    "heart",
    "school",
    "cart",
    "people",
    "travel",
    "globe",
    "games",
    "leaf",
    "book",
    "camera",
];

/// What a Space file asks to reach on the internet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Internet {
    /// Any website.
    #[default]
    Any,
    /// Only the websites it lists.
    Listed,
    /// No internet.
    None,
}

/// How the Space's traffic reaches the internet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Connection {
    /// Directly, like any program's.
    #[default]
    Normal,
    /// Through Tor.
    Tor,
    /// Through a Pi-hole of its own, which blocks ads.
    Pihole,
    /// Through the user's own VPN. The VPN's file is never in a Space file, so the Space has no
    /// internet until the user adds it.
    Vpn,
}

/// What happens when something is about to leave the Space. A Space file can't ask for *Allow*.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Crossing {
    /// The user is asked each time.
    #[default]
    Ask,
    /// It is refused.
    Block,
}

/// How often the Space asks for Touch ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Unlock {
    /// Not for this Space alone: it is open whenever SealedOff is.
    #[default]
    TouchIdOnce,
    /// Each time it opens.
    TouchIdEveryTime,
}

/// The one list of what a Space file may ask for. Nothing outside this list is ever taken from a
/// Space file, whoever made it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Asks {
    /// What it may reach on the internet.
    #[serde(default)]
    pub internet: Internet,
    /// The websites it may reach, each with its subdomains. Only with [`Internet::Listed`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub websites: Vec<String>,
    /// How its traffic reaches the internet.
    #[serde(default)]
    pub connection: Connection,
    /// Whether the Space is made without a network device, which can't be changed later.
    #[serde(default)]
    pub airgapped: bool,
    /// What happens to text that is copied out of it.
    #[serde(default)]
    pub copying_out: Crossing,
    /// What happens to files that go in or out.
    #[serde(default)]
    pub files: Crossing,
    /// Whether its files are erased each time it stops.
    #[serde(default)]
    pub erase_each_time: bool,
    /// How often it asks for Touch ID.
    #[serde(default)]
    pub unlock: Unlock,
}

/// The names in [`Asks`] with the values each may have. A refusal quotes them.
pub const ASKS: &[(&str, &[&str])] = &[
    ("internet", &["any", "listed", "none"]),
    ("websites", &[]),
    ("connection", &["normal", "tor", "pihole", "vpn"]),
    ("airgapped", &["true", "false"]),
    ("copying_out", &["ask", "block"]),
    ("files", &["ask", "block"]),
    ("erase_each_time", &["true", "false"]),
    ("unlock", &["touch-id-once", "touch-id-every-time"]),
];

/// Who made the Space file, as the card claims.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Maker {
    /// The website that says whom the mark's key belongs to. It is a claim until it has been
    /// checked.
    pub website: String,
}

/// The apps the Space is built with.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Apps {
    /// One of [`TEMPLATES`].
    pub template: String,
    /// Alpine packages added to it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packages: Vec<String>,
    /// SealedOff's kits added to it, by id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kits: Vec<String>,
}

/// The kind of window an address opens in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Window {
    /// The app's usual window, with tabs and an address bar.
    #[default]
    Tabs,
    /// A window for this address alone, without tabs or an address bar.
    App,
}

/// An app of the Space that opens, with the address it opens at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Open {
    /// The app's id, as its `.desktop` file is named.
    pub app: String,
    /// The address, in the form that [`address`] reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
    /// The kind of window.
    #[serde(default)]
    pub window: Window,
}

/// A program of the maker that is shown as an app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProgramOpen {
    /// The app's name.
    pub name: String,
    /// The program's file in the programs part. It is never a command line.
    pub run: String,
    /// A picture in the programs part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// Whether it runs in a terminal window.
    #[serde(default)]
    pub terminal: bool,
}

/// Which of the maker's programs are used for what. Each is a file in the programs part. No version
/// of SealedOff runs them yet.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Programs {
    /// Runs once, when the Space first starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_start: Option<String>,
    /// Runs to find out whether the Space works.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<String>,
    /// Runs after a newer Space file has updated the Space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_update: Option<String>,
    /// The programs shown as apps.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open: Vec<ProgramOpen>,
}

impl Programs {
    /// Lists the fields that name no file among `files`, or a file that must run but is not
    /// executable (SF-216).
    ///
    /// `files` are the files in the programs part, with their modes. Reading the card alone can't
    /// find this mistake.
    pub fn missing<'a>(&self, files: impl Iterator<Item = (&'a str, u32)>) -> Vec<String> {
        let files: std::collections::HashMap<&str, u32> = files.collect();
        let run = |mode: &u32| mode & 0o111 != 0;
        let mut out = Vec::new();
        for (field, path) in [
            ("first_start", &self.first_start),
            ("check", &self.check),
            ("after_update", &self.after_update),
        ] {
            if path
                .as_ref()
                .is_some_and(|p| !files.get(p.as_str()).is_some_and(run))
            {
                out.push(format!("programs.{field}"));
            }
        }
        for (i, o) in self.open.iter().enumerate() {
            if !files.get(o.run.as_str()).is_some_and(run) {
                out.push(format!("programs.open[{i}].run"));
            }
            if o.icon
                .as_ref()
                .is_some_and(|p| !files.contains_key(p.as_str()))
            {
                out.push(format!("programs.open[{i}].icon"));
            }
        }
        out
    }
}

/// The kind of answer a question takes ([`Question::takes`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum QuestionKind {
    /// One line of plain words.
    Text,
    /// One of the question's choices.
    Choice,
    /// `yes` or `no`.
    YesNo,
    /// A website's name.
    Website,
    /// One line that is never shown again.
    Secret,
}

/// A question that the user answers before the Space is made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    /// Its id, which no other question has. `{id}` in an address stands for the answer.
    pub id: String,
    /// The kind of answer it takes.
    pub kind: QuestionKind,
    /// The question as the user reads it.
    pub label: String,
    /// A line of help below the question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    /// The answer that is filled in already. A secret has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
    /// The choices of a [`QuestionKind::Choice`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<String>,
    /// Whether the user may leave it unanswered.
    #[serde(default)]
    pub optional: bool,
}

impl Question {
    /// Returns whether `answer` is valid for this question. The Mac asks this before it sends an
    /// answer, and the Space's agent before it stores one.
    pub fn takes(&self, answer: &str) -> bool {
        let one_line = |s: &str| {
            !s.is_empty()
                && words::seen(s) <= MAX_ANSWER
                && s.len() <= MAX_ANSWER * MOST_BYTES_SEEN
                && !s.chars().any(char::is_control)
        };
        match self.kind {
            QuestionKind::Text => one_line(answer) && words::plain(answer, MAX_ANSWER),
            QuestionKind::Secret => one_line(answer),
            QuestionKind::Choice => self.choices.iter().any(|c| c == answer),
            QuestionKind::YesNo => matches!(answer, "yes" | "no"),
            QuestionKind::Website => words::website(answer),
        }
    }
}

/// What a new Space starts with.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    /// A GitHub project, `owner/name`, that a kit is started for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub github: Option<String>,
}

/// Where the maker publishes newer versions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Updates {
    /// The address of the newest Space file. It is only asked when the user clicks.
    pub address: String,
}

/// The texts of a question in another language.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuestionWords {
    /// The text for [`Question::label`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// The text for [`Question::help`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
}

/// The texts of a card in another language.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Language {
    /// The text for [`Card::name`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The text for [`Card::about`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    /// The texts of the questions, by the questions' ids.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub questions: BTreeMap<String, QuestionWords>,
}

/// What the card says of the start-up script that comes with it. The script itself is in the
/// start-up part, which is unpacked only inside the Space.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Startup {
    /// The websites' names that the script makes mean the Space itself.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
}

/// The kind of a part that may follow the card and the mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PartKind {
    /// The maker's own programs, which are read-only in the Space.
    Programs,
    /// A script that sets the Space up as its administrator each time it starts, and what it needs.
    Startup,
    /// Files for the Space's home.
    Files,
}

impl PartKind {
    /// Returns the name of this part for a refusal.
    pub fn part(self) -> Where {
        match self {
            PartKind::Programs => Where::Programs,
            PartKind::Startup => Where::Startup,
            PartKind::Files => Where::Files,
        }
    }

    /// Returns the most bytes a part of this kind may have, both packed and unpacked.
    pub fn max_bytes(self) -> u64 {
        match self {
            PartKind::Programs => 512 << 20,
            PartKind::Startup => 16 << 20,
            PartKind::Files => 8 << 30,
        }
    }

    /// Returns the most folders, files and links in a part of this kind.
    pub fn max_entries(self) -> u64 {
        match self {
            PartKind::Programs => 20_000,
            PartKind::Startup => 256,
            // A Space's home has room for this many files.
            PartKind::Files => 524_288,
        }
    }
}

/// A part that follows the card, as the card promises it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    /// The kind of part.
    pub kind: PartKind,
    /// Its size in the Space file, in bytes.
    pub size: u64,
    /// SHA-256 of those bytes, in hex.
    pub sha256: String,
    /// How many files, folders and links it unpacks to.
    pub entries: u64,
    /// How many bytes its files and links' targets have when unpacked.
    pub bytes: u64,
}

/// The card of a Space file, with its fields in the order in which they are written.
///
/// A card from [`Card::read`] keeps every rule of the format. One made in code has to be checked
/// with [`Card::check`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Card {
    /// The version of the format: see [`Card::format_needed`].
    pub format: u16,
    /// The version of the contract, [`CONTRACT`].
    pub contract: u16,
    /// The id that the maker chose for this Space file and keeps for all its versions: see
    /// [`id_ok`].
    pub id: String,
    /// The version of this Space file, as [`Version`] reads it.
    pub version: String,
    /// The Space's name.
    pub name: String,
    /// One line about what the Space is for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    /// One of [`COLORS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// One of [`SYMBOLS`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// Who the card says made it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maker: Option<Maker>,
    /// The Alpine release it is built on, [`BASE`].
    pub base: String,
    /// The oldest SealedOff that can add this Space file.
    pub needs: String,
    /// The apps that are built into the Space.
    pub apps: Apps,
    /// What opens when the user opens the Space.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open: Vec<Open>,
    /// Which of the maker's programs are used for what, if there are any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub programs: Option<Programs>,
    /// What there is to say of its start-up script, if it has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub startup: Option<Startup>,
    /// What the Space file asks for.
    pub asks: Asks,
    /// The questions for the user.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<Question>,
    /// What the new Space starts with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<Start>,
    /// Where newer versions are published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updates: Option<Updates>,
    /// The card's texts in other languages, by language tag.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub lang: BTreeMap<String, Language>,
    /// The parts that follow, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<Part>,
}

/// A version such as `1.2.0` or `1.2.0-rc.1`. Versions are ordered as SemVer orders them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    /// The three numbers.
    pub numbers: [u32; 3],
    /// The parts of a pre-release (`rc`, `1`); empty for a release.
    pub pre: Vec<String>,
}

impl Version {
    /// Reads a version. Returns `None` for text in any other form.
    pub fn parse(s: &str) -> Option<Version> {
        let (core, pre) = match s.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (s, None),
        };
        // The three numbers, without leading zeros.
        let number = |p: &str| {
            let plain = !p.is_empty() && p.len() <= 6 && p.bytes().all(|b| b.is_ascii_digit());
            (plain && (p == "0" || !p.starts_with('0'))).then(|| p.parse::<u32>().ok())?
        };
        let mut numbers = [0u32; 3];
        let mut parts = core.split('.');
        for n in &mut numbers {
            *n = number(parts.next()?)?;
        }
        if parts.next().is_some() {
            return None;
        }
        // The parts of the pre-release, if there is one.
        let pre = match pre {
            None => Vec::new(),
            Some(p) => {
                let ids: Vec<String> = p.split('.').map(str::to_string).collect();
                let ok = ids.len() <= 4
                    && ids.iter().all(|i| {
                        !i.is_empty()
                            && i.len() <= 16
                            && i.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                            && (!i.bytes().all(|b| b.is_ascii_digit())
                                || i == "0"
                                || !i.starts_with('0'))
                    });
                if !ok {
                    return None;
                }
                ids
            }
        };
        Some(Version { numbers, pre })
    }

    /// Returns whether this is a release. A pre-release is never offered as an update.
    pub fn is_release(&self) -> bool {
        self.pre.is_empty()
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        use std::cmp::Ordering::*;
        self.numbers.cmp(&other.numbers).then_with(|| {
            match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Equal,
                (true, false) => Greater,
                (false, true) => Less,
                (false, false) => {
                    for (a, b) in self.pre.iter().zip(&other.pre) {
                        let c = match (a.parse::<u64>(), b.parse::<u64>()) {
                            (Ok(x), Ok(y)) => x.cmp(&y),
                            (Ok(_), Err(_)) => Less,
                            (Err(_), Ok(_)) => Greater,
                            (Err(_), Err(_)) => a.cmp(b),
                        };
                        if c != Equal {
                            return c;
                        }
                    }
                    self.pre.len().cmp(&other.pre.len())
                }
            }
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

/// Returns whether `id` may be the id of a Space file. An id is the maker's label for the file and
/// is never shown as a name.
pub fn id_ok(id: &str) -> bool {
    let edge = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    (3..=64).contains(&id.len())
        && id.bytes().all(|b| edge(b) || b == b'.' || b == b'-')
        && edge(id.as_bytes()[0])
        && edge(id.as_bytes()[id.len() - 1])
}

/// What is wrong with a field, when a card could not be read ([`Card::from_value_said`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Wrong {
    /// The format has no such field at this place. Holds the names of the fields it has there.
    Unknown(Vec<String>),
    /// A field that every card must have is missing.
    Missing,
    /// The field does not take this value. Holds the values it takes.
    Value(Vec<String>),
    /// The value is of the wrong kind, or the request is not in the list.
    Other,
}

/// Returns whether `p` is the name of an Alpine package, without a version or a repository.
pub fn package_ok(p: &str) -> bool {
    (1..=64).contains(&p.len())
        && p.as_bytes()[0].is_ascii_alphanumeric()
        && p.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"+._-".contains(&b))
}

fn kit_ok(k: &str) -> bool {
    (1..=32).contains(&k.len())
        && k.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn question_id_ok(id: &str) -> bool {
    (1..=32).contains(&id.len())
        && id.as_bytes()[0].is_ascii_lowercase()
        && id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Returns whether `a` can be the id of an installed app, which is the name of its `.desktop` file.
fn app_ok(a: &str) -> bool {
    (1..=96).contains(&a.len())
        && a.as_bytes()[0].is_ascii_alphanumeric()
        && a.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

/// Returns whether `t` is a language tag such as `de`, `pt-BR` or `zh-Hans`.
fn language_ok(t: &str) -> bool {
    let mut parts = t.split('-');
    let first = parts.next().unwrap_or("");
    (2..=3).contains(&first.len())
        && first.bytes().all(|b| b.is_ascii_lowercase())
        && parts.clone().count() <= 2
        && parts.all(|p| (2..=4).contains(&p.len()) && p.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// Returns whether `p` names a GitHub project as `owner/name`.
///
/// `sealedoff-protocol` has the same rule. It is written twice because this crate is under
/// Apache-2.0 and takes nothing from the others; a test in that crate checks that the two agree.
pub fn project_ok(p: &str) -> bool {
    let owner = |s: &str| {
        (1..=39).contains(&s.len())
            && !s.starts_with('-')
            && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    };
    let name = |s: &str| {
        (1..=100).contains(&s.len())
            && !s.starts_with(['-', '.'])
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    };
    p.split_once('/').is_some_and(|(o, n)| owner(o) && name(n))
}

/// Returns whether `p` can be a path in the programs part: plain ASCII, relative, and without `..`.
pub fn program_path_ok(p: &str) -> bool {
    !p.is_empty()
        && p.len() <= 255
        && !p.starts_with('/')
        && p.split('/').all(|c| {
            !c.is_empty()
                && c != "."
                && c != ".."
                && c.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b))
        })
}

/// The parts of an address that is made of fixed text and answers.
pub struct Address<'a> {
    /// The website it leads to; `None` when an answer gives the website.
    pub website: Option<&'a str>,
    /// The ids of the questions whose answers are in it.
    pub answers: Vec<&'a str>,
}

/// Reads an address in the form a card may hold: `https://`, then a website's name or one
/// `{answer}`, then a path of plain characters and `{answer}`s.
///
/// Returns `None` for anything else. There can be no port, login or query, which the user would not
/// notice.
pub fn address(a: &str) -> Option<Address<'_>> {
    let rest = a.strip_prefix("https://")?;
    if a.len() > MAX_ADDRESS {
        return None;
    }
    let (host, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let mut answers = Vec::new();
    // The website is written out, or is the answer to one question.
    let website = match host.strip_prefix('{').and_then(|h| h.strip_suffix('}')) {
        Some(id) if question_id_ok(id) => {
            answers.push(id);
            None
        }
        Some(_) => return None,
        None if words::website(host) => Some(host),
        None => return None,
    };
    // Collect the answers in the path.
    let mut rest = path;
    while let Some(open) = rest.find(['{', '}']) {
        if rest.as_bytes()[open] == b'}' {
            return None;
        }
        let close = rest[open..].find('}')? + open;
        let id = &rest[open + 1..close];
        if !question_id_ok(id) {
            return None;
        }
        answers.push(id);
        rest = &rest[close + 1..];
    }
    // The rest of the path may only have plain characters.
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"/-._~{}".contains(&b);
    path.bytes()
        .all(plain)
        .then_some(Address { website, answers })
}

impl Address<'_> {
    /// Returns the address with the answers filled in. `None` if an answer is missing or is not the
    /// name of a website.
    pub fn filled(template: &str, answer: impl Fn(&str) -> Option<String>) -> Option<String> {
        address(template)?;
        let mut out = String::with_capacity(template.len());
        let mut rest = template;
        while let Some(open) = rest.find('{') {
            let close = rest[open..].find('}')? + open;
            let given = answer(&rest[open + 1..close])?;
            if !words::website(&given) {
                return None;
            }
            out.push_str(&rest[..open]);
            out.push_str(&given);
            rest = &rest[close + 1..];
        }
        out.push_str(rest);
        Some(out)
    }
}

/// The rules that a card was found to break, each with its place in the card.
#[derive(Default)]
struct Broken(Vec<Refusal>);

impl Broken {
    /// Notes a broken rule.
    fn rule(&mut self, code: Code, at: impl Into<String>) {
        self.0.push(Refusal::new(code, Where::Card, at));
    }
}

impl Card {
    /// Writes the card. These are the bytes that a mark signs and that a reader compares with.
    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).expect("a card is plain data")
    }

    /// Reads a card and holds it to every rule. Returns the first broken rule, if there is one.
    ///
    /// `marked` says whether the Space file has a mark; only then may it have programs or ask for a
    /// secret.
    pub fn read(bytes: &[u8], marked: bool) -> Result<Card, Refusal> {
        let (card, broken) = Self::read_all(bytes, marked);
        match broken.into_iter().next() {
            Some(r) => Err(r),
            None => Ok(card.expect("no rule broken")),
        }
    }

    /// Reads a card like [`Self::read`], but returns every broken rule. The maker's tool prints
    /// them all.
    pub fn read_all(bytes: &[u8], marked: bool) -> (Option<Card>, Vec<Refusal>) {
        let card = |code, at: &str| Refusal::new(code, Where::Card, at);
        if bytes.len() > MAX_CARD {
            return (None, vec![card(Code::TooBig, "")]);
        }
        let value: serde_json::Value = match serde_json::from_slice(bytes) {
            Ok(v) => v,
            Err(_) => return (None, vec![card(Code::CardNotRead, "")]),
        };
        // A newer format may have fields that this code does not know, so the format is checked
        // first.
        match value.get("format").and_then(|f| f.as_u64()) {
            Some(f) if (FORMAT as u64..=NEWEST as u64).contains(&f) => {}
            Some(f) if f > NEWEST as u64 => return (None, vec![card(Code::NewerFormat, "format")]),
            _ => return (None, vec![card(Code::CardField, "format")]),
        }
        let parsed = match Self::from_value(value) {
            Ok(c) => c,
            Err(r) => return (None, vec![r]),
        };
        if parsed.to_bytes() != bytes {
            return (None, vec![card(Code::CardNotRead, "")]);
        }
        let broken = parsed.check(marked);
        (Some(parsed), broken)
    }

    /// Makes a card from its fields, whether they were written as JSON in a Space file or as TOML
    /// in a maker's folder.
    ///
    /// A request that is not in the list is refused with a code of its own. Every other field that
    /// is unknown or of the wrong kind is refused as a field.
    pub(crate) fn from_value(value: serde_json::Value) -> Result<Card, Refusal> {
        Card::from_value_said(value).map_err(|(r, _)| r)
    }

    /// Makes a card like [`Card::from_value`]. A refusal also says what is wrong with the field,
    /// for the maker's tool to print; it has only names of this format, and no value from the card.
    pub(crate) fn from_value_said(value: serde_json::Value) -> Result<Card, (Refusal, Wrong)> {
        if let Some(r) = asks_outside(&value) {
            return Err((r, Wrong::Other));
        }
        serde_json::from_value(value).map_err(|e| {
            // serde's message names the field and never the value. There is nothing but the message
            // to tell one mistake from another, and a test checks that its wording stays the same.
            let said = e.to_string();
            let mut names = said
                .split('`')
                .skip(1)
                .step_by(2)
                .filter(|f| f.len() <= 64)
                .map(str::to_string);
            let mut at = names.next().unwrap_or_default();
            let wrong = if said.starts_with("unknown field") {
                Wrong::Unknown(names.collect())
            } else if said.starts_with("missing field") {
                Wrong::Missing
            } else if said.starts_with("unknown variant") {
                Wrong::Value(names.collect())
            } else {
                // In this message the quoted text is a value from the card and not a name, so it is
                // dropped.
                at.clear();
                Wrong::Other
            };
            (Refusal::new(Code::CardField, Where::Card, at), wrong)
        })
    }

    /// Returns every rule this card breaks, in the order of its fields. `marked` says whether the
    /// Space file has a mark.
    pub fn check(&self, marked: bool) -> Vec<Refusal> {
        let mut broken = Broken::default();
        self.own_fields(&mut broken);
        self.apps_named(&mut broken);
        self.what_it_asks(&mut broken);
        self.questions_asked(marked, &mut broken);
        self.what_opens(&mut broken);
        self.programs_brought(marked, &mut broken);
        self.startup_brought(&mut broken);
        self.project_and_updates(marked, &mut broken);
        self.other_languages(&mut broken);
        self.parts_promised(&mut broken);
        broken.0
    }

    /// Returns the format that a file with this card has: the lowest that has everything in it. So a
    /// file that needs nothing new is one that every SealedOff reads.
    pub fn format_needed(&self) -> u16 {
        match self.startup.is_some() || self.part(PartKind::Startup).is_some() {
            true => NEWEST,
            false => FORMAT,
        }
    }

    /// Checks the format, the id, the versions, the texts and the look.
    fn own_fields(&self, broken: &mut Broken) {
        if self.format != self.format_needed() {
            broken.rule(Code::NewerFormat, "format");
        }
        if self.contract != CONTRACT {
            broken.rule(Code::Contract, "contract");
        }
        if self.base != BASE {
            broken.rule(Code::Contract, "base");
        }
        // The id and the two versions.
        if !id_ok(&self.id) {
            broken.rule(Code::BadId, "id");
        }
        if Version::parse(&self.version).is_none() {
            broken.rule(Code::BadVersion, "version");
        }
        match (Version::parse(&self.needs), Version::parse(FIRST_SEALEDOFF)) {
            (Some(n), Some(first)) if n.is_release() && n >= first => {}
            _ => broken.rule(Code::BadVersion, "needs"),
        }
        // The texts, the look, and the maker's website.
        if !words::name(&self.name, MAX_NAME) {
            broken.rule(Code::Words, "name");
        }
        if self
            .about
            .as_ref()
            .is_some_and(|a| !words::plain(a, MAX_ABOUT))
        {
            broken.rule(Code::Words, "about");
        }
        if self
            .color
            .as_ref()
            .is_some_and(|c| !COLORS.contains(&c.as_str()))
        {
            broken.rule(Code::Look, "color");
        }
        if self
            .symbol
            .as_ref()
            .is_some_and(|s| !SYMBOLS.contains(&s.as_str()))
        {
            broken.rule(Code::Look, "symbol");
        }
        if self
            .maker
            .as_ref()
            .is_some_and(|m| !words::website(&m.website))
        {
            broken.rule(Code::Website, "maker.website");
        }
    }

    /// Checks the template, and the packages and kits that are added to it.
    fn apps_named(&self, broken: &mut Broken) {
        if !TEMPLATES.contains(&self.apps.template.as_str()) {
            broken.rule(Code::Template, "apps.template");
        }
        if self.apps.packages.len() > MAX_PACKAGES {
            broken.rule(Code::Package, "apps.packages");
        }
        for (i, p) in self.apps.packages.iter().enumerate() {
            if !package_ok(p) || self.apps.packages[..i].contains(p) {
                broken.rule(Code::Package, format!("apps.packages[{i}]"));
            }
        }
        if self.apps.kits.len() > MAX_KITS {
            broken.rule(Code::Kit, "apps.kits");
        }
        for (i, k) in self.apps.kits.iter().enumerate() {
            if !kit_ok(k) || self.apps.kits[..i].contains(k) {
                broken.rule(Code::Kit, format!("apps.kits[{i}]"));
            }
        }
    }

    /// Checks the requests: each one, and that they make sense together.
    fn what_it_asks(&self, broken: &mut Broken) {
        let a = &self.asks;
        if a.websites.len() > MAX_WEBSITES {
            broken.rule(Code::CardBounds, "asks.websites");
        }
        for (i, w) in a.websites.iter().enumerate() {
            if !words::website(w) || a.websites[..i].contains(w) {
                broken.rule(Code::Website, format!("asks.websites[{i}]"));
            }
        }
        if !a.websites.is_empty() && a.internet != Internet::Listed {
            broken.rule(Code::AsksConflict, "asks.websites");
        }
        if a.airgapped && (a.internet != Internet::None || a.connection != Connection::Normal) {
            broken.rule(Code::AsksConflict, "asks.airgapped");
        }
        if a.connection != Connection::Normal && a.internet == Internet::None {
            broken.rule(Code::AsksConflict, "asks.connection");
        }
        // A Space that erases its files each time it stops can't come with files.
        if a.erase_each_time && self.part(PartKind::Files).is_some() {
            broken.rule(Code::AsksConflict, "asks.erase_each_time");
        }
    }

    /// Checks the maker's questions. Only a marked Space file may ask for a secret.
    fn questions_asked(&self, marked: bool, broken: &mut Broken) {
        if self.questions.len() > MAX_QUESTIONS {
            broken.rule(Code::Question, "questions");
        }
        for (i, q) in self.questions.iter().enumerate() {
            let at = |f: &str| format!("questions[{i}].{f}");
            if !question_id_ok(&q.id) || self.questions[..i].iter().any(|o| o.id == q.id) {
                broken.rule(Code::Question, at("id"));
            }
            if !words::plain(&q.label, MAX_LABEL) {
                broken.rule(Code::Words, at("label"));
            }
            if q.help.as_ref().is_some_and(|h| !words::plain(h, MAX_HELP)) {
                broken.rule(Code::Words, at("help"));
            }
            let is_choice = q.kind == QuestionKind::Choice;
            if is_choice != !q.choices.is_empty()
                || (is_choice && !(2..=MAX_CHOICES).contains(&q.choices.len()))
            {
                broken.rule(Code::Question, at("choices"));
            }
            for (j, c) in q.choices.iter().enumerate() {
                if !words::plain(c, MAX_CHOICE) || q.choices[..j].contains(c) {
                    broken.rule(Code::Words, format!("questions[{i}].choices[{j}]"));
                }
            }
            match &q.default {
                // A card never holds the answer to a secret question.
                Some(_) if q.kind == QuestionKind::Secret => {
                    broken.rule(Code::Question, at("default"))
                }
                Some(d) if !q.takes(d) => broken.rule(Code::Question, at("default")),
                _ => {}
            }
            if q.kind == QuestionKind::Secret && !marked {
                broken.rule(Code::NeedsMark, at("kind"));
            }
        }
    }

    /// Checks the apps that open, and that the Space may reach their addresses.
    fn what_opens(&self, broken: &mut Broken) {
        let a = &self.asks;
        let website_answer = |id: &str| {
            self.questions
                .iter()
                .any(|q| q.id == id && q.kind == QuestionKind::Website)
        };

        if self.open.len() > MAX_OPEN {
            broken.rule(Code::Entry, "open");
        }
        for (i, o) in self.open.iter().enumerate() {
            if !app_ok(&o.app) {
                broken.rule(Code::Entry, format!("open[{i}].app"));
            }
            match o.address.as_deref().map(|t| (t, address(t))) {
                None => {
                    if o.window == Window::App {
                        broken.rule(Code::Entry, format!("open[{i}].window"));
                    }
                }
                Some((_, None)) => broken.rule(Code::Entry, format!("open[{i}].address")),
                Some((_, Some(parsed))) => {
                    if !parsed.answers.iter().all(|id| website_answer(id)) {
                        broken.rule(Code::Entry, format!("open[{i}].address"));
                    }
                    // The Space must be allowed to reach an address with a fixed website.
                    let reaches = |w: &str| {
                        a.websites
                            .iter()
                            .any(|l| w == l || w.ends_with(&format!(".{l}")))
                    };
                    // A name of the Space's own is answered in the Space, whatever it reaches.
                    let own = |w: &str| {
                        let names = self.startup.iter().flat_map(|s| &s.names);
                        names.into_iter().any(|n| w == n)
                    };
                    match (a.internet, parsed.website) {
                        (_, Some(w)) if own(w) => {}
                        (Internet::None, _) => {
                            broken.rule(Code::AsksConflict, format!("open[{i}].address"))
                        }
                        (Internet::Listed, Some(w)) if !reaches(w) => {
                            broken.rule(Code::AsksConflict, format!("open[{i}].address"))
                        }
                        _ => {}
                    }
                }
            }
        }
    }

    /// Checks the start-up script: the card speaks of one exactly when one comes with it, and its names
    /// are websites' names that the Space is not to reach on the internet.
    ///
    /// It needs no mark. Anybody can make a mark, and nobody checks whose it is, so it would say
    /// nothing; what stands between a stranger's script and the Space is the user's own yes.
    fn startup_brought(&self, broken: &mut Broken) {
        let Some(s) = &self.startup else {
            if self.part(PartKind::Startup).is_some() {
                broken.rule(Code::Startup, "startup");
            }
            return;
        };
        if self.part(PartKind::Startup).is_none() {
            broken.rule(Code::Startup, "parts");
        }
        // A Space that erases its files each time leaves nothing behind, and a script is kept.
        if self.asks.erase_each_time {
            broken.rule(Code::AsksConflict, "asks.erase_each_time");
        }
        if s.names.len() > MAX_STARTUP_NAMES {
            broken.rule(Code::Startup, "startup.names");
        }
        let under = |top: &str, name: &str| {
            name.strip_suffix(top)
                .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
        };
        for (i, n) in s.names.iter().enumerate() {
            let asked = self.asks.websites.iter();
            let clash = asked.into_iter().any(|w| under(w, n) || under(n, w));
            if !words::website(n) || clash || s.names[..i].contains(n) {
                broken.rule(Code::Startup, format!("startup.names[{i}]"));
            }
        }
    }

    /// Checks the maker's programs: the card must describe them if there is such a part, and the
    /// Space file must be marked.
    fn programs_brought(&self, marked: bool, broken: &mut Broken) {
        let has_programs = self.parts.iter().any(|p| p.kind == PartKind::Programs);
        match &self.programs {
            None if has_programs => broken.rule(Code::Programs, "programs"),
            None => {}
            Some(_) if !has_programs => broken.rule(Code::Programs, "parts"),
            Some(p) => {
                if !marked {
                    broken.rule(Code::NeedsMark, "programs");
                }
                // The programs that run by themselves, and then those shown as apps.
                for (f, path) in [
                    ("first_start", &p.first_start),
                    ("check", &p.check),
                    ("after_update", &p.after_update),
                ] {
                    if path.as_ref().is_some_and(|x| !program_path_ok(x)) {
                        broken.rule(Code::Programs, format!("programs.{f}"));
                    }
                }
                if p.open.len() > MAX_OPEN {
                    broken.rule(Code::Entry, "programs.open");
                }
                for (i, o) in p.open.iter().enumerate() {
                    if !words::name(&o.name, MAX_NAME)
                        || p.open[..i].iter().any(|x| x.name == o.name)
                    {
                        broken.rule(Code::Words, format!("programs.open[{i}].name"));
                    }
                    if !program_path_ok(&o.run) {
                        broken.rule(Code::Programs, format!("programs.open[{i}].run"));
                    }
                    if o.icon.as_ref().is_some_and(|x| !program_path_ok(x)) {
                        broken.rule(Code::Programs, format!("programs.open[{i}].icon"));
                    }
                }
            }
        }
    }

    /// Checks the project that a kit starts with, and the address of newer versions.
    fn project_and_updates(&self, marked: bool, broken: &mut Broken) {
        if let Some(g) = self.start.as_ref().and_then(|s| s.github.as_ref()) {
            if !project_ok(g) {
                broken.rule(Code::Project, "start.github");
            }
        }
        if let Some(u) = &self.updates {
            // Only a marked Space file can be updated by a newer one.
            let fixed =
                address(&u.address).is_some_and(|x| x.website.is_some() && x.answers.is_empty());
            if !fixed || !marked {
                broken.rule(Code::Entry, "updates.address");
            }
        }
    }

    /// Checks the texts in other languages by the same rules as the original texts.
    fn other_languages(&self, broken: &mut Broken) {
        if self.lang.len() > MAX_LANGUAGES {
            broken.rule(Code::Language, "lang");
        }
        for (tag, l) in &self.lang {
            if !language_ok(tag) {
                broken.rule(Code::Language, "lang");
                continue;
            }
            if l.name.as_ref().is_some_and(|n| !words::name(n, MAX_NAME)) {
                broken.rule(Code::Language, format!("lang.{tag}.name"));
            }
            if l.about
                .as_ref()
                .is_some_and(|a| !words::plain(a, MAX_ABOUT))
            {
                broken.rule(Code::Language, format!("lang.{tag}.about"));
            }
            for (id, w) in &l.questions {
                let known = self.questions.iter().any(|q| &q.id == id);
                let ok = known
                    && w.label.as_ref().is_none_or(|x| words::plain(x, MAX_LABEL))
                    && w.help.as_ref().is_none_or(|x| words::plain(x, MAX_HELP));
                if !ok {
                    broken.rule(Code::Language, format!("lang.{tag}.questions"));
                }
            }
        }
    }

    /// Checks the list of parts: in the right order, each kind once, and within the limits.
    fn parts_promised(&self, broken: &mut Broken) {
        let kinds: Vec<PartKind> = self.parts.iter().map(|p| p.kind).collect();
        let mut in_order = kinds.clone();
        in_order.sort();
        in_order.dedup();
        if kinds != in_order {
            broken.rule(Code::PartsList, "parts");
        }
        for (i, p) in self.parts.iter().enumerate() {
            let hex = p.sha256.len() == 64
                && p.sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
            if !hex {
                broken.rule(Code::PartsList, format!("parts[{i}].sha256"));
            }
            if p.size == 0 || p.size > p.kind.max_bytes() || p.bytes > p.kind.max_bytes() {
                broken.rule(Code::TooBig, format!("parts[{i}]"));
            }
            if p.entries > p.kind.max_entries() {
                broken.rule(Code::TooMany, format!("parts[{i}].entries"));
            }
        }
    }

    /// Returns the part of this kind that the card promises, if there is one.
    pub fn part(&self, kind: PartKind) -> Option<&Part> {
        self.parts.iter().find(|p| p.kind == kind)
    }

    /// Returns the name and the line about the Space in the first of `languages` that the card has,
    /// or else in its original language.
    pub fn words_for(&self, languages: &[&str]) -> (&str, Option<&str>) {
        let own = languages.iter().find_map(|tag| {
            self.lang
                .get(*tag)
                .or_else(|| self.lang.get(tag.split('-').next()?))
        });
        (
            own.and_then(|l| l.name.as_deref()).unwrap_or(&self.name),
            own.and_then(|l| l.about.as_deref())
                .or(self.about.as_deref()),
        )
    }
}

/// Returns the first request that is not in the one list, or has a value the list does not allow
/// (SF-209).
fn asks_outside(card: &serde_json::Value) -> Option<Refusal> {
    asks_outside_all(card).into_iter().next()
}

/// Lists every request that is not in the one list, or has a value the list does not allow. The
/// first one refuses a Space file; the maker's tool names them all.
pub(crate) fn asks_outside_all(card: &serde_json::Value) -> Vec<Refusal> {
    let mut out = Vec::new();
    let mut no = |at: String| out.push(Refusal::new(Code::AsksOutside, Where::Card, at));
    let asks = match card.get("asks") {
        Some(serde_json::Value::Object(o)) => o,
        // If there is no list, or something else is in its place, the field has the wrong kind,
        // which is reported elsewhere.
        _ => return out,
    };
    for (name, value) in asks {
        let Some((_, may)) = ASKS.iter().find(|(n, _)| n == name) else {
            no(format!("asks.{name}"));
            continue;
        };
        let said = match value {
            serde_json::Value::String(s) => s.clone(),
            serde_json::Value::Bool(b) => b.to_string(),
            serde_json::Value::Array(_) if name == "websites" => continue,
            _ => {
                no(format!("asks.{name}"));
                continue;
            }
        };
        if !may.contains(&said.as_str()) {
            no(format!("asks.{name}"));
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Makes a small valid card, which the tests change.
    pub(crate) fn card() -> Card {
        Card {
            format: FORMAT,
            contract: CONTRACT,
            id: "example.acme.terminal".into(),
            version: "1.2.0".into(),
            name: "Acme Terminal".into(),
            about: Some("Trade from a Space of its own.".into()),
            color: Some("teal".into()),
            symbol: Some("bank".into()),
            maker: None,
            base: BASE.into(),
            needs: FIRST_SEALEDOFF.into(),
            apps: Apps {
                template: "everyday".into(),
                packages: vec!["python3".into()],
                kits: vec![],
            },
            open: vec![],
            programs: None,
            startup: None,
            asks: Asks {
                internet: Internet::Listed,
                websites: vec!["api.acme.example".into()],
                ..Default::default()
            },
            questions: vec![],
            start: None,
            updates: None,
            lang: BTreeMap::new(),
            parts: vec![],
        }
    }

    /// Lists the codes and places of every rule that the card breaks.
    fn codes(c: &Card, marked: bool) -> Vec<(Code, String)> {
        c.check(marked)
            .into_iter()
            .map(|r| (r.code, r.at))
            .collect()
    }

    /// Makes a question of this kind.
    fn question(id: &str, kind: QuestionKind) -> Question {
        Question {
            id: id.into(),
            kind,
            label: "Your server".into(),
            help: None,
            default: None,
            choices: vec![],
            optional: false,
        }
    }

    #[test]
    fn a_card_reads_back_as_it_was_written() {
        let c = card();
        assert_eq!(Card::read(&c.to_bytes(), false).unwrap(), c);
        assert!(c.check(false).is_empty());
    }

    /// A card with a start-up script is of format 2 and says so; one without stays format 1, so that
    /// every SealedOff there is reads it. The names go to the Mac, and the script does not.
    #[test]
    fn only_a_start_up_script_makes_a_card_format_2() {
        let mut c = card();
        assert_eq!(c.format_needed(), FORMAT);
        c.startup = Some(Startup {
            names: vec!["files.acme.example".into()],
        });
        c.parts.push(Part {
            kind: PartKind::Startup,
            size: 1,
            sha256: "0".repeat(64),
            entries: 1,
            bytes: 1,
        });
        assert_eq!(codes(&c, false), [(Code::NewerFormat, "format".into())]);
        c.format = c.format_needed();
        assert_eq!((c.format, codes(&c, false)), (NEWEST, vec![]));
        let text = String::from_utf8(c.to_bytes()).unwrap();
        assert!(text.contains(r#""startup":{"names":["files.acme.example"]},"asks""#));
        assert_eq!(Card::read(text.as_bytes(), false).unwrap(), c);
    }

    /// A card with every field, in the bytes it is written in. A mark signs these bytes, and every
    /// other writer of the format must produce the same.
    #[test]
    fn a_card_with_every_field_is_written_in_these_bytes() {
        let bytes = concat!(
            r#"{"format":1,"contract":1,"id":"example.acme.terminal","version":"1.2.0-rc.1","#,
            r#""name":"Acme \"Terminal\" \\ Büro","about":"Trade from a Space.","color":"teal","#,
            r#""symbol":"bank","maker":{"website":"acme.example"},"base":"alpine-3.24","#,
            r#""needs":"0.4.0","apps":{"template":"everyday","packages":["python3"],"kits":["dev"]},"#,
            r#""open":[{"app":"firefox","address":"https://{server}/a/b","window":"app"}],"#,
            r#""programs":{"first_start":"bin/first","check":"bin/check","after_update":"bin/after","#,
            r#""open":[{"name":"Acme","run":"bin/acme","icon":"icon.png","terminal":false}]},"#,
            r#""asks":{"internet":"listed","websites":["api.acme.example"],"connection":"tor","#,
            r#""airgapped":false,"copying_out":"block","files":"ask","erase_each_time":false,"#,
            r#""unlock":"touch-id-every-time"},"questions":[{"id":"server","kind":"website","#,
            r#""label":"Your server","help":"As desk.example.org","default":"desk.example.org","#,
            r#""optional":true},{"id":"tone","kind":"choice","label":"Tone","#,
            r#""choices":["Friendly","Formal"],"optional":false}],"start":{"github":"acme/desk"},"#,
            r#""updates":{"address":"https://acme.example/new"},"lang":{"de":{"name":"Acme-Terminal","#,
            r#""about":"Handeln.","questions":{"server":{"label":"Dein Server","help":"Etwa so"}}},"#,
            r#""pt-BR":{"name":"Terminal"}},"parts":[{"kind":"programs","size":5,"sha256":""#,
            "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff",
            r#"","entries":2,"bytes":9}]}"#,
        );
        let card = Card::read(bytes.as_bytes(), true).unwrap();
        assert_eq!(std::str::from_utf8(&card.to_bytes()).unwrap(), bytes);
    }

    /// The kind of mistake is read from serde's messages, so their wording must stay the same.
    #[test]
    fn what_is_wrong_with_a_field_is_told_apart() {
        let wrong = |change: &dyn Fn(&mut serde_json::Value)| {
            let mut v = serde_json::to_value(card()).unwrap();
            change(&mut v);
            let (r, wrong) = Card::from_value_said(v).unwrap_err();
            (r.code, r.at, wrong)
        };
        let (code, at, w) = wrong(&|v| v["colour"] = "teal".into());
        assert_eq!((code, at.as_str()), (Code::CardField, "colour"));
        assert!(matches!(w, Wrong::Unknown(known) if known.contains(&"color".to_string())));
        let (_, at, w) = wrong(&|v| {
            v.as_object_mut().unwrap().remove("version");
        });
        assert_eq!((at.as_str(), w), ("version", Wrong::Missing));
        let ask = |kind: &str| serde_json::json!([{ "id": "a", "kind": kind, "label": "b", "optional": false }]);
        let (_, at, w) = wrong(&|v| v["questions"] = ask("number"));
        assert_eq!(at, "number");
        assert!(matches!(w, Wrong::Value(may) if may.len() == 5 && may[0] == "text"));
        let (_, at, w) = wrong(&|v| v["name"] = 5.into());
        assert_eq!((at.as_str(), w), ("", Wrong::Other));
    }

    #[test]
    fn only_the_tools_own_bytes_are_a_card() {
        let bytes = card().to_bytes();
        let text = String::from_utf8(bytes.clone()).unwrap();
        let refused = |b: &[u8]| Card::read(b, false).unwrap_err().code;
        // A space too many, fields in another order, a field that comes twice, and a number in
        // another form.
        assert_eq!(refused(format!(" {text}").as_bytes()), Code::CardNotRead);
        assert_eq!(
            refused(text.replace("\"format\":1", "\"format\":1.0").as_bytes()),
            Code::CardField
        );
        assert_eq!(
            refused(
                text.replace("\"id\":", "\"id\":\"other.id\",\"id\":")
                    .as_bytes()
            ),
            Code::CardNotRead
        );
        assert_eq!(
            refused(
                text.replace("Acme Terminal", "Acme \\u0054erminal")
                    .as_bytes()
            ),
            Code::CardNotRead
        );
        assert_eq!(
            refused(
                text.replace("\"contract\":1,", "\"contract\":1,\"extra\":true,")
                    .as_bytes()
            ),
            Code::CardField
        );
        assert_eq!(refused(b"{"), Code::CardNotRead);
        assert_eq!(refused(b"[]"), Code::CardField);
        assert_eq!(refused(&vec![b' '; MAX_CARD + 1]), Code::TooBig);
        assert_eq!(
            refused(text.replace("\"format\":1", "\"format\":2").as_bytes()),
            Code::NewerFormat
        );
        // Very deep nesting is refused and does not crash the reader.
        assert_eq!(refused("[".repeat(5000).as_bytes()), Code::CardNotRead);
    }

    #[test]
    fn a_request_outside_the_list_is_said_as_that() {
        let text = String::from_utf8(card().to_bytes()).unwrap();
        for (from, to, at) in [
            (
                "\"copying_out\":\"ask\"",
                "\"copying_out\":\"allow\"",
                "asks.copying_out",
            ),
            ("\"files\":\"ask\"", "\"files\":\"allow\"", "asks.files"),
            (
                "\"airgapped\":false",
                "\"airgapped\":false,\"microphone\":\"allow\"",
                "asks.microphone",
            ),
            (
                "\"airgapped\":false",
                "\"airgapped\":false,\"keep_running\":true",
                "asks.keep_running",
            ),
            (
                "\"airgapped\":false",
                "\"airgapped\":false,\"without_asking\":true",
                "asks.without_asking",
            ),
            (
                "\"airgapped\":false",
                "\"airgapped\":false,\"devices\":[\"keys\"]",
                "asks.devices",
            ),
            (
                "\"unlock\":\"touch-id-once\"",
                "\"unlock\":\"own-password\"",
                "asks.unlock",
            ),
            (
                "\"internet\":\"listed\"",
                "\"internet\":\"everything\"",
                "asks.internet",
            ),
            (
                "\"connection\":\"normal\"",
                "\"connection\":\"relay\"",
                "asks.connection",
            ),
            ("\"airgapped\":false", "\"airgapped\":0", "asks.airgapped"),
        ] {
            assert!(text.contains(from), "{from}");
            let r = Card::read(text.replace(from, to).as_bytes(), true).unwrap_err();
            assert_eq!((r.code, r.at.as_str()), (Code::AsksOutside, at));
        }
    }

    #[test]
    fn every_name_in_the_list_is_a_field_and_every_field_is_in_the_list() {
        let asks = serde_json::to_value(Asks {
            websites: vec!["acme.example".into()],
            ..Default::default()
        })
        .unwrap();
        let fields: Vec<&str> = asks
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        let mut listed: Vec<&str> = ASKS.iter().map(|(n, _)| *n).collect();
        listed.sort();
        assert_eq!(fields, listed);
        // The field takes each value that the list names.
        for (name, may) in ASKS {
            for v in *may {
                let value = match *v {
                    "true" => serde_json::Value::Bool(true),
                    "false" => serde_json::Value::Bool(false),
                    s => serde_json::Value::String(s.into()),
                };
                let mut o = serde_json::Map::new();
                o.insert((*name).into(), value);
                assert!(
                    serde_json::from_value::<Asks>(o.into()).is_ok(),
                    "{name} = {v}"
                );
            }
        }
    }

    #[test]
    fn what_it_asks_for_fits_together() {
        let mut c = card();
        c.asks.internet = Internet::Any;
        assert_eq!(
            codes(&c, false),
            [(Code::AsksConflict, "asks.websites".into())]
        );
        let mut c = card();
        c.asks = Asks {
            airgapped: true,
            ..Default::default()
        };
        assert_eq!(
            codes(&c, false),
            [(Code::AsksConflict, "asks.airgapped".into())]
        );
        c.asks.internet = Internet::None;
        assert!(c.check(false).is_empty());
        c.asks.airgapped = false;
        c.asks.connection = Connection::Tor;
        assert_eq!(
            codes(&c, false),
            [(Code::AsksConflict, "asks.connection".into())]
        );
    }

    #[test]
    fn websites_are_sites() {
        for bad in [
            "com",
            "co.uk",
            "xn--acm-dma.example",
            "acme.example:8443",
            "Acme.example",
        ] {
            let mut c = card();
            c.asks.websites = vec![bad.into()];
            assert_eq!(
                codes(&c, false),
                [(Code::Website, "asks.websites[0]".into())],
                "{bad}"
            );
        }
        let mut c = card();
        c.asks.websites = vec!["a.example".into(), "a.example".into()];
        assert_eq!(
            codes(&c, false),
            [(Code::Website, "asks.websites[1]".into())]
        );
        c.asks.websites = (0..33).map(|i| format!("s{i}.example")).collect();
        assert_eq!(
            codes(&c, false),
            [(Code::CardBounds, "asks.websites".into())]
        );
        c = card();
        c.maker = Some(Maker {
            website: "com".into(),
        });
        assert_eq!(codes(&c, false), [(Code::Website, "maker.website".into())]);
    }

    #[test]
    fn words_ids_versions_and_looks_are_held_to_their_rules() {
        let broken = |f: &dyn Fn(&mut Card)| {
            let mut c = card();
            f(&mut c);
            codes(&c, false)
        };
        assert_eq!(
            broken(&|c| c.name = "Vault".into()),
            [(Code::Words, "name".into())]
        );
        assert_eq!(
            broken(&|c| c.name = "A\u{202E}cme".into()),
            [(Code::Words, "name".into())]
        );
        assert_eq!(
            broken(&|c| c.name = "x".repeat(41)),
            [(Code::Words, "name".into())]
        );
        assert_eq!(
            broken(&|c| c.about = Some("Get it at https://acme.example".into())),
            [(Code::Words, "about".into())]
        );
        assert_eq!(
            broken(&|c| c.id = "Acme".into()),
            [(Code::BadId, "id".into())]
        );
        assert_eq!(
            broken(&|c| c.id = "ab".into()),
            [(Code::BadId, "id".into())]
        );
        assert_eq!(
            broken(&|c| c.id = ".acme".into()),
            [(Code::BadId, "id".into())]
        );
        assert_eq!(
            broken(&|c| c.version = "1.2".into()),
            [(Code::BadVersion, "version".into())]
        );
        assert_eq!(
            broken(&|c| c.version = "01.2.0".into()),
            [(Code::BadVersion, "version".into())]
        );
        assert_eq!(
            broken(&|c| c.needs = "0.3.0".into()),
            [(Code::BadVersion, "needs".into())]
        );
        assert_eq!(
            broken(&|c| c.color = Some("red".into())),
            [(Code::Look, "color".into())]
        );
        assert_eq!(
            broken(&|c| c.symbol = Some("key".into())),
            [(Code::Look, "symbol".into())]
        );
        assert_eq!(
            broken(&|c| c.symbol = Some("laptop".into())),
            [(Code::Look, "symbol".into())]
        );
        assert_eq!(
            broken(&|c| c.contract = 2),
            [(Code::Contract, "contract".into())]
        );
        assert_eq!(
            broken(&|c| c.base = "debian-13".into()),
            [(Code::Contract, "base".into())]
        );
        assert_eq!(
            broken(&|c| c.apps.template = "tor-gateway".into()),
            [(Code::Template, "apps.template".into())]
        );
        assert_eq!(
            broken(&|c| c.apps.packages = vec!["firefox=1.0".into()]),
            [(Code::Package, "apps.packages[0]".into())]
        );
        assert_eq!(
            broken(&|c| c.apps.packages = vec!["--allow-untrusted".into()]),
            [(Code::Package, "apps.packages[0]".into())]
        );
        assert_eq!(
            broken(&|c| c.apps.packages = (0..25).map(|i| format!("p{i}")).collect()),
            [(Code::Package, "apps.packages".into())]
        );
        assert_eq!(
            broken(&|c| c.apps.kits = vec!["Dev Kit".into()]),
            [(Code::Kit, "apps.kits[0]".into())]
        );
        assert_eq!(
            broken(&|c| c.start = Some(Start {
                github: Some("owner".into())
            })),
            [(Code::Project, "start.github".into())]
        );
    }

    #[test]
    fn versions_order_as_semver() {
        let v = |s| Version::parse(s).unwrap();
        assert!(v("1.2.0") < v("1.10.0"));
        assert!(v("1.2.0-rc.1") < v("1.2.0"));
        assert!(v("1.2.0-rc.1") < v("1.2.0-rc.2"));
        assert!(v("1.2.0-rc.2") < v("1.2.0-rc.10"));
        assert!(v("1.2.0-alpha") < v("1.2.0-beta"));
        assert!(v("1.2.0-1") < v("1.2.0-alpha"));
        assert!(v("1.2.0-rc") < v("1.2.0-rc.1"));
        assert!(!v("1.2.0-rc.1").is_release());
        for bad in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "1.2.x",
            "v1.2.3",
            "1.2.3+build",
            "1.2.3-",
            "1.2.3-a..b",
            "1.2.3-01",
            "1.2.3 ",
            "9999999.0.0",
        ] {
            assert!(Version::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn questions_are_of_fixed_kinds() {
        let mut c = card();
        c.questions = vec![
            question("server", QuestionKind::Website),
            question("server", QuestionKind::Text),
        ];
        assert_eq!(
            codes(&c, false),
            [(Code::Question, "questions[1].id".into())]
        );
        c.questions = vec![question("Server", QuestionKind::Text)];
        assert_eq!(
            codes(&c, false),
            [(Code::Question, "questions[0].id".into())]
        );
        c.questions = vec![question("plan", QuestionKind::Choice)];
        assert_eq!(
            codes(&c, false),
            [(Code::Question, "questions[0].choices".into())]
        );
        c.questions[0].choices = vec!["Basic".into(), "Pro".into()];
        assert!(c.check(false).is_empty());
        c.questions[0].default = Some("Other".into());
        assert_eq!(
            codes(&c, false),
            [(Code::Question, "questions[0].default".into())]
        );
        c.questions = vec![question("token", QuestionKind::Secret)];
        assert_eq!(
            codes(&c, false),
            [(Code::NeedsMark, "questions[0].kind".into())]
        );
        assert!(c.check(true).is_empty());
        c.questions[0].default = Some("hunter2".into());
        assert_eq!(
            codes(&c, true),
            [(Code::Question, "questions[0].default".into())]
        );
        c.questions = (0..13)
            .map(|i| question(&format!("q{i}"), QuestionKind::Text))
            .collect();
        assert_eq!(codes(&c, false), [(Code::Question, "questions".into())]);
        c.questions = vec![question("a", QuestionKind::Text)];
        c.questions[0].label = "Your Mac\u{2019}s password\u{200B}".into();
        assert_eq!(
            codes(&c, false),
            [(Code::Words, "questions[0].label".into())]
        );
    }

    #[test]
    fn an_answer_is_what_its_question_takes() {
        let text = question("a", QuestionKind::Text);
        assert!(text.takes("12345678") && text.takes("Büro 7"));
        assert!(!text.takes("") && !text.takes("a\nb") && !text.takes(&"x".repeat(257)));
        assert!(!text.takes("a\u{202E}b"));
        let site = question("s", QuestionKind::Website);
        assert!(site.takes("git.acme.example"));
        for bad in [
            "com",
            "co.uk",
            "10.0.0.1",
            "acme.example/x",
            "acme.example; rm -rf /",
            "$(id).example",
        ] {
            assert!(!site.takes(bad), "{bad}");
        }
        let yes = question("y", QuestionKind::YesNo);
        assert!(yes.takes("yes") && yes.takes("no") && !yes.takes("true"));
        let mut pick = question("p", QuestionKind::Choice);
        pick.choices = vec!["Basic".into(), "Pro".into()];
        assert!(pick.takes("Pro") && !pick.takes("pro"));
        let secret = question("t", QuestionKind::Secret);
        assert!(
            secret.takes("correct horse; $(battery)") && !secret.takes("a\nb") && !secret.takes("")
        );
    }

    #[test]
    fn an_address_is_fixed_text_and_website_answers() {
        let a = address("https://app.acme.example/desk").unwrap();
        assert_eq!((a.website, a.answers.len()), (Some("app.acme.example"), 0));
        let a = address("https://{server}/desk/{server}").unwrap();
        assert_eq!((a.website, a.answers), (None, vec!["server", "server"]));
        for bad in [
            "http://acme.example/",
            "https://acme.example:8443/",
            "https://user@acme.example/",
            "https://acme.example/?q=1",
            "https://acme.example/#x",
            "https://x.{server}/",
            "https://{Server}/",
            "https://{server/",
            "https://acme.example/}",
            "https://com/",
            "https://acme.example/a b",
            "file:///etc/passwd",
            "https://acme.example/%2e%2e",
        ] {
            assert!(address(bad).is_none(), "{bad}");
        }
        let fill = |t, v: Option<&str>| Address::filled(t, |_| v.map(str::to_string));
        assert_eq!(
            fill("https://{server}/desk", Some("git.acme.example")).as_deref(),
            Some("https://git.acme.example/desk")
        );
        assert_eq!(fill("https://{server}/desk", Some("evil.example/x")), None);
        assert_eq!(fill("https://{server}/desk", None), None);
    }

    #[test]
    fn what_opens_names_an_app_and_a_site_the_space_reaches() {
        let mut c = card();
        c.questions = vec![
            question("server", QuestionKind::Website),
            question("name", QuestionKind::Text),
        ];
        let open = |address: &str| Open {
            app: "firefox".into(),
            address: Some(address.into()),
            window: Window::App,
        };
        c.open = vec![
            open("https://api.acme.example/desk"),
            open("https://x.api.acme.example/"),
            open("https://{server}/"),
        ];
        assert!(c.check(false).is_empty());
        c.open = vec![open("https://other.example/")];
        assert_eq!(
            codes(&c, false),
            [(Code::AsksConflict, "open[0].address".into())]
        );
        // A name that the start-up script makes the Space's own opens without any internet.
        c.startup = Some(Startup {
            names: vec!["other.example".into()],
        });
        let about_open = |c: &Card| codes(c, false).iter().any(|(_, at)| at.starts_with("open"));
        assert!(!about_open(&c));
        c.startup = None;
        c.open = vec![open("https://{name}/")];
        assert_eq!(codes(&c, false), [(Code::Entry, "open[0].address".into())]);
        c.open = vec![open("https://{missing}/")];
        assert_eq!(codes(&c, false), [(Code::Entry, "open[0].address".into())]);
        c.open = vec![Open {
            app: "firefox --private".into(),
            address: None,
            window: Window::Tabs,
        }];
        assert_eq!(codes(&c, false), [(Code::Entry, "open[0].app".into())]);
        c.open = vec![Open {
            app: "firefox".into(),
            address: None,
            window: Window::App,
        }];
        assert_eq!(codes(&c, false), [(Code::Entry, "open[0].window".into())]);
    }

    #[test]
    fn programs_come_with_a_mark_and_with_the_programs() {
        let mut c = card();
        c.programs = Some(Programs {
            first_start: Some("bin/first-start".into()),
            open: vec![ProgramOpen {
                name: "Acme Terminal".into(),
                run: "bin/acme".into(),
                icon: Some("icon.png".into()),
                terminal: false,
            }],
            ..Default::default()
        });
        assert_eq!(codes(&c, true), [(Code::Programs, "parts".into())]);
        c.parts = vec![Part {
            kind: PartKind::Programs,
            size: 10,
            sha256: "0".repeat(64),
            entries: 3,
            bytes: 100,
        }];
        assert!(c.check(true).is_empty());
        assert_eq!(codes(&c, false), [(Code::NeedsMark, "programs".into())]);
        for bad in [
            "/bin/sh", "../x", "bin/../x", "bin//x", "bin/x y", "bin/x;y", "",
        ] {
            let mut c = c.clone();
            c.programs.as_mut().unwrap().open[0].run = bad.into();
            assert_eq!(
                codes(&c, true),
                [(Code::Programs, "programs.open[0].run".into())],
                "{bad}"
            );
        }
        let mut d = c.clone();
        d.programs.as_mut().unwrap().open[0].name = "Vault".into();
        assert_eq!(
            codes(&d, true),
            [(Code::Words, "programs.open[0].name".into())]
        );
        c.programs = None;
        assert_eq!(codes(&c, true), [(Code::Programs, "programs".into())]);
    }

    #[test]
    fn the_parts_a_card_promises_are_in_order_and_in_bounds() {
        let part = |kind, size| Part {
            kind,
            size,
            sha256: "ab".repeat(32),
            entries: 1,
            bytes: 1,
        };
        let mut c = card();
        c.parts = vec![part(PartKind::Files, 10)];
        assert!(c.check(false).is_empty());
        c.parts = vec![part(PartKind::Files, 10), part(PartKind::Files, 10)];
        assert_eq!(codes(&c, false), [(Code::PartsList, "parts".into())]);
        c.parts = vec![part(PartKind::Files, (8 << 30) + 1)];
        assert_eq!(codes(&c, false), [(Code::TooBig, "parts[0]".into())]);
        c.parts = vec![part(PartKind::Files, 0)];
        assert_eq!(codes(&c, false), [(Code::TooBig, "parts[0]".into())]);
        c.parts = vec![part(PartKind::Files, 10)];
        c.parts[0].sha256 = "AB".repeat(32);
        assert_eq!(
            codes(&c, false),
            [(Code::PartsList, "parts[0].sha256".into())]
        );
        c.parts[0] = part(PartKind::Files, 10);
        c.parts[0].entries = 1_000_000;
        assert_eq!(
            codes(&c, false),
            [(Code::TooMany, "parts[0].entries".into())]
        );
    }

    #[test]
    fn words_in_another_language_follow_the_same_rules() {
        let mut c = card();
        c.questions = vec![question("server", QuestionKind::Website)];
        let mut de = Language {
            name: Some("Acme-Terminal".into()),
            about: Some("Handeln in einem eigenen Space.".into()),
            ..Default::default()
        };
        de.questions.insert(
            "server".into(),
            QuestionWords {
                label: Some("Ihr Server".into()),
                help: None,
            },
        );
        c.lang.insert("de".into(), de.clone());
        assert!(c.check(false).is_empty());
        assert_eq!(
            c.words_for(&["fr", "de-AT"]),
            ("Acme-Terminal", Some("Handeln in einem eigenen Space."))
        );
        assert_eq!(c.words_for(&["fr"]).0, "Acme Terminal");
        de.name = Some("Tresor von SealedOff".into());
        c.lang.insert("de".into(), de.clone());
        assert_eq!(codes(&c, false), [(Code::Language, "lang.de.name".into())]);
        de.name = None;
        de.questions
            .insert("other".into(), QuestionWords::default());
        c.lang.insert("de".into(), de);
        assert_eq!(
            codes(&c, false),
            [(Code::Language, "lang.de.questions".into())]
        );
        c.lang.clear();
        c.lang.insert("Deutsch!".into(), Language::default());
        assert_eq!(codes(&c, false), [(Code::Language, "lang".into())]);
    }

    /// A card names programs that are missing or can't be run. Reading the card alone does not find
    /// that.
    #[test]
    fn a_program_that_is_not_there_or_may_not_run_is_named() {
        let p = Programs {
            check: Some("bin/check".into()),
            open: vec![ProgramOpen {
                name: "Acme".into(),
                run: "bin/acme".into(),
                icon: Some("acme.png".into()),
                terminal: false,
            }],
            ..Default::default()
        };
        let all = [
            ("bin/check", 0o555),
            ("bin/acme", 0o555),
            ("acme.png", 0o444),
        ];
        assert!(p.missing(all.into_iter()).is_empty());
        let not_run = [("bin/check", 0o444), ("bin/acme", 0o555)];
        assert_eq!(
            p.missing(not_run.into_iter()),
            ["programs.check", "programs.open[0].icon"]
        );
    }
}
