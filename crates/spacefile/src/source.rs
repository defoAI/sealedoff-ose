// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Turns a maker's folder into a Space file, and marks a Space file.
//!
//! The folder holds `space.toml`, which is the card as a person writes it, and beside it
//! `programs/` and `files/`. A maker should learn about every mistake at once. So nothing here
//! stops at the first broken rule, and each mistake comes with its line and a hint.
//!
//! The same folder gives the same bytes on any computer with the same release of this crate: names
//! are in order, there are no times and no owners, and there are only two kinds of mode. Another
//! release may deflate the files differently, which is just as valid.
//!
//! How it works:
//! 1. [`read`] reads `space.toml` and holds the card to the app's own rules.
//! 2. [`read_folder`] also packs the two folders, and checks the finished card.
//! 3. [`Folder::write`] writes the Space file. [`sign`] marks one that exists.
//!
//! Where it fits:
//! - Used by the maker's tool, `crates/tool`. The engine uses [`spool`] when it saves a Space.

use crate::archive::{self, Hashing, Times};
use crate::card::{
    Card, Part, PartKind, Startup, Wrong, BASE, CONTRACT, FIRST_SEALEDOFF, FIRST_WITH_STARTUP,
    FORMAT, NEWEST,
};
use crate::code::{Code, Refusal, Where};
use crate::container::{self, Session};
use crate::mark::{HandOver, Mark, SecretKey};
use crate::seal::Cost;
use std::fs::File;
use std::io::{self, Seek, SeekFrom, Write};
use std::path::Path;

/// The file with the card, as its maker writes it.
pub const CARD_FILE: &str = "space.toml";
/// The folder of the maker's programs.
pub const PROGRAMS: &str = "programs";
/// The folder with the start-up script, whose file `run` it is.
pub const STARTUP: &str = "startup";
/// The file in it that is run, and the one that lists the names which the script makes the Space's
/// own: one to a line, and a line that begins with `#` is a comment.
pub const STARTUP_RUN: &str = "run";
/// The file with the names: see [`STARTUP_RUN`].
pub const STARTUP_NAMES: &str = "names";
/// The folder of files for the Space's home.
pub const FILES: &str = "files";

/// Returns the name of the folder that a part of this kind is packed from.
pub fn folder_of(kind: PartKind) -> &'static str {
    match kind {
        PartKind::Programs => PROGRAMS,
        PartKind::Startup => STARTUP,
        PartKind::Files => FILES,
    }
}

/// Every kind of part, in the order in which they follow the card.
const KINDS: [PartKind; 3] = [PartKind::Programs, PartKind::Startup, PartKind::Files];

/// Returns the names that the text of [`STARTUP_NAMES`] lists, as they are written.
pub fn names_listed(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(String::from)
        .collect()
}

/// A broken rule in a maker's folder, with where it is and what to do about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// The broken rule.
    pub refusal: Refusal,
    /// The line of [`CARD_FILE`], counted from 1, if it is known.
    pub line: Option<usize>,
    /// What the field takes, or the name that was probably meant, in English.
    pub hint: Option<String>,
}

impl Found {
    /// Makes one with the usual hint for the refusal.
    fn new(refusal: Refusal, line: Option<usize>) -> Found {
        Found {
            hint: hint(&refusal),
            refusal,
            line,
        }
    }
}

/// The most unknown fields that one run goes on after. With so many mistakes, a maker has to fix
/// some of them first.
const MOST_FOUND: usize = 32;

/// Returns the name in `known` that a maker most likely meant by `said`, if one is close.
pub fn nearest<'a>(said: &str, known: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    /// Counts how many letters have to be added, removed or changed to turn `a` into `b`.
    fn distance(a: &str, b: &str) -> usize {
        let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, x) in a.iter().enumerate() {
            let mut last = row[0];
            row[0] = i + 1;
            for (j, y) in b.iter().enumerate() {
                let next = (last + usize::from(x != y))
                    .min(row[j] + 1)
                    .min(row[j + 1] + 1);
                last = row[j + 1];
                row[j + 1] = next;
            }
        }
        row[b.len()]
    }
    let plain = |n: &str| n.replace('-', "_").to_lowercase();
    let said = plain(said);
    known
        .map(|k| (distance(&said, &plain(k)), k))
        .filter(|(d, k)| *d <= 2.max(k.len() / 3))
        .min_by_key(|(d, _)| *d)
        .map(|(_, k)| k)
}

/// Returns what a maker can do about a broken rule, beyond the advice of its code: the values that
/// the field takes, its limits, or the name that was probably meant.
///
/// It names only fields and words of this format, and nothing that the card held.
pub fn hint(r: &Refusal) -> Option<String> {
    hint_for(r, None)
}

