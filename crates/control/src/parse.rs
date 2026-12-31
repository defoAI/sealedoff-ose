// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Checks a request against the table, and returns either everything that is wrong with it or a
//! request the app can rely on.
//!
//! An assistant learns from its mistakes only if they are told well. So all of them are told at
//! once, each with its place in the request and, where it can be guessed, what was meant. What
//! passes holds only fields the table names, with values of the right kind. Whether a named Space
//! or app exists is not checked here.
//!
//! How it works:
//! 1. [`changes`] takes a list of changes. [`one`] checks each: its name, every field, what is
//!    missing, and which fields don't go together.
//! 2. [`value`] checks one field's value by its [`Kind`].
//! 3. [`changes`] then checks the list as a whole: its size, changes that must stand alone, and two
//!    changes to the same thing.
//! 4. [`show`] does the same for a request to look at something.
//!
//! Where it fits:
//! - Called by `crates/ask/src/tool/mod.rs` before a request is sent, and by
//!   `crates/host/src/control/serve.rs` when it arrives.
//! - The table is in `table.rs`, the refusals are in `code.rs`. The app checks the rest, such as
//!   whether the Space exists, in its folder `control/acts/`.

use crate::code::{Code, Refusal};
use crate::table::{
    Change, Field, Kind, Show, ALSO_CALLED, CHANGES, MAX_CHANGES, MAX_NAME, MAX_WEBSITES, SHOWS,
    WINDOW_ONLY, WINDOW_VALUES,
};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// The value of a field, in the form its kind asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Given {
    Text(String),
    List(Vec<String>),
    YesNo(bool),
    Answers(BTreeMap<String, String>),
    /// A whole firewall. Only its form as an object was looked at; the app reads the rest.
    Firewall(Value),
}

/// A change that passed the check. It has every field it needs, and no field the table does not
/// name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asked {
    /// The change's row in the table.
    pub change: &'static Change,
    /// The values that were given, by the name of their field.
    given: BTreeMap<&'static str, Given>,
}

impl Asked {
    /// Returns the text given for field `f`; `None` if the field was left out or takes no text.
    pub fn text(&self, f: &str) -> Option<&str> {
        match self.given.get(f) {
            Some(Given::Text(s)) => Some(s),
            _ => None,
        }
    }
    /// Returns the list given for field `f`; `None` if the field was left out or takes no list.
    pub fn list(&self, f: &str) -> Option<&[String]> {
        match self.given.get(f) {
            Some(Given::List(l)) => Some(l),
            _ => None,
        }
    }
    /// Returns the yes or no given for field `f`; `None` if the field was left out or takes
    /// neither.
    pub fn yes(&self, f: &str) -> Option<bool> {
        match self.given.get(f) {
            Some(Given::YesNo(b)) => Some(*b),
            _ => None,
        }
    }
    /// Returns the suggested answers to a Space file's questions, which is empty if none were
    /// given.
    pub fn answers(&self) -> BTreeMap<String, String> {
        match self.given.get("answers") {
            Some(Given::Answers(a)) => a.clone(),
            _ => BTreeMap::new(),
        }
    }
    /// Returns the whole firewall given for field `f`.
    pub fn firewall(&self, f: &str) -> Option<&Value> {
        match self.given.get(f) {
            Some(Given::Firewall(v)) => Some(v),
            _ => None,
        }
    }
    /// Returns whether field `f` was given.
    pub fn has(&self, f: &str) -> bool {
        self.given.contains_key(f)
    }
    /// Returns the names of all fields that were given, in alphabetical order.
    pub fn names(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.given.keys().copied()
    }
}

/// A request to look at something that passed the check. A field is set if its row in the table
/// needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    /// What to show, as the table names it.
    pub what: &'static str,
    /// The Space, by its id or its name.
    pub space: Option<String>,
    /// The website, in the form that [`website`] returns.
    pub website: Option<String>,
    /// The part of a name to look for.
    pub find: Option<String>,
    /// The firewall, by its id.
    pub firewall: Option<String>,
    /// Where a connection is tried to, and its port, as they were written.
    pub to: Option<String>,
    pub port: Option<String>,
}

