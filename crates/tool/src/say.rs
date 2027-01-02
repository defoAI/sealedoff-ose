// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Prints what a command has to say, as text or as JSON, and describes how a command failed.
//!
//! With `--json` every command prints exactly one JSON document, whatever the outcome, so that a
//! script or an assistant can rely on it. Without it, the same facts are printed as text.
//!
//! How it works:
//! 1. `main.rs` sets `JSON` before anything is printed.
//! 2. A command that succeeds calls `done` with its result as JSON and a function that prints it as
//!    text.
//! 3. A command that fails returns a `Fail`, made by `usage`, `no`, `at` or `refused`; `main.rs`
//!    prints it.
//! 4. `describe`, `not_yet` and `links_out` put a card and its limits into words for the maker.
//!
//! Where it fits:
//! - Used by every command in `commands/`, and by `args.rs` and `files.rs` for their errors.
//! - The rules, their codes and the sentences that the app's user reads come from
//!   `crates/spacefile`.

use sealedoff_spacefile::card::{self, Card, PartKind};
use sealedoff_spacefile::code::{shown, Refusal};
use sealedoff_spacefile::mark::Key;
use sealedoff_spacefile::sheet;
use sealedoff_spacefile::source::{self, Found};
use std::path::Path;

/// Whether the output is one JSON document (`--json`). `main` sets it before anything is printed.
pub(crate) static JSON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Returns whether the output is JSON.
pub(crate) fn json() -> bool {
    JSON.load(std::sync::atomic::Ordering::Relaxed)
}

/// A command that failed: its exit code, and what is printed about it.
pub(crate) struct Fail {
    pub(crate) code: i32,
    /// The kind of failure: `usage` for the command line, `file` for a file or folder, `refused`
    /// for a broken rule, `no` when the answer to the question is no.
    pub(crate) kind: &'static str,
    /// The message, in plain words. It is empty if the command has already printed one.
    pub(crate) says: String,
    /// A command that tells more, if there is one.
    pub(crate) try_: Option<String>,
    /// Every broken rule as JSON; empty for the other kinds.
    pub(crate) refused: Vec<serde_json::Value>,
}

/// Makes the error for a command that could not be run as it was given (exit code 2).
pub(crate) fn usage(says: impl Into<String>) -> Fail {
    Fail {
        code: 2,
        kind: "usage",
        says: says.into(),
        try_: None,
        refused: Vec::new(),
    }
}

/// Makes the failure of a command whose answer is no (exit code 1).
pub(crate) fn no(says: impl Into<String>) -> Fail {
    Fail {
        code: 1,
        kind: "no",
        says: says.into(),
        try_: None,
        refused: Vec::new(),
    }
}

impl Fail {
    /// Adds the command that tells more about this error.
    pub(crate) fn try_(mut self, command: &str) -> Fail {
        self.try_ = Some(command.into());
        self
    }
}

/// Returns a function that turns an error of the operating system into a `Fail`. `what` and `path`
/// say which file it is about, and the reason is given in plain words.
pub(crate) fn at<'a>(what: &'a str, path: &'a Path) -> impl Fn(std::io::Error) -> Fail + 'a {
    use std::io::ErrorKind as K;
    move |e| {
        let why = match e.kind() {
            K::NotFound => "there is none there".into(),
            K::AlreadyExists => {
                "is already there, and nothing is written over (choose another name or remove it)"
                    .into()
            }
            K::PermissionDenied => "may not be read or written by you".into(),
            K::IsADirectory => "is a folder, and a file was expected".into(),
            K::NotADirectory => "is not in a folder".into(),
            K::DirectoryNotEmpty => "is a folder that is not empty".into(),
            K::StorageFull => "no room left on the disk".into(),
            _ => e.to_string(),
        };
        Fail {
            code: 2,
            kind: "file",
            says: format!("{what} {}: {why}", path.display()),
            try_: None,
            refused: Vec::new(),
        }
    }
}

/// Prints the result of a command that succeeded: `value` with `"ok": true` in front as JSON, or
/// whatever `human` prints.
pub(crate) fn done(mut value: serde_json::Value, human: impl FnOnce()) {
    if json() {
        if let Some(o) = value.as_object_mut() {
            let mut all = serde_json::Map::new();
            all.insert("ok".into(), true.into());
            all.append(o);
            value = serde_json::Value::Object(all);
        }
        println!("{value}");
    } else {
        human();
    }
}