/// Returns the hint for a refusal. `wrong` says what is wrong with a field that could not be read.
fn hint_for(r: &Refusal, wrong: Option<&Wrong>) -> Option<String> {
    use crate::card::*;
    // Names as a maker writes them in `space.toml`.
    let toml = |n: &str| n.replace('_', "-");
    let list = |v: &[&str]| v.iter().map(|x| toml(x)).collect::<Vec<_>>().join(", ");
    // The place without the numbers of lists (`questions[1].label` becomes `questions.label`), and
    // the last name in it.
    let place: String = {
        let mut out = String::new();
        let mut skip = false;
        for c in r.at.chars() {
            match c {
                '[' => skip = true,
                ']' => skip = false,
                c if !skip => out.push(c),
                _ => {}
            }
        }
        out
    };
    let last = place.rsplit('.').next().unwrap_or("");
    let words = |most: usize| {
        format!("One line of plain words, at most {most} characters, with no link in it and not one of SealedOff's own names.")
    };
    Some(match (r.code, wrong) {
        (Code::CardField, Some(Wrong::Unknown(known))) => {
            // Leave out the fields that the tool writes by itself when it packs.
            let known: Vec<&str> = known
                .iter()
                .map(String::as_str)
                .filter(|k| !matches!(*k, "contract" | "base" | "needs" | "parts"))
                .collect();
            match nearest(last, known.iter().copied()) {
                Some(k) => format!("There is no `{}` here. Did you mean `{}`? The names here: {}.", toml(last), toml(k), list(&known)),
                None => format!("There is no `{}` here. The names here: {}.", toml(last), list(&known)),
            }
        }
        (Code::CardField, Some(Wrong::Missing)) => format!("`{}` is not there, and is needed.", toml(last)),
        (Code::CardField, Some(Wrong::Value(may))) => {
            let may: Vec<&str> = may.iter().map(String::as_str).collect();
            format!("It takes one of: {}.", list(&may))
        }
        (Code::CardField, _) if matches!(last, "contract" | "base" | "needs" | "parts") => {
            format!("`{last}` is written by the tool when it packs: take it out of {CARD_FILE}.")
        }
        (Code::CardField, _) if last == "format" => "Leave `format` out: the tool writes the one that fits.".into(),
        (Code::CardField, _) => "A value of the wrong kind (text where a list goes, a number where text goes), or a table written twice. `sealedoff schema` and `sealedoff new` show each field's form.".into(),
        (Code::AsksOutside, _) => match ASKS.iter().find(|(n, _)| *n == last) {
            Some((_, [])) => format!("`{}` is a list of websites' names.", toml(last)),
            Some((_, may)) => format!("`{}` takes one of: {}.", toml(last), list(may)),
            None => {
                let names: Vec<&str> = ASKS.iter().map(|(n, _)| *n).collect();
                match nearest(last, names.iter().copied()) {
                    Some(k) => format!("`{}` is not something a Space file can ask for. Did you mean `{}`? What it can ask for: {}.", toml(last), toml(k), list(&names)),
                    None => format!("`{}` is not something a Space file can ask for. What it can ask for: {}.", toml(last), list(&names)),
                }
            }
        },
        (Code::Look, _) if last == "color" => format!("`color` takes one of: {}.", list(COLORS)),
        (Code::Look, _) => format!("`symbol` takes one of: {}.", list(SYMBOLS)),
        (Code::Template, _) => format!("`template` takes one of: {}.", list(TEMPLATES)),
        (Code::Words, _) => words(match last {
            "name" => MAX_NAME,
            "about" => MAX_ABOUT,
            "label" => MAX_LABEL,
            "help" => MAX_HELP,
            "choices" => MAX_CHOICE,
            _ => return None,
        }),
        (Code::BadId, _) => "3 to 64 of a-z, 0-9, dots and hyphens, beginning and ending with a letter or a digit: a name you own written backwards, like com.example.my-space.".into(),
        (Code::BadVersion, _) if last == "version" => "Three numbers with dots between, like 1.2.0 (1.2 is not one); a pre-release adds a hyphen and a name, like 1.2.0-beta.1.".into(),
        (Code::Website, _) => "A website's name alone, in lower case, like app.example.org: no https://, no port, no path, no address made of numbers, and more than an ending (co.uk is not one). A name covers everything under it: example.org covers app.example.org.".into(),
        (Code::CardBounds, _) if last == "websites" => format!("At most {MAX_WEBSITES} websites."),
        (Code::AsksConflict, _) => match place.as_str() {
            "asks.websites" => "Websites are listed only with internet = \"listed\".".into(),
            "asks.airgapped" => "airgapped goes only with internet = \"none\" and connection = \"normal\".".into(),
            "asks.connection" => "A connection other than normal needs internet: not with internet = \"none\".".into(),
            "asks.erase_each_time" => "A Space that erases its files each time it stops keeps none it was given: take the files out, or erase-each-time.".into(),
            "open.address" => "An address that opens must be on a website the Space may reach: add its website to asks.websites, or ask for internet = \"any\". With internet = \"none\" nothing opens at an address.".into(),
            _ => return None,
        },
        (Code::Package, _) => format!("An Alpine package's name alone (a-z, 0-9, + . _ -), without a version, each once, at most {MAX_PACKAGES}."),
        (Code::Kit, _) => format!("A kit's name from SealedOff's list (a-z, 0-9, hyphens), each once, at most {MAX_KITS}."),
        (Code::Question, _) => match last {
            "id" => "A question's id is a-z, 0-9 and hyphens, begins with a letter, is at most 32 long, and is used once.".into(),
            "choices" => format!("kind = \"choice\" has 2 to {MAX_CHOICES} choices; no other kind has any."),
            "default" => "A default is an answer the question would take; a secret has none.".into(),
            "questions" => format!("At most {MAX_QUESTIONS} questions."),
            _ => return None,
        },
        (Code::Entry, _) => match last {
            "app" => "An installed app's id, as its .desktop file is named: firefox, org.keepassxc.KeePassXC.".into(),
            "address" if place == "updates.address" => "A fixed https address, and only in a Space file that is marked.".into(),
            "address" => "https://, then a website's name or one {id} of a question whose kind is website, then a path. No port, no login, no query.".into(),
            "window" => "window = \"app\" needs an address.".into(),
            "open" => format!("At most {MAX_OPEN} things to open."),
            _ => return None,
        },
        (Code::NeedsMark, _) => "It needs a maker's mark: `sealedoff key new -o maker.key` once, then `sealedoff pack <folder> --key-file maker.key`.".into(),
        _ => return None,
    })
}

