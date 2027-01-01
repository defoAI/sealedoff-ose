// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes the sentences the user reads when an assistant asks for something.
//!
//! They are SealedOff's own sentences about what would happen, made from the current state of the
//! Space. The only text from the assistant in them is names and websites, and there is none from
//! inside a Space. `plan` tells the assistant the same sentences, in English.
//!
//! How it works:
//! - A sentence is first a [`Line`]: a key of the strings table and the values for its gaps. Two
//!   lines can be compared, which is how a change is checked against what the user agreed to.
//! - [`body`] puts lines into the user's language, and [`ask`] shows them in a window the Mac
//!   draws.
//!
//! Where it fits:
//! - Called by `acts/` for a change, and by `mod.rs` for a Space an assistant made and for the
//!   notification that one was let in.
//! - The question's window is in `crates/platform-macos`. The strings are in `words/lang`.

use sealedoff_desktop_macos::Strings;
use sealedoff_engine::assistants::{self as told, Differs, Ends, Said};
use sealedoff_engine::SpaceManager;
use sealedoff_platform_macos::question::{self, Answer};
use std::time::Duration;

/// How long a question stays on the screen.
pub(super) const WAIT: Duration = Duration::from_secs(120);

/// A value that fills a gap in a line: text used as it is, the key of a translated word, a list, a
/// size in bytes or a count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Val {
    Is(String),
    Word(String),
    List(Vec<String>),
    Size(u64),
    Count(u64),
}

/// One sentence that is not yet in any language: its key in the strings table, and the values for
/// its gaps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Line {
    key: &'static str,
    with: Vec<(&'static str, Val)>,
}

/// Returns the line with this key, its gaps still empty.
pub(super) fn line(key: &'static str) -> Line {
    Line {
        key,
        with: Vec::new(),
    }
}

impl Line {
    /// Fills the gap `name` with `v`.
    pub(super) fn with(mut self, name: &'static str, v: Val) -> Self {
        self.with.push((name, v));
        self
    }
    /// Fills the gap `name` with text used as it is.
    pub(super) fn is(self, name: &'static str, v: impl Into<String>) -> Self {
        self.with(name, Val::Is(v.into()))
    }
    /// Returns whether the line tells of a loss beyond the Space's current files, such as its
    /// snapshots.
    pub(super) fn is_a_loss(&self) -> bool {
        matches!(self.key, "ask.fact.snapshots" | "ask.fact.last")
    }
    /// Returns the sentence in the language of `t`, with its gaps filled.
    pub(super) fn say(&self, t: &Strings) -> String {
        let with: Vec<(&str, String)> = self
            .with
            .iter()
            .map(|(n, v)| {
                let v = match v {
                    Val::Is(s) => s.clone(),
                    Val::Word(k) => t.t(k, &[]),
                    Val::List(l) => t.list(&l.iter().map(String::as_str).collect::<Vec<_>>()),
                    Val::Size(b) => t.size(*b),
                    Val::Count(n) => t.number(*n),
                };
                (*n, v)
            })
            .collect();
        let vars: Vec<(&str, &str)> = with.iter().map(|(n, v)| (*n, v.as_str())).collect();
        t.t(self.key, &vars)
    }
}

/// Returns the English strings, which is what an assistant reads.
pub(crate) fn english() -> Strings {
    Strings::of("en", None)
}

/// Returns the name of a setting, as a translated word.
fn field(name: &str) -> Val {
    Val::Word(format!("ask.field.{name}"))
}

/// Returns a setting's value as the user reads it: a name as it is, anything else as a translated
/// word.
fn value(field: &str, v: &str) -> Val {
    match field {
        "name" => Val::Is(v.into()),
        "color" => Val::Word(format!("color.{v}")),
        "symbol" => Val::Word(format!("symbol.{v}")),
        "websites" => Val::Is(v.into()),
        // A connection of `none` and no internet read the same to the user.
        _ => Val::Word(format!("ask.value.{v}")),
    }
}

/// Returns the lines that say what a change of settings does to the Space called `name`.
pub(super) fn differs(name: &str, all: &[Differs]) -> Vec<Line> {
    let mut out = Vec::new();
    for d in all {
        if d.field == "websites" {
            // Where the assistant may not see the list, it must not learn which names are new. The
            // line then gives the whole new list.
            if d.from.is_empty() && d.to.is_empty() {
                out.push(sites("ask.sites.whole", name, &d.added));
                continue;
            }
            if !d.added.is_empty() {
                out.push(sites("ask.sites.add", name, &d.added));
            }
            if !d.removed.is_empty() {
                out.push(sites("ask.sites.remove", name, &d.removed));
            }
            continue;
        }
        out.push(
            line("ask.set")
                .is("name", name)
                .with("what", field(d.field))
                .with("from", value(d.field, &d.from))
                .with("to", value(d.field, &d.to)),
        );
    }
    // Any permission the change takes away, such as *Keep running* or an *always allow*, comes
    // after what it changes, each once.
    let mut ends: Vec<Ends> = Vec::new();
    for e in all.iter().flat_map(|d| &d.ends) {
        if !ends.contains(e) {
            ends.push(*e);
        }
    }
    out.extend(ends.into_iter().map(|e| ended(e, name)));
    out
}

