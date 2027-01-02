// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Explains the tool and the Space file format: `help`, `version`, `explain` and `schema`.
//!
//! None of these commands reads a file. What they print comes from the same tables that the rules
//! use, so it is always about the format that this version of the tool writes.
//!
//! Where it fits:
//! - Called by `mod.rs` beside it. The help is in `../table.rs`; the codes, the limits and the
//!   lists of allowed values are in `crates/spacefile`.

use crate::args::Args;
use crate::say::*;
use crate::table::{help_for, usage_text, COMMANDS};
use sealedoff_spacefile::card::{self, PartKind};
use sealedoff_spacefile::code::Code;
use sealedoff_spacefile::{link, source};

/// `sealedoff help`: prints the general help, or the page of one command.
pub(crate) fn help(a: &Args) -> Result<(), Fail> {
    match a.words.get(1) {
        None => print!("{}", usage_text()),
        Some(c) => match help_for(c) {
            Some(h) => print!("{h}"),
            None => {
                return Err(usage(format!(
                    "There is no command {c}. The commands: {}.",
                    COMMANDS
                        .iter()
                        .map(|c| c.name)
                        .collect::<Vec<_>>()
                        .join(", ")
                )))
            }
        },
    };
    Ok(())
}

/// `sealedoff version`: prints the format that this tool writes, and the oldest SealedOff that
/// reads it.
pub(crate) fn version(_: &Args) -> Result<(), Fail> {
    done(
        serde_json::json!({ "format": card::FORMAT, "contract": card::CONTRACT, "base": card::BASE, "needs": card::FIRST_SEALEDOFF, "newest_format": card::NEWEST, "startup_needs": card::FIRST_WITH_STARTUP }),
        || {
            println!(
                "sealedoff: Space file format {}, for SealedOff {} or newer; with a start-up script format {}, for {} or newer",
                card::FORMAT,
                card::FIRST_SEALEDOFF,
                card::NEWEST,
                card::FIRST_WITH_STARTUP
            )
        },
    );
    Ok(())
}

/// `sealedoff explain`: prints what one code means, or every code with its rule.
pub(crate) fn explain(a: &Args) -> Result<(), Fail> {
    let about = |c: &Code| serde_json::json!({ "code": c.as_str(), "rule": c.rule(), "do": c.to_do(), "person_reads": c.said().english(), "key": c.said().key() });
    match a.words.get(1) {
        Some(code) => {
            let c = Code::parse(code).ok_or_else(|| {
                usage(format!("There is no code {code}. Codes look like SF-202; `sealedoff explain` lists them all."))
            })?;
            done(about(&c), || {
                println!(
                    "{}: {}\n  Do: {}\n  A person reads: {}",
                    c.as_str(),
                    c.rule(),
                    c.to_do(),
                    c.said().english()
                )
            });
        }
        None => done(
            serde_json::json!({ "codes": Code::ALL.iter().map(about).collect::<Vec<_>>() }),
            || {
                for c in Code::ALL {
                    println!("{}  {}", c.as_str(), c.rule());
                }
            },
        ),
    }
    Ok(())
}