/// Turns TOML into JSON. TOML's names have hyphens and the card's have underscores, but language
/// tags and the ids of questions are the maker's own names and stay as they are.
fn to_json(v: toml::Value, path: &[&str]) -> Result<serde_json::Value, String> {
    use serde_json::Value as J;
    Ok(match v {
        toml::Value::String(s) => J::String(s),
        toml::Value::Integer(i) => J::Number(i.into()),
        toml::Value::Boolean(b) => J::Bool(b),
        toml::Value::Float(_) | toml::Value::Datetime(_) => return Err(path.join(".")),
        toml::Value::Array(a) => J::Array(
            a.into_iter()
                .map(|x| to_json(x, path))
                .collect::<Result<_, _>>()?,
        ),
        toml::Value::Table(t) => {
            // The keys of `lang` are language tags, and those of `lang.<tag>.questions` are ids.
            let own_names = matches!(path, ["lang"] | ["lang", _, "questions"]);
            let mut o = serde_json::Map::new();
            for (k, x) in t {
                let name = if own_names {
                    k.clone()
                } else {
                    k.replace('-', "_")
                };
                let mut deeper = path.to_vec();
                deeper.push(&name);
                o.insert(name.clone(), to_json(x, &deeper)?);
            }
            J::Object(o)
        }
    })
}

/// Finds the line of `space.toml` on which a place in the card (`asks.websites[0]`,
/// `questions[1].label`) was written, as well as the text allows.
pub fn line_of(toml: &str, at: &str) -> Option<usize> {
    if at.is_empty() {
        return None;
    }
    // Split the place into names; for a list of tables, also which of them is meant.
    let mut want: Vec<(String, Option<usize>)> = Vec::new();
    for part in at.split('.') {
        match part.split_once('[') {
            Some((name, n)) => want.push((name.to_string(), n.trim_end_matches(']').parse().ok())),
            None => want.push((part.to_string(), None)),
        }
    }
    let (key, _) = want.pop()?;
    let same = |a: &str, b: &str| a.replace('-', "_") == b.replace('-', "_");
    let mut section: Vec<(String, Option<usize>)> = Vec::new();
    let mut seen: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut header_line = None;
    for (n, raw) in toml.lines().enumerate() {
        let l = raw.trim();
        if let Some(name) = l.strip_prefix("[[").and_then(|x| x.split("]]").next()) {
            let name = name.trim();
            let count = seen.entry(name.to_string()).or_insert(0);
            section = name.split('.').map(|p| (p.to_string(), None)).collect();
            if let Some(last) = section.last_mut() {
                last.1 = Some(*count);
            }
            *count += 1;
        } else if let Some(name) = l.strip_prefix('[').and_then(|x| x.split(']').next()) {
            section = name
                .trim()
                .split('.')
                .map(|p| (p.to_string(), None))
                .collect();
        } else {
            let here = section.len() == want.len()
                && section
                    .iter()
                    .zip(&want)
                    .all(|(s, w)| same(&s.0, &w.0) && (w.1.is_none() || s.1 == w.1));
            if here && l.split('=').next().is_some_and(|k| same(k.trim(), &key)) {
                return Some(n + 1);
            }
            continue;
        }
        // If the place is a whole table (`questions`, `programs`), its header is the line.
        let whole: Vec<&(String, Option<usize>)> = want.iter().collect();
        if section.len() == whole.len() + 1
            && section.iter().zip(&whole).all(|(s, w)| same(&s.0, &w.0))
            && section.last().is_some_and(|s| same(&s.0, &key))
        {
            header_line.get_or_insert(n + 1);
        }
    }
    header_line
}

/// Reads the text of `space.toml` into a card, without its parts. Returns the card if it can be
/// read, and every mistake that was found.
pub fn read(toml_text: &str) -> (Option<Card>, Vec<Found>) {
    let found = |refusal: Refusal| {
        let line = line_of(toml_text, &refusal.at);
        Found::new(refusal, line)
    };
    let table: toml::Table = match toml_text.parse() {
        Ok(t) => t,
        Err(e) => {
            // The line at which the text is no longer valid TOML.
            let line = e.span().map(|s| {
                toml_text[..s.start.min(toml_text.len())]
                    .lines()
                    .count()
                    .max(1)
            });
            return (
                None,
                vec![Found {
                    refusal: Refusal::new(Code::CardNotRead, Where::Card, ""),
                    line,
                    // The message of the TOML reader names a kind of mistake and never a value.
                    hint: Some(format!(
                        "{CARD_FILE} is not TOML here: {}.",
                        e.message().trim_end_matches('.')
                    )),
                }],
            );
        }
    };
    let mut value = match to_json(toml::Value::Table(table), &[]) {
        Ok(v) => v,
        Err(at) => {
            return (
                None,
                vec![found(Refusal::new(Code::CardField, Where::Card, at))],
            )
        }
    };
    let o = value.as_object_mut().expect("a table");
    // Fill in what a maker does not write: the format, and what the tool itself promises.
    o.entry("format").or_insert(FORMAT.into());
    for (name, ours) in [
        ("contract", serde_json::json!(CONTRACT)),
        ("base", BASE.into()),
        ("needs", FIRST_SEALEDOFF.into()),
    ] {
        if o.contains_key(name) {
            return (
                None,
                vec![found(Refusal::new(Code::CardField, Where::Card, name))],
            );
        }
        o.insert(name.into(), ours);
    }
    // What the card says of the parts and of the start-up script, the tool works out from the folders.
    for name in ["parts", "startup"] {
        if o.contains_key(name) {
            return (
                None,
                vec![found(Refusal::new(Code::CardField, Where::Card, name))],
            );
        }
    }
    o.entry("asks").or_insert_with(|| serde_json::json!({}));
    o.entry("apps")
        .or_insert_with(|| serde_json::json!({ "template": "everyday" }));
    match value.get("format").and_then(|f| f.as_u64()) {
        // Which of the two it is depends on what is in the folder, so either may be written here.
        Some(f) if (FORMAT as u64..=NEWEST as u64).contains(&f) => {}
        Some(f) if f > NEWEST as u64 => {
            return (
                None,
                vec![found(Refusal::new(
                    Code::NewerFormat,
                    Where::Card,
                    "format",
                ))],
            )
        }
        _ => {
            return (
                None,
                vec![found(Refusal::new(Code::CardField, Where::Card, "format"))],
            )
        }
    }
    // Note each mistake, remove the field, and read the card again, so that one run finds all
    // mistakes.
    let mut all: Vec<Found> = Vec::new();
    for r in crate::card::asks_outside_all(&value) {
        if let Some(name) = r.at.strip_prefix("asks.") {
            if let Some(asks) = value.get_mut("asks").and_then(|a| a.as_object_mut()) {
                asks.remove(name);
            }
        }
        all.push(found(r));
    }
    loop {
        match Card::from_value_said(value.clone()) {
            Ok(mut card) => {
                card.format = card.format_needed();
                return (Some(card), all);
            }
            Err((mut r, wrong)) => {
                let mut aside = false;
                if let Wrong::Unknown(known) = &wrong {
                    // serde gives only the name of the field. The table that holds it is found by
                    // the names beside it that serde expected there.
                    if let Some(place) = place_of(&value, &r.at, known, "") {
                        aside = all.len() < MOST_FOUND && set_aside(&mut value, &place);
                        r.at = place;
                    }
                }
                let line = line_of(toml_text, &r.at);
                all.push(Found {
                    hint: hint_for(&r, Some(&wrong)),
                    refusal: r,
                    line,
                });
                if !aside {
                    return (None, all);
                }
            }
        }
    }
}