/// Returns the line for a permission that a change takes away from the Space called `name`.
pub(super) fn ended(e: Ends, name: &str) -> Line {
    line(match e {
        Ends::KeepRunning => "ask.ends.running",
        Ends::AlwaysCopy => "ask.ends.copying",
        Ends::AlwaysFiles => "ask.ends.files",
        Ends::Device => "ask.ends.device",
    })
    .is("name", name)
}

/// Returns a template under the name the user knows it by.
pub(super) fn template_shown(m: &SpaceManager, t: &str) -> Val {
    match m.templates().into_iter().find(|x| x.id == t) {
        Some(x) if !x.stock => Val::Is(x.name.unwrap_or_default()),
        _ => Val::Word(format!("template.{t}")),
    }
}

/// Returns the line that says what kind of Space `r` is, which never changes.
pub(super) fn kind_of(r: &sealedoff_engine::SpaceRecord) -> Line {
    line("ask.is").with("what", field("kind")).with(
        "to",
        Val::Word(format!("kind.{}", crate::spaces::kind_key(r.kind))),
    )
}

/// Returns the same line for one of several Spaces: its name, and its kind.
pub(super) fn kind_in(r: &sealedoff_engine::SpaceRecord) -> Line {
    line("ask.is").is("what", &r.name).with(
        "to",
        Val::Word(format!("kind.{}", crate::spaces::kind_key(r.kind))),
    )
}

/// Returns the line `key` about the websites `names` of the Space called `name`.
pub(super) fn sites(key: &'static str, name: &str, names: &[String]) -> Line {
    line(key)
        .is("name", name)
        .with("sites", Val::List(names.to_vec()))
}

/// Returns a line that says how the Space goes online, for a change that lets it reach more and
/// doesn't itself say so.
pub(super) fn goes(m: &SpaceManager, id: &str, all: &[Differs]) -> Option<Line> {
    let said = |f: &str| all.iter().any(|d| d.field == f);
    let r = m.space(id)?;
    let looser = all
        .iter()
        .any(|d| (d.field == "internet" && d.to != "none") || d.field == "websites");
    (looser && !said("connection") && !r.airgapped()).then(|| {
        line("ask.stays")
            .is("name", &r.name)
            .with("what", field("connection"))
            .with(
                "to",
                value("connection", told::connection_word(&r.internet)),
            )
    })
}

/// How many websites the first look at a Space names. The question has to fit on the screen however
/// long the list is.
const NAMED: usize = 12;

/// Returns a website's name, cut at the front when it is long: the end is the part that says who it
/// belongs to.
fn cut(name: &str) -> String {
    let n = name.chars().count();
    if n <= 60 {
        return name.into();
    }
    format!("…{}", name.chars().skip(n - 59).collect::<String>())
}

/// Returns what Space `id` is, for the user's first look: its name, and then one line for each
/// thing.
pub(super) fn what_it_is(m: &SpaceManager, id: &str) -> Option<(String, Vec<Line>)> {
    let r = m.space(id)?;
    let s = r.settings();
    let is = |f: &str, v: &str| {
        line("ask.is")
            .with("what", field(f))
            .with("to", value(f, v))
    };
    let yes = |b: bool| if b { "yes" } else { "no" };
    let mut out = vec![
        line("ask.is").with("what", field("kind")).with(
            "to",
            Val::Word(format!("kind.{}", crate::spaces::kind_key(r.kind))),
        ),
        is("internet", told::network_word(s.network)),
    ];
    // The websites, if the Space may reach only those on its list.
    if s.network == sealedoff_policy::Network::Allowlist && !r.allowlist.is_empty() {
        out.push(line("ask.is").with("what", field("websites")).with(
            "to",
            Val::List(r.allowlist.iter().take(NAMED).map(|n| cut(n)).collect()),
        ));
        if r.allowlist.len() > NAMED {
            out.push(line("ask.is.more").with("n", Val::Count((r.allowlist.len() - NAMED) as u64)));
        }
    }
    if s.network != sealedoff_policy::Network::None {
        out.push(is("connection", told::connection_word(&r.internet)));
    }
    out.push(is("copying_out", told::verdict_word(s.paste_out)));
    out.push(is("files", told::verdict_word(s.files)));
    if sealedoff_engine::microphone::may_listen(r)
        == Some(sealedoff_engine::microphone::Microphone::Ask)
    {
        out.push(is("microphone", "ask"));
    }
    for (f, on) in [
        ("security_keys", r.protection.devices.keys),
        ("drives", r.protection.devices.drives),
        ("keep_running", r.keep_running),
    ] {
        if on {
            out.push(is(f, "yes"));
        }
    }
    out.push(is("erase_each_time", yes(r.disposable)));
    Some((r.name.clone(), out))
}