/// Makes the error for broken rules. For each it gives the code, the place, the rule and what to
/// do, and at the end the sentence that the app's user would read.
pub(crate) fn refused(found: Vec<Found>) -> Fail {
    let list: Vec<serde_json::Value> = found
        .iter()
        .map(|f| {
            let r = &f.refusal;
            let mut v = serde_json::to_value(r).expect("plain data");
            v["line"] = serde_json::json!(f.line);
            v["file"] = serde_json::json!(f.line.map(|_| source::CARD_FILE));
            v["rule"] = r.code.rule().into();
            v["do"] = r.code.to_do().into();
            v["hint"] = serde_json::json!(f.hint);
            // The sentence for the app's user is called `person_reads`, as in `explain`.
            if let Some(o) = v.as_object_mut() {
                o.remove("says");
            }
            v["person_reads"] = r.sentence().into();
            v
        })
        .collect();
    let mut says = String::new();
    for f in &found {
        let r = &f.refusal;
        let place = match (f.line, r.at.is_empty()) {
            (Some(n), _) => format!("{}:{n}: {} {}", source::CARD_FILE, r.code.as_str(), r.at),
            (None, false) => format!("{} {}: {}", r.code.as_str(), r.part.name(), r.at),
            (None, true) => format!("{} {}", r.code.as_str(), r.part.name()),
        };
        // A hint in the maker's own terms is better than the general rule, so the rule is
        // printed only when there is no hint.
        match &f.hint {
            Some(h) => says.push_str(&format!("{place}\n    {h}\n")),
            None => says.push_str(&format!(
                "{place}\n    {}\n    {}\n",
                r.code.rule(),
                r.code.to_do()
            )),
        }
    }
    if let Some(f) = found.first() {
        says.push_str(&format!(
            "{} broken. SealedOff would tell a person given such a file: {}",
            match found.len() {
                1 => "1 rule".to_string(),
                n => format!("{n} rules"),
            },
            f.refusal.sentence()
        ));
    }
    Fail {
        code: 1,
        kind: "refused",
        says,
        try_: found
            .first()
            .map(|f| format!("sealedoff explain {}", f.refusal.code.as_str())),
        refused: list,
    }
}

/// Makes the error for one broken rule that has no line in a file.
pub(crate) fn one(r: Refusal) -> Fail {
    refused(vec![Found {
        hint: source::hint(&r),
        refusal: r,
        line: None,
    }])
}

/// Returns a size in bytes, kB, MB or GB, counted in thousands.
pub(crate) fn size(n: u64) -> String {
    match n {
        0..=999 => format!("{n} bytes"),
        1_000..=999_999 => format!("{:.1} kB", n as f64 / 1e3),
        1_000_000..=999_999_999 => format!("{:.1} MB", n as f64 / 1e6),
        _ => format!("{:.2} GB", n as f64 / 1e9),
    }
}

/// Returns what a card says, for `--json`. `check` and `show` both use it, so they have the same
/// fields.
pub(crate) fn card_json(card: &Card, marked: Option<&Key>) -> serde_json::Value {
    serde_json::json!({
        "id": card.id,
        "version": card.version,
        "name": card.name,
        "marked_by": marked.map(Key::text),
        "who": sheet::who(card, marked.is_some()),
        "starts": sheet::starts(card),
        "promise": sheet::promise(card),
        "sheet": sheet::text(card, marked.is_some()),
        "parts": card.parts,
        "card": card,
    })
}

/// Prints what the user will read on the app's Add sheet, and then what the Space file holds.
pub(crate) fn describe(card: &Card, marked: Option<&Key>) {
    let lines = sheet::text(card, marked.is_some());
    println!("{} {}  ({})", card.name, card.version, card.id);
    println!();
    println!("The Add sheet will say:");
    for l in lines.iter().skip(1) {
        println!("  {l}");
    }
    println!();
    println!(
        "Apps: the {} template{}{}",
        card.apps.template,
        list(" + ", &card.apps.packages),
        list(" + kits ", &card.apps.kits)
    );
    for o in &card.open {
        match &o.address {
            Some(a) => println!("Opens: {} at {a}", o.app),
            None => println!("Opens: {}", o.app),
        }
    }
    for (kind, entries, bytes) in sheet::holds(card) {
        let what = match kind {
            PartKind::Programs => "Programs",
            PartKind::Startup => "Start-up script",
            PartKind::Files => "Files",
        };
        println!(
            "{what}: {entries} {}, {}",
            if entries == 1 { "entry" } else { "entries" },
            size(bytes)
        );
    }
    for n in card.startup.iter().flat_map(|s| &s.names) {
        println!(
            "Its own name: {n} means this Space in it, and is never looked up on the internet"
        );
    }
    for q in &card.questions {
        let kind = serde_json::to_value(q.kind).expect("plain data");
        let kind = kind.as_str().unwrap_or("").replace('_', "-");
        println!("Asks when it is added: {} ({}, {kind})", q.label, q.id);
        if !q.choices.is_empty() {
            println!("    one of: {}", q.choices.join(", "));
        }
        if let Some(h) = &q.help {
            println!("    {h}");
        }
        match (&q.default, q.optional) {
            (Some(d), _) => println!("    answered {d} unless changed"),
            (None, true) => println!("    may be left without an answer"),
            (None, false) => {}
        }
    }
    match marked {
        Some(k) => println!("Marked by {}", k.text()),
        None => println!("Not marked"),
    }
}