/// Finds the place of the unknown field `name`: the first table that holds it and otherwise has
/// only names in `known`. The place has the form `maker.name` or `questions[1].colour`.
fn place_of(value: &serde_json::Value, name: &str, known: &[String], at: &str) -> Option<String> {
    let deeper = |k: &str| {
        if at.is_empty() {
            k.to_string()
        } else {
            format!("{at}.{k}")
        }
    };
    match value {
        serde_json::Value::Object(o) => {
            if o.contains_key(name)
                && !known.iter().any(|k| k == name)
                && o.keys().all(|k| k == name || known.contains(k))
            {
                return Some(deeper(name));
            }
            o.iter()
                .find_map(|(k, v)| place_of(v, name, known, &deeper(k)))
        }
        serde_json::Value::Array(a) => a
            .iter()
            .enumerate()
            .find_map(|(i, v)| place_of(v, name, known, &format!("{at}[{i}]"))),
        _ => None,
    }
}

/// Removes the field at `place` (`maker.name`, `questions[1].colour`) from `value`. Returns false
/// when it is not there.
fn set_aside(value: &mut serde_json::Value, place: &str) -> bool {
    let mut here = value;
    let mut parts = place.split('.').peekable();
    while let Some(part) = parts.next() {
        let (name, index) = match part.split_once('[') {
            Some((n, i)) => (n, i.trim_end_matches(']').parse::<usize>().ok()),
            None => (part, None),
        };
        if parts.peek().is_none() && index.is_none() {
            return here
                .as_object_mut()
                .is_some_and(|o| o.remove(name).is_some());
        }
        let Some(next) = here.get_mut(name) else {
            return false;
        };
        here = match index {
            Some(i) => match next.get_mut(i) {
                Some(x) => x,
                None => return false,
            },
            None => next,
        };
    }
    false
}

/// Writes a card as the `space.toml` that a maker would have written for it.
///
/// `sealedoff unpack` puts this beside the parts, so that the folder can be packed again. What the
/// tool writes by itself when it packs (the contract, the base, the oldest SealedOff, the parts) is
/// left out.
pub fn to_toml(card: &Card) -> io::Result<String> {
    /// Turns a JSON value into TOML, with hyphens in the names of fields.
    fn from_json(v: serde_json::Value, path: &[&str]) -> Option<toml::Value> {
        use serde_json::Value as J;
        Some(match v {
            J::Null => return None,
            J::Bool(b) => toml::Value::Boolean(b),
            J::Number(n) => toml::Value::Integer(n.as_i64()?),
            J::String(s) => toml::Value::String(s),
            J::Array(a) if a.is_empty() => return None,
            J::Array(a) => {
                toml::Value::Array(a.into_iter().filter_map(|x| from_json(x, path)).collect())
            }
            J::Object(o) if o.is_empty() => return None,
            J::Object(o) => {
                // Language tags and the ids of questions are the maker's own names, as in
                // `to_json`.
                let own_names = matches!(path, ["lang"] | ["lang", _, "questions"]);
                let mut t = toml::Table::new();
                for (k, x) in o {
                    let mut deeper = path.to_vec();
                    deeper.push(&k);
                    if let Some(x) = from_json(x, &deeper) {
                        let name = if own_names {
                            k.clone()
                        } else {
                            k.replace('_', "-")
                        };
                        t.insert(name, x);
                    }
                }
                toml::Value::Table(t)
            }
        })
    }
    let mut value = serde_json::to_value(card).expect("plain data");
    if let Some(o) = value.as_object_mut() {
        for ours in ["contract", "base", "needs", "startup", "parts"] {
            o.remove(ours);
        }
    }
    let table = match from_json(value, &[]) {
        Some(toml::Value::Table(t)) => t,
        _ => toml::Table::new(),
    };
    let fields = toml::to_string(&table).map_err(io::Error::other)?;
    Ok(format!(
        "# {}: written by `sealedoff unpack` from a packed Space file. Change it, raise the version, pack again.\n{}",
        card.name, fields
    ))
}