/// Returns the name in `known` that `said` was probably meant to be, or `None` if none is close.
///
/// Close means that few letters have to be added, removed or replaced: at most a third of the known
/// name's length, and one for a short name. Capitals don't count, and `_` is the same as `-`.
pub fn nearest<'a>(said: &str, known: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let said: Vec<char> = said
        .to_lowercase()
        .replace('_', "-")
        .chars()
        .take(64)
        .collect();
    // Counts the letters that must change to get from `said` to `b` (the Levenshtein distance),
    // with one row of the usual table kept at a time.
    let far = |b: &str| {
        let b: Vec<char> = b.replace('_', "-").chars().collect();
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, x) in said.iter().enumerate() {
            let mut left = i + 1;
            let mut corner = i;
            for (y, cell) in b.iter().zip(row.iter_mut().skip(1)) {
                let here = (corner + usize::from(x != y)).min(left + 1).min(*cell + 1);
                corner = *cell;
                *cell = here;
                left = here;
            }
            if let Some(first) = row.first_mut() {
                *first = i + 1;
            }
        }
        row.last().copied().unwrap_or(usize::MAX)
    };
    known
        .map(|k| (far(k), k))
        .filter(|(d, k)| *d <= (k.len() / 3).max(1))
        .min_by_key(|(d, _)| *d)
        .map(|(_, k)| k)
}

/// The endings of names on the local network. Such a name is not a website, so it is never accepted
/// as one.
const NEAR: &[&str] = &["local", "localhost", "internal", "lan"];