/// Returns everything that a card can say: each field of space.toml with the values it takes, and
/// the limits.
pub(crate) fn schema() -> serde_json::Value {
    let asks: serde_json::Map<String, serde_json::Value> = card::ASKS
        .iter()
        .map(|(k, v)| (k.replace('_', "-"), serde_json::json!(v)))
        .collect();
    let f = |kind: &str, needed: bool, what: &str| serde_json::json!({ "kind": kind, "needed": needed, "what": what });
    serde_json::json!({
        "format": card::FORMAT,
        "newest_format": card::NEWEST,
        "contract": card::CONTRACT,
        "base": card::BASE,
        "needs": card::FIRST_SEALEDOFF,
        "file": source::CARD_FILE,
        "folders": { source::FILES: "what goes into the Space's home, as it is", source::STARTUP: "a script `run` that runs as the Space's administrator each time it starts, once its person said yes, with what it needs; `names` lists the websites' names it makes the Space's own", source::PROGRAMS: "a maker's programs (SealedOff does not run them yet)" },
        "templates": card::TEMPLATES,
        "colors": card::COLORS,
        "symbols": card::SYMBOLS,
        "asks": asks,
        "question_kinds": ["text", "choice", "yes-no", "website", "secret"],
        "fields": {
            "format": f("number", false, "the format's number; the tool writes it"),
            "id": f("text", true, "yours for good, a name you own written backwards: com.example.my-space"),
            "version": f("text", true, "three numbers: 1.2.0"),
            "name": f("text", true, "the Space's name, as a person sees it"),
            "about": f("text", false, "one line on what the Space is for"),
            "color": f("one of colors", false, "the colour suggested for it"),
            "symbol": f("one of symbols", false, "the symbol suggested for it"),
            "maker.website": f("website", false, "your website, where your key's file is served; needs a mark"),
            "apps.template": f("one of templates", false, "the apps it starts from (everyday when left out)"),
            "apps.packages": f("list of text", false, "Alpine packages added, by name"),
            "apps.kits": f("list of text", false, "kits from SealedOff's list, such as dev"),
            "open[].app": f("text", true, "an installed app's id, as its .desktop file is named: firefox"),
            "open[].address": f("address", false, "https://, a website or one {id} of a website question, a path"),
            "open[].window": f("tabs | app", false, "app: a window of its own, no tabs, no address bar (needs an address)"),
            "asks.internet": f("any | listed | none", false, "what it may reach (any when left out)"),
            "asks.websites": f("list of websites", false, "with internet = listed: each name covers everything under it"),
            "asks.connection": f("normal | tor | pihole | vpn", false, "how it reaches the internet"),
            "asks.airgapped": f("true | false", false, "no network device at all; only with internet = none"),
            "asks.copying-out": f("ask | block", false, "text copied out of the Space"),
            "asks.files": f("ask | block", false, "files going in or out"),
            "asks.erase-each-time": f("true | false", false, "its files are erased each time it stops (it can carry none)"),
            "asks.unlock": f("touch-id-once | touch-id-every-time", false, "how it opens"),
            "questions[].id": f("text", true, "a-z, 0-9, hyphens; used once; {id} in an address is its answer"),
            "questions[].kind": f("one of question_kinds", true, "what kind of answer it takes"),
            "questions[].label": f("text", true, "the question, as a person reads it"),
            "questions[].help": f("text", false, "a line under the question"),
            "questions[].default": f("text", false, "the answer offered; a secret has none"),
            "questions[].choices": f("list of text", false, "with kind = choice: 2 or more"),
            "questions[].optional": f("true | false", false, "it may be left without an answer"),
            "start.github": f("owner/name", false, "a GitHub project a kit's entry is started for"),
            "updates.address": f("address", false, "where a newer Space file is; needs a mark"),
            "lang.<tag>.name": f("text", false, "the name in another language (also about, and questions.<id>.label and .help)"),
        },
        "most": {
            "name": card::MAX_NAME, "about": card::MAX_ABOUT, "label": card::MAX_LABEL, "help": card::MAX_HELP,
            "questions": card::MAX_QUESTIONS, "choices": card::MAX_CHOICES, "websites": card::MAX_WEBSITES,
            "packages": card::MAX_PACKAGES, "kits": card::MAX_KITS, "open": card::MAX_OPEN, "languages": card::MAX_LANGUAGES,
            "card_bytes": card::MAX_CARD,
            "programs_bytes": PartKind::Programs.max_bytes(), "programs_entries": PartKind::Programs.max_entries(),
            "startup_bytes": PartKind::Startup.max_bytes(), "startup_entries": PartKind::Startup.max_entries(), "startup_names": card::MAX_STARTUP_NAMES,
            "files_bytes": PartKind::Files.max_bytes(), "files_entries": PartKind::Files.max_entries(),
            "link_characters": link::MAX_LINK,
        },
        "exit_codes": { "0": "done", "1": "a rule is broken, or the answer is no", "2": "the command could not be run as given" },
    })
}