/// Makes a temporary file without a name, which is gone when it is closed. A part is stored in one
/// on its way into a Space file.
pub fn spool() -> io::Result<File> {
    let dir = std::env::temp_dir();
    for _ in 0..16 {
        let mut n = [0u8; 8];
        getrandom::fill(&mut n).map_err(|e| io::Error::other(e.to_string()))?;
        let path = dir.join(format!("sealedoff-{}", crate::hex(&n)));
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(f) => {
                std::fs::remove_file(&path)?;
                return Ok(f);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other("no temporary file"))
}

/// A maker's folder that was read and packed, but not written as one file yet.
pub struct Folder {
    /// The card, with its parts.
    pub card: Card,
    /// The bytes of each part, in a temporary file.
    parts: Vec<(PartKind, File)>,
    /// The text of [`CARD_FILE`].
    pub toml: String,
}

/// Adds to `out` everything below `dir` that can't be packed, so that nothing is left out silently:
/// names that are not text, and whatever is not a file, a folder or a link.
fn cannot_travel(dir: &Path, root: &Path, kind: PartKind, out: &mut Vec<Found>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if out.len() >= MOST_FOUND {
            return;
        }
        let rel = p.strip_prefix(root).unwrap_or(&p);
        // The path in a form that can be printed, with control characters as numbers.
        let at: String = rel.to_string_lossy().escape_debug().collect();
        let mut say = |code, hint: &str| {
            out.push(Found {
                refusal: Refusal::new(code, kind.part(), at.clone()),
                line: None,
                hint: Some(hint.into()),
            })
        };
        let name = p.file_name().and_then(|n| n.to_str());
        if !name.is_some_and(|n| !n.chars().any(char::is_control)) {
            say(
                Code::NameNotText,
                "This name is not text, or has a control character such as a tab in it. Rename it.",
            );
            continue;
        }
        let Ok(m) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        let t = m.file_type();
        if t.is_dir() {
            cannot_travel(&p, root, kind, out);
        } else if !t.is_file() && !(t.is_symlink() && kind == PartKind::Files) {
            say(
                Code::NotPlain,
                if t.is_symlink() {
                    "This is a link, and only files/ may have them. Put the file itself here."
                } else {
                    "This is a pipe, a socket or a device, and cannot be packed. Take it out."
                },
            );
        }
    }
}

/// Finds the first thing in a maker's folder that the maker may not read, with the reason, so that
/// it can be reported before anything is packed.
pub fn unreadable(folder: &Path) -> Option<(std::path::PathBuf, std::io::Error)> {
    /// Looks at `p` and at everything below it.
    fn walk(p: &Path) -> Option<(std::path::PathBuf, std::io::Error)> {
        let no = |e| Some((p.to_path_buf(), e));
        let m = match std::fs::symlink_metadata(p) {
            Ok(m) => m,
            Err(e) => return no(e),
        };
        if m.is_file() {
            return File::open(p).err().and_then(no);
        }
        if m.is_dir() {
            return match std::fs::read_dir(p) {
                Err(e) => no(e),
                Ok(d) => d.flatten().find_map(|e| walk(&e.path())),
            };
        }
        None
    }
    [CARD_FILE, PROGRAMS, STARTUP, FILES]
        .iter()
        .map(|n| folder.join(n))
        .filter(|p| p.symlink_metadata().is_ok())
        .find_map(|p| walk(&p))
}

/// What is left out of a folder without a word. In a start-up folder nobody means what the Mac or
/// Python leaves there; everything in `files/` goes into the Space as it is.
fn not_packed(kind: PartKind) -> &'static [&'static str] {
    match kind {
        PartKind::Startup => &[".DS_Store", "__pycache__", ".git"],
        PartKind::Programs | PartKind::Files => &[],
    }
}

/// Packs one of the folders. Returns `None` if it is missing or empty.
fn pack_part(folder: &Path, kind: PartKind) -> Result<Option<(Part, File)>, Refusal> {
    let dir = folder.join(folder_of(kind));
    match std::fs::symlink_metadata(&dir) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => return Err(Refusal::new(Code::NotPlain, kind.part(), "")),
        Err(_) => return Ok(None),
    }
    let ended = |_| Refusal::new(Code::ReaderEnded, kind.part(), "");
    let out = Hashing::new(spool().map_err(ended)?);
    // A maker's files are packed without times and with two kinds of mode only, so the bytes are
    // the same on any computer.
    let (out, packed) = archive::pack_dir(&dir, out, kind, Times::Reproducible, not_packed(kind))?;
    if packed.entries == 0 {
        return Ok(None);
    }
    let (file, size, sha256) = out.finish();
    Ok(Some((
        Part {
            kind,
            size,
            sha256,
            entries: packed.entries,
            bytes: packed.bytes,
        },
        file,
    )))
}