/// Returns the field in `known` that `said` was probably meant to be: by another name for it in
/// [`ALSO_CALLED`], or by a similar spelling.
pub fn field_meant(said: &str, known: &[&'static str]) -> Option<String> {
    let also = ALSO_CALLED
        .iter()
        .find(|(n, f)| said.eq_ignore_ascii_case(n) && known.contains(f))
        .map(|(_, f)| *f);
    also.or_else(|| nearest(said, known.iter().copied()))
        .map(Into::into)
}

/// Returns the website `s` in the form in which it is kept, in small letters and without a dot at
/// the end. `None` if `s` is not a website's name alone: an address, a path, a number, a single
/// word or a name on the local network.
pub fn website(s: &str) -> Option<String> {
    let s = s.trim().trim_end_matches('.').to_ascii_lowercase();
    // Checks one part of the name between two dots, by the rules for names on the internet.
    let label = |l: &str| {
        (1..=63).contains(&l.len())
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !l.starts_with('-')
            && !l.ends_with('-')
    };
    let labels: Vec<&str> = s.split('.').collect();
    let ok = s.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(|l| label(l))
        && labels
            .last()
            .is_some_and(|l| !l.bytes().all(|b| b.is_ascii_digit()) && !NEAR.contains(l));
    ok.then_some(s)
}

/// Returns the website's name inside an address such as `https://example.org/page`, to suggest it.
/// `None` if there is none.
fn website_in(s: &str) -> Option<String> {
    let s = s.trim();
    let s = s.split_once("://").map_or(s, |(_, rest)| rest);
    let s = s.split(['/', '?', '#']).next().unwrap_or_default();
    let s = s.rsplit('@').next().unwrap_or_default();
    let s = s.split(':').next().unwrap_or_default();
    website(s.trim_start_matches("*."))
}

/// Returns the refusal of `said`, which is not a website, with the name that was probably meant.
fn not_a_website(f: &Field, said: Option<&str>) -> Refusal {
    let mut r = Refusal::from(Code::NotAWebsite).field(f.name);
    r.meant = said.and_then(website_in);
    r
}

/// Returns whether `s` could be an id or the name of a package. The rules leave no room for a path
/// or for something a command would take as an option.
fn id(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && !s.starts_with('-')
        && !s.starts_with('.')
        && s.chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_' | '.' | '+' | '~' | ' '))
}

/// Returns `s` without the spaces around it, or `None` if it is then empty, longer than `most`
/// characters or holds a control character.
fn words(s: &str, most: usize) -> Option<String> {
    let s = s.trim();
    let ok = !s.is_empty() && s.chars().count() <= most && !s.chars().any(char::is_control);
    ok.then(|| s.to_string())
}

/// Returns the refusal of a value that field `f` does not take, with the values it does take if
/// they are few.
fn wrong(f: &Field) -> Refusal {
    let r = Refusal::from(Code::WrongValue).field(f.name);
    match f.kind {
        Kind::Choice(all) => r.choose(all.iter().copied()),
        Kind::YesNo => r.choose(["true", "false"]),
        _ => r,
    }
}

/// Checks the value `v` for field `f` and returns it in the form of the field's kind, or the
/// refusal.
fn value(f: &Field, v: &Value) -> Result<Given, Refusal> {
    let no = || wrong(f);
    let said = |most: usize| v.as_str().and_then(|s| words(s, most));
    // Checks a list: each entry with `ok`, which returns its tidy form. An entry given twice is
    // kept once.
    let list = |ok: &dyn Fn(&str) -> Option<String>| -> Result<Given, Refusal> {
        let all = v.as_array().ok_or_else(no)?;
        if all.len() > MAX_WEBSITES {
            return Err(Refusal::from(Code::TooMuch).field(f.name));
        }
        let mut out: Vec<String> = Vec::new();
        for (i, one) in all.iter().enumerate() {
            let one = one.as_str().and_then(ok).ok_or_else(|| {
                let mut r = match f.kind {
                    Kind::Websites => not_a_website(f, one.as_str()),
                    _ => no(),
                };
                r.item = Some(i + 1);
                r
            })?;
            if !out.contains(&one) {
                out.push(one);
            }
        }
        Ok(Given::List(out))
    };
    match f.kind {
        // Whatever is wrong with a name, the code is the same.
        Kind::Name => said(MAX_NAME)
            .map(Given::Text)
            .ok_or_else(|| Refusal::from(Code::NameNotUsable).field(f.name)),
        Kind::Words => said(MAX_NAME).map(Given::Text).ok_or_else(no),
        Kind::Place => said(253).map(Given::Text).ok_or_else(no),
        Kind::Firewall => v
            .as_object()
            .map(|_| Given::Firewall(v.clone()))
            .ok_or_else(no),
        Kind::Website => said(253)
            .map(Given::Text)
            .ok_or_else(|| not_a_website(f, v.as_str())),
        // The user names Spaces as they like, so a Space's id or name is not held to the rules for
        // ids.
        Kind::Space => said(128).map(Given::Text).ok_or_else(no),
        Kind::Id => {
            let s = v.as_str().map(str::trim).filter(|s| id(s));
            s.map(|s| Given::Text(s.into())).ok_or_else(no)
        }
        Kind::Ids => match list(&|s| Some(s.trim().to_string()).filter(|s| id(s)))? {
            Given::List(l) if l.is_empty() => Err(no()),
            l => Ok(l),
        },
        Kind::Websites => list(&website),
        Kind::YesNo => v.as_bool().map(Given::YesNo).ok_or_else(no),
        Kind::Choice(all) => {
            // One of a few fixed values. A wrong one is refused with the closest right one.
            let said = v.as_str().ok_or_else(no)?;
            match all.contains(&said) {
                true => Ok(Given::Text(said.into())),
                false => {
                    let mut r = no();
                    r.meant = nearest(said, all.iter().copied()).map(Into::into);
                    Err(r)
                }
            }
        }
        // The tool has replaced the path before the app sees the request, so here it only matters
        // that something was given.
        Kind::File => v
            .as_str()
            .filter(|s| !s.is_empty())
            .map(|s| Given::Text(s.into()))
            .ok_or_else(no),
        Kind::Answers => {
            let all = v.as_object().filter(|o| o.len() <= 32).ok_or_else(no)?;
            let mut out = BTreeMap::new();
            for (k, v) in all {
                let (k, v) = (words(k, 64), v.as_str().and_then(|v| words(v, 256)));
                out.insert(k.ok_or_else(no)?, v.ok_or_else(no)?);
            }
            Ok(Given::Answers(out))
        }
    }
}

/// Returns the refusal of the change `name` with the place where the user can do it, or `None` if
/// it is not one that is left to the user.
fn window_only(name: &str) -> Option<Refusal> {
    let (_, _, place) = WINDOW_ONLY.iter().find(|(n, _, _)| n.contains(&name))?;
    let mut r = Refusal::from(Code::WindowOnly);
    r.place = Some((*place).into());
    Some(r)
}

/// Checks one change. Returns it if nothing is wrong; otherwise returns `None` and adds every
/// mistake to `bad`.
fn one(o: &Map<String, Value>, bad: &mut Vec<Refusal>) -> Option<Asked> {
    let before = bad.len();
    // The name of the change, which decides about everything else.
    let Some(name) = o.get("change").and_then(Value::as_str) else {
        bad.push(Refusal::from(Code::Missing).field("change"));
        return None;
    };
    let Some(change) = Change::find(name) else {
        bad.push(window_only(name).unwrap_or_else(|| {
            let mut r = Refusal::from(Code::NoSuchChange);
            r.meant = nearest(name, CHANGES.iter().map(|c| c.name)).map(Into::into);
            r.choose(CHANGES.iter().map(|c| c.name))
        }));
        return None;
    };
    // Every field that was given. A value that only the user can set is refused with the place to
    // do it.
    let mut given = BTreeMap::new();
    for (k, v) in o.iter().filter(|(k, _)| *k != "change") {
        match change.field(k) {
            None => {
                let mut r = Refusal::unknown(k);
                r.meant = field_meant(k, &change.fields().map(|f| f.name).collect::<Vec<_>>());
                bad.push(r.choose(change.fields().map(|f| f.name)));
            }
            Some(f) => match value(f, v) {
                Ok(v) => {
                    given.insert(f.name, v);
                }
                Err(mut r) => {
                    let theirs = WINDOW_VALUES
                        .iter()
                        .find(|(n, val, _)| *n == f.name && v.as_str() == Some(*val));
                    if let Some((_, _, how)) = theirs {
                        r = window_only(how).unwrap_or(r).field(f.name);
                    }
                    bad.push(r);
                }
            },
        }
    }
    // Every field that is needed and was left out. One with a wrong value has its refusal already.
    for f in change.needs {
        if !given.contains_key(f.name) && !o.contains_key(f.name) {
            bad.push(Refusal::from(Code::Missing).field(f.name));
        }
    }
    let asked = Asked { change, given };
    // An empty list makes sense only as a Space's whole list. There is nothing in it to add, remove
    // or block.
    for f in change.needs {
        if f.kind == Kind::Websites && asked.list(f.name).is_some_and(<[_]>::is_empty) {
            bad.push(Refusal::from(Code::Missing).field(f.name));
        }
    }
    // A list of websites works only while the internet setting is `listed`. With any other, giving
    // a list is a mistake. A new Space may leave the setting out, because its kind may start with a
    // list.
    if change.settings && asked.has("websites") {
        let net = asked.text("internet");
        let fits = net == Some("listed") || (net.is_none() && change.name == "make-space");
        if !fits {
            bad.push(match net {
                Some(_) => Refusal::from(Code::NotTogether).field("websites"),
                None => Refusal::from(Code::Missing)
                    .field("internet")
                    .choose(["listed"]),
            });
        }
    }
    // A Space that never goes online has no use for settings about the internet, and what may leave
    // it is fixed.
    if asked.yes("airgapped") == Some(true) {
        for f in ["internet", "websites", "connection", "copying_out", "files"] {
            if asked.has(f) {
                bad.push(Refusal::from(Code::NotTogether).field(f));
            }
        }
    }
    // Two fields are allowed here: the Space and this setting.
    if change.name == "set-space" && asked.has("erase_each_time") && asked.given.len() > 2 {
        bad.push(Refusal::from(Code::NotTogether).field("erase_each_time"));
    }
    // A whole firewall leaves nothing for another field to say.
    if asked.has("rules") {
        for f in ["start", "traffic", "allow", "block"] {
            if asked.has(f) {
                bad.push(Refusal::from(Code::NotTogether).field(f));
            }
        }
    }
    // A change that would change nothing was probably meant to hold a field.
    let says_nothing = match change.name {
        "set-space" => asked.given.len() < 2,
        "set-firewall" => asked.given.len() < 2,
        "set-settings" => asked.given.is_empty(),
        _ => false,
    };
    if says_nothing && bad.len() == before {
        let rest = change
            .fields()
            .map(|f| f.name)
            .filter(|n| !matches!(*n, "space" | "firewall"));
        bad.push(Refusal::from(Code::Missing).choose(rest));
    }
    (bad.len() == before).then_some(asked)
}

/// Checks a list of changes, given as `{"changes": […]}`. Returns all of them if the whole list is
/// right, and otherwise every mistake in it.
pub fn changes(v: &Value) -> Result<Vec<Asked>, Vec<Refusal>> {
    let not = |c: Code| vec![Refusal::from(c)];
    let o = v.as_object().ok_or_else(|| not(Code::NotUnderstood))?;
    let all = o
        .get("changes")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty() && o.len() == 1)
        .ok_or_else(|| not(Code::NotUnderstood))?;
    if all.len() > MAX_CHANGES {
        return Err(not(Code::TooMuch));
    }
    // Each change by itself, with its number in the list.
    let (mut out, mut bad) = (Vec::new(), Vec::new());
    for (i, c) in all.iter().enumerate() {
        let mut here = Vec::new();
        match c.as_object() {
            Some(c) => out.extend(one(c, &mut here)),
            None => here.push(Code::NotUnderstood.into()),
        }
        bad.extend(here.into_iter().map(|r| r.at(i + 1)));
    }
    // The limit for websites holds for the whole list, because one question shows them all.
    let websites: usize = out
        .iter()
        .flat_map(|a| ["websites", "allow", "block"].map(|f| a.list(f)))
        .flatten()
        .map(<[_]>::len)
        .sum();
    if websites > MAX_WEBSITES {
        bad.push(Code::TooMuch.into());
    }
    // A change that must be asked about by itself can't be one of several.
    if all.len() > 1 {
        for (i, a) in out.iter().enumerate() {
            if alone(a) {
                bad.push(Refusal::from(Code::Alone).at(i + 1));
            }
        }
    }
    // The question to the user says from what to what a setting changes. A second change to the
    // same Space or template would make that untrue. The template named for a new Space is not
    // changed by it.
    let mut seen = std::collections::BTreeSet::new();
    for (i, a) in out.iter().enumerate() {
        for f in ["space", "template", "firewall"] {
            if a.change.name == "make-space" {
                continue;
            }
            if let Some(id) = a.text(f) {
                if !seen.insert((f, id.to_lowercase())) {
                    bad.push(Refusal::from(Code::Twice).at(i + 1).field(f));
                }
            }
        }
    }
    match bad.is_empty() {
        true => Ok(out),
        false => Err(bad),
    }
}