/// Returns the title and body of the question shown before a Space that an assistant made starts
/// for the first time.
pub(super) fn made(t: &Strings, m: &SpaceManager, id: &str) -> Option<(String, String)> {
    let (name, lines) = what_it_is(m, id)?;
    Some((
        t.t("ask.made.title", &[("name", &name)]),
        body(t, std::iter::once(&line("ask.made.body")).chain(&lines)),
    ))
}

/// Returns the lines as one text in the language of `t`, a line each.
pub(super) fn body<'a>(t: &Strings, lines: impl Iterator<Item = &'a Line>) -> String {
    lines.map(|l| l.say(t)).collect::<Vec<_>>().join("\n")
}

/// Asks a question without Touch ID after it, for something the user does in SealedOff themselves.
pub(super) fn shown(title: &str, body: &str, yes: &str, no: &str) -> Said {
    match ask(title, body, yes, no, question::ends()) {
        Answer::Yes => Said::Yes,
        Answer::No => Said::No,
        Answer::Covered | Answer::None | Answer::Busy | Answer::TooMuch => Said::Nothing,
    }
}

/// Asks a question and waits for the answer.
///
/// `ends` is the value of [`question::ends`] from before the caller last checked that the asker is
/// still connected, so that a question can't appear after it was called off.
pub(super) fn ask(title: &str, body: &str, yes: &str, no: &str, ends: u32) -> Answer {
    if let Some(a) = crate::journeys::question(title, body) {
        return a;
    }
    question::ask(title, body, yes, no, WAIT, ends)
}

/// Shows a notification that an assistant was let in. `by` is the program that seems to have
/// started it.
pub(super) fn announce(t: &Strings, by: Option<&str>) {
    let body = match by {
        Some(by) => t.t("assistants.told.by", &[("app", by)]),
        None => t.t("assistants.told.body", &[]),
    };
    crate::notify::show(
        "sealedoff.assistant",
        &t.t("assistants.told.title", &[]),
        &body,
        "",
    );
}

/// Returns a time by the Mac's clock, as `2026-12-27 14:05`.
pub(super) fn when(at: u64) -> String {
    let Some(t) = crate::util::local(at) else {
        return String::new();
    };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        t.year, t.month, t.day, t.hour, t.minute
    )
}

// Tests may panic: that is how a test fails.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a change of the setting `field` that needs no yes and takes nothing away.
    fn change(field: &'static str, from: &str, to: &str) -> Differs {
        Differs {
            field,
            from: from.into(),
            to: to.into(),
            added: Vec::new(),
            removed: Vec::new(),
            needs_yes: false,
            ends: Vec::new(),
        }
    }

    #[test]
    fn what_changes_is_said_first_and_what_ends_by_it_once() {
        let t = english();
        let mut a = change("internet", "any", "none");
        a.ends = vec![Ends::Device, Ends::KeepRunning];
        let mut b = change("unlock", "touch-id-once", "touch-id-every-time");
        b.ends = vec![Ends::KeepRunning];
        let lines = differs("Work", &[a, b]);
        let keys: Vec<&str> = lines.iter().map(|l| l.key).collect();
        assert_eq!(
            keys,
            ["ask.set", "ask.set", "ask.ends.device", "ask.ends.running"]
        );
        for l in &lines {
            let said = l.say(&t);
            assert!(said.contains("Work") && !said.contains("ask."), "{said}");
        }
    }

    #[test]
    fn websites_are_named_and_a_list_that_is_withheld_is_said_whole() {
        let mut d = change("websites", "one", "two");
        (d.added, d.removed) = (vec!["a.example".into()], vec!["b.example".into()]);
        let keys = |d: &Differs| -> Vec<&str> {
            let lines = differs("Work", std::slice::from_ref(d));
            lines.iter().map(|l| l.key).collect()
        };
        assert_eq!(keys(&d), ["ask.sites.add", "ask.sites.remove"]);
        (d.from, d.to) = (String::new(), String::new());
        assert_eq!(keys(&d), ["ask.sites.whole"]);
    }

    #[test]
    fn a_long_website_keeps_the_end_that_says_whose_it_is() {
        assert_eq!(cut("acme.example"), "acme.example");
        let long = format!("{}.acme.example", "a".repeat(90));
        let said = cut(&long);
        assert!(said.starts_with('…') && said.ends_with(".acme.example"));
        assert_eq!(said.chars().count(), 60);
    }

    #[test]
    fn a_moment_is_told_by_the_macs_clock() {
        let said = when(1_767_000_000);
        assert_eq!(
            (said.len(), &said[4..5], &said[10..11]),
            (16, "-", " "),
            "{said}"
        );
    }
}