/// Reads a maker's folder and packs what is in it.
///
/// On failure, returns every broken rule, as the app would find it in the finished file. A card
/// that needs a mark is accepted here; [`Folder::needs_mark`] tells whether it does.
pub fn read_folder(folder: &Path) -> Result<Folder, Vec<Found>> {
    let only = |r: Refusal| vec![Found::new(r, None)];
    let toml = std::fs::read_to_string(folder.join(CARD_FILE)).map_err(|_| {
        vec![Found {
            refusal: Refusal::new(Code::CardNotRead, Where::Card, CARD_FILE),
            line: None,
            hint: Some(format!("There is no {CARD_FILE} in this folder, or it is not text. `sealedoff new <folder>` makes a folder to start from, and `sealedoff unpack <file> <folder>` makes one from a packed Space file.")),
        }]
    })?;
    let (card, first) = read(&toml);
    let Some(mut card) = card else {
        return Err(first);
    };
    let mut parts = Vec::new();
    let mut found = first;
    // Pack each folder, unless something in it can't be packed.
    for kind in KINDS {
        let dir = folder.join(folder_of(kind));
        let before = found.len();
        cannot_travel(&dir, &dir, kind, &mut found);
        if found.len() > before {
            continue;
        }
        if let Some((part, file)) = pack_part(folder, kind).map_err(only)? {
            card.parts.push(part);
            parts.push((kind, file));
        }
    }
    // The start-up script: the card gets its names, and the file the format that has such scripts.
    if card.part(PartKind::Startup).is_some() {
        let dir = folder.join(STARTUP);
        let listed = std::fs::read_to_string(dir.join(STARTUP_NAMES)).unwrap_or_default();
        card.startup = Some(Startup {
            names: names_listed(&listed),
        });
        card.needs = FIRST_WITH_STARTUP.into();
        card.format = card.format_needed();
        let run = std::fs::symlink_metadata(dir.join(STARTUP_RUN));
        let can_run = |m: std::fs::Metadata| {
            use std::os::unix::fs::PermissionsExt;
            m.is_file() && m.len() > 0 && m.permissions().mode() & 0o111 != 0
        };
        if !run.is_ok_and(can_run) {
            found.push(Found {
                refusal: Refusal::new(Code::Startup, Where::Startup, STARTUP_RUN),
                line: None,
                hint: Some("startup/ needs a file called run that can be run (chmod +x it). It is what runs each time the Space starts.".into()),
            });
        }
    }
    found.extend(card.check(true).into_iter().map(|refusal| {
        let mut f = Found::new(refusal.clone(), line_of(&toml, &refusal.at));
        // If a text is only too long, the hint gives its length and the limit.
        let long = |text: &str, most: usize| {
            let n = crate::words::seen(text);
            (n > most).then(|| format!("It is {n} characters long; at most {most}."))
        };
        let said = match (refusal.code, refusal.at.as_str()) {
            (Code::Words, "name") => long(&card.name, crate::card::MAX_NAME),
            (Code::Words, "about") => card
                .about
                .as_deref()
                .and_then(|a| long(a, crate::card::MAX_ABOUT)),
            _ => None,
        };
        if said.is_some() {
            f.hint = said;
        }
        f
    }));
    // Every program that the card names must be in the programs folder, and must be executable if
    // it is run.
    if let (Some(p), Some((_, file))) = (
        &card.programs,
        parts.iter().find(|(k, _)| *k == PartKind::Programs),
    ) {
        let part = card.part(PartKind::Programs).expect("pushed above");
        let mut f = file
            .try_clone()
            .map_err(|_| only(Refusal::new(Code::ReaderEnded, Where::Programs, "")))?;
        f.seek(SeekFrom::Start(0))
            .map_err(|_| only(Refusal::new(Code::ReaderEnded, Where::Programs, "")))?;
        let listed = archive::list(&mut f, part).map_err(only)?;
        let files = listed
            .iter()
            .filter(|(what, ..)| *what == 'f')
            .map(|(_, mode, _, path)| (path.as_str(), *mode));
        for at in p.missing(files) {
            found.push(Found {
                line: line_of(&toml, &at),
                refusal: Refusal::new(Code::Programs, Where::Card, at),
                hint: Some("It names a file that is not among programs/, or one that is run and may not be (chmod +x it).".into()),
            });
        }
    }
    if !found.is_empty() {
        return Err(found);
    }
    Ok(Folder { card, parts, toml })
}

impl Folder {
    /// Returns whether the app will only add this Space file once it is marked.
    pub fn needs_mark(&self) -> bool {
        !self.card.check(false).is_empty()
    }

    /// Writes the Space file. It is marked if `key` is given, and locked if a password is given.
    pub fn write<W: Write>(
        mut self,
        out: W,
        key: Option<&SecretKey>,
        password: Option<(&str, Cost)>,
    ) -> io::Result<W> {
        let mark = key.map(|k| k.mark(&self.card.to_bytes(), self.card.format));
        let mut files: Vec<(PartKind, Option<File>)> =
            self.parts.drain(..).map(|(k, f)| (k, Some(f))).collect();
        container::write(
            out,
            &self.card,
            mark.as_ref(),
            |kind| {
                let mut f = files
                    .iter_mut()
                    .find(|(k, _)| *k == kind)
                    .and_then(|(_, f)| f.take())
                    .ok_or_else(|| io::Error::other("a part is missing"))?;
                f.seek(SeekFrom::Start(0))?;
                Ok(Box::new(f))
            },
            password,
        )
    }
}

/// The reason why a Space file was not marked.
#[derive(Debug)]
pub enum NotSigned {
    /// The file breaks a rule or could not be read.
    Refused(Refusal),
    /// The marked file could not be written.
    Write(io::Error),
}