/// Returns a note for everything in a valid card that SealedOff does not do yet, or that the maker
/// may have overlooked. Otherwise a maker would learn of it from a user who could not add the file.
pub(crate) fn not_yet(card: &Card) -> Vec<String> {
    let mut out: Vec<&str> = Vec::new();
    if card.programs.is_some() {
        out.push("It brings programs: SealedOff does not run a maker's programs yet, and says such a file is for a newer SealedOff.");
    }
    if card
        .questions
        .iter()
        .any(|q| q.kind == card::QuestionKind::Secret)
    {
        out.push("It asks for a secret: SealedOff checks no maker's website yet, and says such a file is for a newer SealedOff.");
    }
    if card
        .questions
        .iter()
        .any(|q| q.kind != card::QuestionKind::Website && q.kind != card::QuestionKind::Secret)
    {
        out.push("Its answers are asked for and kept with the Space, but SealedOff does not hand them to anything inside it yet; a website answer does go into an address.");
    }
    if card.asks.internet == card::Internet::Listed && !card.apps.kits.is_empty() {
        out.push("SealedOff adds the websites that its kits need to the list, and names them on its sheet.");
    }
    if card.about.as_deref() == Some(source::STARTER_ABOUT) {
        out.push("`about` is still the starting text: a person reads it first on the sheet.");
    }
    if card.updates.is_some() {
        out.push("It names where a newer one is: SealedOff does not update a Space from a Space file yet.");
    }
    if card.asks.internet == card::Internet::Listed
        && card.asks.websites.is_empty()
        && !card
            .questions
            .iter()
            .any(|q| q.kind == card::QuestionKind::Website)
    {
        out.push("internet = \"listed\" with no websites and no website question: the Space reaches no website until the person lists one. List what it needs in asks.websites.");
    }
    if !card.apps.kits.is_empty() || !card.apps.packages.is_empty() || !card.open.is_empty() {
        out.push("Whether its kits, packages and apps exist is known only to SealedOff: it says so when the file is added or its apps are built, not here.");
    }
    if card.asks.internet == card::Internet::Listed && !card.asks.websites.is_empty() {
        out.push("It reaches only the websites listed. A page's pictures, fonts and sign-in often come from other websites: list each one it needs, or they will not load.");
    }
    out.into_iter().map(String::from).collect()
}

/// The most characters of a path or of a link's target that are printed. Neither can be longer, so
/// both are always printed whole.
pub(crate) const MOST_SHOWN: usize = 4096;

/// Returns a note for every link that points outside the files. It is packed as a link, so the file
/// it points at does not come along.
pub(crate) fn links_out(links: &[(String, String)]) -> Vec<String> {
    links
        .iter()
        .filter(|(path, to)| {
            // `depth` is how many folders the link is below the top. The target may go up that
            // many times; once `at` is below zero, it has left the files.
            let depth = path.matches('/').count() as i64;
            let mut at = depth;
            to.starts_with('/')
                || to.split('/').any(|step| {
                    match step {
                        ".." => at -= 1,
                        "" | "." => {}
                        _ => at += 1,
                    }
                    at < 0
                })
        })
        .map(|(path, to)| {
            let (path, to) = (shown(path, MOST_SHOWN), shown(to, MOST_SHOWN));
            format!("{path} is a link to {to}, outside the files: it is packed as a link, not as what it points at, and in the Space it will point at the Space's own {to}, or at nothing. Put a copy of the file in its place if its contents are meant.")
        })
        .collect()
}

/// Returns the items separated by commas with `before` in front, or nothing if there are none.
pub(crate) fn list(before: &str, items: &[String]) -> String {
    if items.is_empty() {
        String::new()
    } else {
        format!("{before}{}", items.join(", "))
    }
}