/// Returns whether the change `a` must be the only one in its list. The table says so for most; a
/// change of `erase_each_time` is one too.
pub fn alone(a: &Asked) -> bool {
    a.change.alone || (a.change.name == "set-space" && a.has("erase_each_time"))
}

/// Checks a request to look at something, such as `{"what": "space", "space": "work"}`. Returns
/// every mistake if there is one.
pub fn show(v: &Value) -> Result<Shown, Vec<Refusal>> {
    let no = |r: Refusal| vec![r];
    let o = v
        .as_object()
        .ok_or_else(|| no(Code::NotUnderstood.into()))?;
    let said = o.get("what").and_then(Value::as_str).ok_or_else(|| {
        no(Refusal::from(Code::Missing)
            .field("what")
            .choose(SHOWS.iter().map(|s| s.what)))
    })?;
    let Some(row): Option<&Show> = SHOWS.iter().find(|s| s.what == said) else {
        let mut r = Refusal::from(Code::NothingToShow).field("what");
        r.meant = nearest(said, SHOWS.iter().map(|s| s.what)).map(Into::into);
        return Err(no(r.choose(SHOWS.iter().map(|s| s.what))));
    };
    let mut bad = Vec::new();
    let mut got: BTreeMap<&str, String> = BTreeMap::new();
    // The fields that this row needs. None may be left out.
    for f in row.needs {
        match o.get(f.name) {
            None => bad.push(Refusal::from(Code::Missing).field(f.name)),
            Some(v) => match value(f, v) {
                Ok(Given::Text(s)) if f.name == "website" => match website(&s) {
                    Some(s) => {
                        got.insert(f.name, s);
                    }
                    None => bad.push(not_a_website(f, Some(&s))),
                },
                Ok(Given::Text(s)) => {
                    got.insert(f.name, s);
                }
                Ok(_) => bad.push(wrong(f)),
                Err(r) => bad.push(r),
            },
        }
    }
    // Fields that this row doesn't have.
    for k in o.keys().filter(|k| *k != "what") {
        if !row.needs.iter().any(|f| f.name == k) {
            bad.push(Refusal::unknown(k).choose(row.needs.iter().map(|f| f.name)));
        }
    }
    match bad.is_empty() {
        true => Ok(Shown {
            what: row.what,
            space: got.remove("space"),
            website: got.remove("website"),
            find: got.remove("find"),
            firewall: got.remove("firewall"),
            to: got.remove("to"),
            port: got.remove("port"),
        }),
        false => Err(bad),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Returns the code, the number of the change and the field of every refusal of `v`.
    fn codes(v: Value) -> Vec<(String, Option<usize>, Option<String>)> {
        changes(&v)
            .err()
            .unwrap_or_default()
            .into_iter()
            .map(|r| (r.code, r.change, r.field))
            .collect()
    }

    /// A right list comes back as it was given, with names and websites in their tidy form. A
    /// Space's name may hold any letters and symbols.
    #[test]
    fn a_good_list_is_held_to_its_rows() {
        let v = json!({"changes": [
            {"change": "make-space", "name": " Bank ", "kind": "money", "websites": ["Bank.Example."]},
            {"change": "set-space", "space": "work", "copying_out": "block"},
            {"change": "open-app", "space": "play", "app": "firefox"},
        ]});
        let all = changes(&v).unwrap();
        assert_eq!(all[0].text("name"), Some("Bank"));
        assert_eq!(all[0].list("websites").unwrap(), ["bank.example"]);
        assert_eq!(all[1].text("copying_out"), Some("block"));
        assert!(!all[1].has("files"));
        let v = json!({"changes": [{"change": "stop-space", "space": "Trips 🌴 (R&D)"}]});
        assert_eq!(
            changes(&v).unwrap()[0].text("space"),
            Some("Trips 🌴 (R&D)")
        );
    }

    /// Mistakes in several changes come back together, each with a suggestion.
    #[test]
    fn every_mistake_is_told_at_once_with_what_was_meant() {
        let v = json!({"changes": [
            {"change": "set-spaces", "space": "work"},
            {"change": "set-space", "space": "work", "copy_out": "ask", "files": "never"},
            {"change": "make-space", "name": "A"},
        ]});
        let bad = changes(&v).unwrap_err();
        let c: Vec<&str> = bad.iter().map(|r| r.code.as_str()).collect();
        assert_eq!(c, ["AS-302", "AS-303", "AS-304", "AS-305"]);
        assert_eq!(bad[0].meant.as_deref(), Some("set-space"));
        assert_eq!(bad[2].choose, ["block", "ask"]);
        assert_eq!(bad[3].field.as_deref(), Some("kind"));
    }

    /// A change that erases something is refused in a list with others, and accepted alone.
    #[test]
    fn what_erases_is_never_one_of_several() {
        let v = json!({"changes": [
            {"change": "set-space", "space": "work", "sound": false},
            {"change": "delete-space", "space": "old"},
        ]});
        assert_eq!(codes(v), [("AS-306".into(), Some(2), None)]);
        let v = json!({"changes": [
            {"change": "set-space", "space": "work", "erase_each_time": true},
            {"change": "check-updates"},
        ]});
        assert_eq!(codes(v), [("AS-306".into(), Some(1), None)]);
        assert!(changes(&json!({"changes": [{"change": "delete-space", "space": "old"}]})).is_ok());
    }

    /// Two changes to the same Space are refused, also when its name is written with other
    /// capitals.
    #[test]
    fn one_thing_is_changed_once_in_a_list() {
        let v = json!({"changes": [
            {"change": "add-websites", "space": "work", "websites": ["a.org"]},
            {"change": "stop-space", "space": "Work"},
        ]});
        assert_eq!(codes(v), [("AS-310".into(), Some(2), Some("space".into()))]);
    }

    /// Each change that only the user can make is refused with the place to make it, and is not in
    /// the table.
    #[test]
    fn what_only_a_person_does_says_where() {
        for (names, _, place) in WINDOW_ONLY {
            for n in *names {
                assert!(Change::find(n).is_none(), "{n}");
                let bad = changes(&json!({"changes": [{"change": n}]})).unwrap_err();
                assert!(bad[0].is(Code::WindowOnly), "{n}");
                assert_eq!(bad[0].place.as_deref(), Some(*place));
            }
        }
        let bad = changes(
            &json!({"changes": [{"change": "set-space", "space": "a", "connection": "vpn"}]}),
        );
        assert!(bad.unwrap_err()[0].is(Code::WindowOnly));
    }

    /// Only a website's bare name is accepted, a list needs `internet` to be `listed`, and the
    /// limit holds for one change and for a whole list.
    #[test]
    fn websites_are_names_and_go_with_a_list() {
        for good in ["example.org", "A.Example.co.uk", "xn--bcher-kva.example"] {
            assert!(website(good).is_some(), "{good}");
        }
        for bad in [
            "https://example.org",
            "example.org/x",
            "example",
            "router.local",
            "10.0.0.1",
            "-a.org",
            "a..org",
            "",
            "*.a.org",
            "a b.org",
            "ex\u{430}mple.org",
        ] {
            assert!(website(bad).is_none(), "{bad}");
        }
        let v = json!({"changes": [{"change": "set-space", "space": "w", "websites": ["a.org"]}]});
        assert_eq!(
            codes(v),
            [("AS-305".into(), Some(1), Some("internet".into()))]
        );
        let many: Vec<String> = (0..21).map(|i| format!("a{i}.org")).collect();
        let v = json!({"changes": [{"change": "add-websites", "space": "w", "websites": many}]});
        assert_eq!(codes(v)[0].0, "AS-307");
        let half: Vec<String> = (0..11).map(|i| format!("a{i}.org")).collect();
        let v = json!({"changes": [
            {"change": "add-websites", "space": "w", "websites": half},
            {"change": "add-websites", "space": "x", "websites": half}]});
        assert_eq!(codes(v)[0].0, "AS-307");
    }

    /// A new Space that is airgapped can't be given an internet setting.
    #[test]
    fn a_space_made_never_to_go_online_takes_no_internet() {
        let v = json!({"changes": [{"change": "make-space", "name": "a", "kind": "other", "airgapped": true, "internet": "any"}]});
        assert_eq!(
            codes(v),
            [("AS-312".into(), Some(1), Some("internet".into()))]
        );
    }

    /// A refusal points to the entry or field that is wrong and suggests the right one. Text that
    /// could not be a field's name is not repeated.
    #[test]
    fn a_mistake_says_which_and_what_was_meant() {
        let one = |v: Value| changes(&json!({ "changes": [v] })).unwrap_err().remove(0);
        let add = |l: Value| one(json!({"change": "add-websites", "space": "w", "websites": l}));
        for (said, meant) in [
            ("https://github.com/foo", Some("github.com")),
            ("github.com:443", Some("github.com")),
            ("*.github.com", Some("github.com")),
            ("192.168.1.1", None),
            ("localhost", None),
        ] {
            let r = add(json!(["a.org", said]));
            assert!(r.is(Code::NotAWebsite) && r.item == Some(2), "{said}");
            assert_eq!(r.meant.as_deref(), meant, "{said}");
        }
        assert!(add(json!([])).is(Code::Missing));
        let set = |k: &str, v: Value| {
            let mut o = json!({"change": "set-space", "space": "w"});
            o[k] = v;
            one(o)
        };
        let r = set("internt", json!("any"));
        assert_eq!(
            (r.field.as_deref(), r.meant.as_deref()),
            (Some("internt"), Some("internet"))
        );
        assert_eq!(
            set("clipboard", json!("block")).meant.as_deref(),
            Some("copying_out")
        );
        assert_eq!(set("<b>é", json!("any")).field, None);
        assert_eq!(set("internet", json!("some")).meant, None);
        for (f, v, _) in WINDOW_VALUES {
            let r = set(f, json!(v));
            assert!(r.is(Code::WindowOnly) && r.place.is_some(), "{f} {v}");
            assert_eq!(r.field.as_deref(), Some(*f));
        }
        let r = one(json!({"change": "make-space", "name": "x".repeat(41), "kind": "work"}));
        assert!(r.is(Code::NameNotUsable));
        let both =
            json!({"change": "set-space", "space": "w", "erase_each_time": true, "sound": false});
        assert!(one(both).is(Code::NotTogether));
        let both =
            json!({"change": "set-space", "space": "w", "internet": "any", "websites": ["a.org"]});
        assert!(one(both).is(Code::NotTogether));
    }

    /// Changes without a single field to change are refused, but not one that takes no fields.
    #[test]
    fn a_change_that_says_nothing_is_refused() {
        for v in [
            json!({"changes": [{"change": "set-space", "space": "w"}]}),
            json!({"changes": [{"change": "set-settings"}]}),
        ] {
            assert_eq!(codes(v)[0].0, "AS-305");
        }
        assert!(changes(&json!({"changes": [{"change": "check-updates"}]})).is_ok());
    }

    /// A request to look at something gets the same checks: the thing, the fields it needs, and no
    /// others.
    #[test]
    fn show_is_held_to_its_rows() {
        assert_eq!(show(&json!({"what": "spaces"})).unwrap().what, "spaces");
        let s = show(&json!({"what": "reach", "space": "w", "website": "A.org"})).unwrap();
        assert_eq!(s.website.as_deref(), Some("a.org"));
        let bad = show(&json!({"what": "snapshot"})).unwrap_err();
        assert!(bad[0].is(Code::NothingToShow));
        assert_eq!(bad[0].meant.as_deref(), Some("snapshots"));
        assert!(show(&json!({"what": "space"})).unwrap_err()[0].is(Code::Missing));
        assert!(show(&json!({"what": "spaces", "id": "w"})).unwrap_err()[0].is(Code::NoSuchField));
    }

    /// Every kind of JSON value is tried in every place. Each gets an answer, and none causes a
    /// panic.
    #[test]
    fn no_shape_of_request_is_a_panic() {
        let atoms = [
            json!(null),
            json!(true),
            json!(-1),
            json!(1e300),
            json!(""),
            json!("é\u{0}\u{202e}"),
            json!([]),
            json!({}),
            json!([[[]]]),
            json!("x".repeat(5000)),
        ];
        let names: Vec<&str> = CHANGES
            .iter()
            .map(|c| c.name)
            .chain(["", "change", "é"])
            .collect();
        let fields: Vec<&str> = CHANGES
            .iter()
            .flat_map(|c| c.fields())
            .map(|f| f.name)
            .chain(["", "é"])
            .collect();
        for a in &atoms {
            let _ = (
                changes(a),
                show(a),
                changes(&json!({"changes": a})),
                changes(&json!({"changes": [a]})),
                show(&json!({"what": a})),
            );
            for n in &names {
                for f in &fields {
                    let mut o = Map::new();
                    o.insert("change".into(), json!(n));
                    o.insert((*f).into(), a.clone());
                    let _ = changes(&json!({"changes": [o]}));
                }
            }
            for s in SHOWS {
                let _ = show(&json!({"what": s.what, "space": a, "website": a, "find": a}));
            }
        }
    }
}