impl std::fmt::Display for NotSigned {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NotSigned::Refused(r) => r.fmt(f),
            NotSigned::Write(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for NotSigned {}

impl From<Refusal> for NotSigned {
    fn from(r: Refusal) -> Self {
        NotSigned::Refused(r)
    }
}

/// Marks a Space file with `key` and writes the result to `out`. Returns `out`, and the bytes of
/// the card that were signed.
///
/// `hand_overs` come with the mark, oldest first. A mark that the file already has is replaced. A
/// locked file stays locked at the same cost, and a password for a file that had none locks it.
pub fn sign<W: Write>(
    file: &mut File,
    password: Option<&str>,
    key: &SecretKey,
    hand_overs: Vec<HandOver>,
    out: W,
) -> Result<(W, Vec<u8>), NotSigned> {
    let ended = |_| Refusal::file(Code::ReaderEnded);
    file.seek(SeekFrom::Start(0)).map_err(ended)?;
    let session = Session::begin_to_sign(file, password)?;
    let opened = session.check(file)?;
    let mut mark: Mark = key.mark(&opened.card_bytes, opened.card.format);
    mark.hand_overs = hand_overs;
    mark.check(&opened.card_bytes, opened.card.format, &opened.card.id)?;
    let out = container::write(
        out,
        &opened.card,
        Some(&mark),
        |kind| session.part(file.try_clone()?, &opened.card, kind),
        password.map(|p| (p, opened.locked.unwrap_or(Cost::Standard))),
    )
    .map_err(NotSigned::Write)?;
    Ok((out, opened.card_bytes))
}

/// The line about the Space in a new folder's card, until its maker writes one.
pub const STARTER_ABOUT: &str = "What this Space is for, in one line.";

/// Returns the `space.toml` that `sealedoff new` writes: a card to fill in, which shows everything
/// a maker may ask for once.
pub fn starter(id: &str, name: &str) -> String {
    format!(
        r#"# {name}: a Space file's card. `sealedoff check <this folder>` holds it to every rule of the format
# and prints what a person will read; `sealedoff guide` explains all of it.
format  = 1
id      = "{id}"   # yours for good: a newer Space file with this id and your key can update the Space
version = "0.1.0"
name    = "{name}"
about   = "{STARTER_ABOUT}"
color   = "teal"        # blue, teal, magenta, amber, green, violet, graphite
symbol  = "spark"       # briefcase, house, bank, code, flask, spark, heart, school, cart, people, travel, globe, games, leaf, book, camera

[apps]
template = "browser"    # everyday, browser, developer, empty, passwords
packages = []           # Alpine packages, by name
kits     = []           # from SealedOff's list, such as "dev"

# An app the Space has, opened at an address:
# [[open]]
# app     = "firefox"
# address = "https://app.example.org/"
# window  = "app"       # a window of its own: no tabs, no address bar (left out: tabs)

[asks]                  # requests: the person reads them on the Add sheet before anything is added
internet    = "any"     # any, listed (with websites), none
# websites  = ["app.example.org"]
connection  = "normal"  # normal, tor, pihole, vpn
copying-out = "ask"     # ask, block
files       = "ask"     # ask, block
# airgapped       = true                   # no network device at all (only with internet = "none")
# erase-each-time = true                   # its files are erased each time it stops (it can then carry none)
# unlock          = "touch-id-every-time"  # touch-id-once, touch-id-every-time

# Asked on the Add sheet, before the Space is made:
# [[questions]]
# id       = "server"
# kind     = "website"  # text, choice, yes-no, website, secret
# label    = "Your server"
# help     = "For example desk.example.org"
# default  = "desk.example.org"
# optional = true       # may be left without an answer
# choices  = ["One", "Two"]                # with kind = "choice"

# A script that runs as the Space's administrator each time it starts goes into a folder startup/ beside
# this file, as startup/run. `sealedoff guide` has an example. SealedOff asks the person before it runs.

# Who the sheet says it is from (SealedOff has not checked):
# [maker]
# website = "example.org"
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::{Internet, QuestionKind, Window};
    use std::io::Cursor;

    /// A maker's `space.toml` that keeps every rule.
    const TOML: &str = r#"
format  = 1
id      = "example.acme.terminal"
version = "1.2.0"
name    = "Acme Terminal"
about   = "Trade from a Space of its own."
color   = "teal"
symbol  = "bank"

[maker]
website = "acme.example"

[apps]
template = "everyday"
packages = ["python3", "py3-requests"]

[[open]]
app     = "firefox"
address = "https://{server}/desk"
window  = "app"

[programs]
first-start = "bin/first-start"
check       = "bin/self-test"

[[programs.open]]
name     = "Acme Terminal"
run      = "bin/acme-terminal"
icon     = "icon.png"

[asks]
internet    = "listed"
websites    = ["api.acme.example"]
copying-out = "ask"

[[questions]]
id    = "account"
kind  = "text"
label = "Your Acme account number"
help  = "Eight digits, on your statement."

[[questions]]
id       = "server"
kind     = "website"
label    = "Your company's server, if it has one"
optional = true

[lang.de]
about = "Handeln in einem eigenen Space."

[lang.de.questions.account]
label = "Ihre Acme-Kontonummer"
"#;

    fn folder(toml: &str) -> tempfile::TempDir {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(CARD_FILE), toml).unwrap();
        std::fs::create_dir_all(d.path().join("programs/bin")).unwrap();
        for f in ["first-start", "self-test", "acme-terminal"] {
            let p = d.path().join("programs/bin").join(f);
            std::fs::write(&p, b"#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(d.path().join("programs/icon.png"), b"png").unwrap();
        d
    }

    #[test]
    fn a_folder_reads_as_the_card_a_maker_wrote() {
        let (card, found) = read(TOML);
        assert!(found.is_empty(), "{found:?}");
        let c = card.unwrap();
        assert_eq!(
            (c.format, c.contract, c.base.as_str(), c.needs.as_str()),
            (1, 1, BASE, FIRST_SEALEDOFF)
        );
        assert_eq!(c.apps.packages, ["python3", "py3-requests"]);
        assert_eq!(
            (c.asks.internet, c.open[0].window),
            (Internet::Listed, Window::App)
        );
        assert_eq!(c.questions[1].kind, QuestionKind::Website);
        assert!(c.questions[1].optional);
        assert_eq!(
            c.programs.as_ref().unwrap().first_start.as_deref(),
            Some("bin/first-start")
        );
        assert_eq!(
            c.lang["de"].questions["account"].label.as_deref(),
            Some("Ihre Acme-Kontonummer")
        );
    }

    #[test]
    fn a_broken_rule_is_found_with_its_line() {
        let at = |toml: &str| -> Vec<(Code, String, Option<usize>)> {
            let d = folder(toml);
            read_folder(d.path())
                .err()
                .unwrap_or_default()
                .into_iter()
                .map(|f| (f.refusal.code, f.refusal.at, f.line))
                .collect()
        };
        let line = |needle: &str| TOML.lines().position(|l| l.contains(needle)).map(|n| n + 1);
        assert!(at(TOML).is_empty());
        assert_eq!(
            at(&TOML.replace("copying-out = \"ask\"", "copying-out = \"allow\"")),
            [(
                Code::AsksOutside,
                "asks.copying_out".into(),
                line("copying-out")
            )]
        );
        assert_eq!(
            at(&TOML.replace("copying-out = \"ask\"", "microphone = \"allow\"")),
            [(
                Code::AsksOutside,
                "asks.microphone".into(),
                line("copying-out")
            )]
        );
        assert_eq!(
            at(&TOML.replace("api.acme.example", "co.uk")),
            [(Code::Website, "asks.websites[0]".into(), line("websites "))]
        );
        assert_eq!(
            at(&TOML.replace("Your company's server, if it has one", "Your Mac\u{202E}")),
            [(
                Code::Words,
                "questions[1].label".into(),
                line("Your company's")
            )]
        );
        assert_eq!(
            at(&TOML.replace("name    = \"Acme Terminal\"", "name    = \"Vault\"")),
            [(Code::Words, "name".into(), Some(5))]
        );
        assert_eq!(
            at(&TOML.replace("bin/self-test", "bin/missing")),
            [(Code::Programs, "programs.check".into(), line("check  "))]
        );
        assert_eq!(
            at(&TOML.replace("format  = 1", "format  = 3"))[0].0,
            Code::NewerFormat
        );
        assert_eq!(
            at(&TOML.replace("format  = 1", "contract = 7"))[0].0,
            Code::CardField
        );
        assert_eq!(
            at(&TOML.replace("[maker]", "[maker"))[0],
            (Code::CardNotRead, String::new(), line("[maker]"))
        );
        assert_eq!(
            at(&TOML.replace("optional = true", "optional = 1.5"))[0].0,
            Code::CardField
        );
        assert_eq!(
            at(&TOML.replace("[asks]", "[asks]\nextra-thing = true"))[0].0,
            Code::AsksOutside
        );
    }

    #[test]
    fn a_program_that_is_run_must_be_able_to_run() {
        use std::os::unix::fs::PermissionsExt;
        let d = folder(TOML);
        std::fs::set_permissions(
            d.path().join("programs/bin/self-test"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        let found = read_folder(d.path()).err().unwrap();
        assert_eq!(
            (found[0].refusal.code, found[0].refusal.at.as_str()),
            (Code::Programs, "programs.check")
        );
    }

    #[test]
    fn the_same_folder_packs_to_the_same_bytes_and_the_app_reads_them() {
        let key = SecretKey::from_seed(&[4; 32]);
        let pack = || {
            let d = folder(TOML);
            std::fs::create_dir(d.path().join("files")).unwrap();
            std::fs::write(d.path().join("files/welcome.txt"), b"hello").unwrap();
            let p = read_folder(d.path()).unwrap();
            assert!(p.needs_mark());
            p.write(Vec::new(), Some(&key), None).unwrap()
        };
        let (a, b) = (pack(), pack());
        assert_eq!(a, b);
        let o = container::open(&mut Cursor::new(&a), None).unwrap();
        assert_eq!(o.mark.unwrap().key, key.public());
        assert_eq!(
            o.card.parts.iter().map(|p| p.kind).collect::<Vec<_>>(),
            [PartKind::Programs, PartKind::Files]
        );
        // The hash of a known folder: a change in how a Space file is written shows here first.
        assert_eq!(
            crate::hex(&<sha2::Sha256 as sha2::Digest>::digest(&a)),
            include_str!("../tests/kat/packed.sha256").trim()
        );
    }

    #[test]
    fn a_space_file_is_marked_after_it_is_packed_and_marked_again() {
        let d = folder(TOML);
        let unmarked = read_folder(d.path())
            .unwrap()
            .write(Vec::new(), None, None)
            .unwrap();
        // The app refuses programs in a file that is not signed yet.
        assert_eq!(
            container::open(&mut Cursor::new(&unmarked), None)
                .unwrap_err()
                .code,
            Code::NeedsMark
        );
        let path = d.path().join("out.sealedoff");
        std::fs::write(&path, &unmarked).unwrap();
        let (old, new) = (
            SecretKey::from_seed(&[5; 32]),
            SecretKey::from_seed(&[6; 32]),
        );
        let (signed, card) = sign(
            &mut File::open(&path).unwrap(),
            None,
            &old,
            vec![],
            Vec::new(),
        )
        .unwrap();
        let o = container::open(&mut Cursor::new(&signed), None).unwrap();
        assert_eq!(o.mark.as_ref().unwrap().key, old.public());
        assert_eq!(o.card_bytes, card);
        // The file is signed again by a new key to which the old one handed over. The card and the
        // parts stay the same.
        std::fs::write(&path, &signed).unwrap();
        let hand = old.hand_over(&o.card.id, &new.public());
        let (again, _) = sign(
            &mut File::open(&path).unwrap(),
            None,
            &new,
            vec![hand],
            Vec::new(),
        )
        .unwrap();
        let o2 = container::open(&mut Cursor::new(&again), None).unwrap();
        let m = o2.mark.unwrap();
        assert!(m.key == new.public() && m.follows(&old.public()));
        assert_eq!(
            (o2.card, o2.size),
            (o.card, o.size + (again.len() - signed.len()) as u64)
        );
        // A hand-over that the old key did not make is never written.
        let forged = new.hand_over("example.acme.terminal", &new.public());
        let r = sign(
            &mut File::open(&path).unwrap(),
            None,
            &new,
            vec![HandOver {
                key: old.public(),
                signature: forged.signature,
            }],
            Vec::new(),
        );
        assert!(matches!(r, Err(NotSigned::Refused(r)) if r.code == Code::HandOver));
    }

    #[test]
    fn a_locked_space_file_is_signed_under_its_password_and_stays_as_strong() {
        let password = "five familiar words for this";
        for cost in [Cost::Standard, Cost::Strong] {
            let d = folder(TOML);
            let locked = read_folder(d.path())
                .unwrap()
                .write(Vec::new(), None, Some((password, cost)))
                .unwrap();
            let path = d.path().join("out.sealedoff");
            std::fs::write(&path, &locked).unwrap();
            let key = SecretKey::from_seed(&[5; 32]);
            let (signed, _) = sign(
                &mut File::open(&path).unwrap(),
                Some(password),
                &key,
                vec![],
                Vec::new(),
            )
            .unwrap();
            let o = container::open(&mut Cursor::new(&signed), Some(password)).unwrap();
            assert!(o.mark.is_some());
            assert_eq!(o.locked, Some(cost));
        }
    }

    #[test]
    fn the_starter_is_a_card_the_app_adds() {
        let (card, found) = read(&starter("example.you.space", "My Space"));
        assert!(found.is_empty(), "{found:?}");
        assert!(card.unwrap().check(false).is_empty());
    }
}
