// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Chooses the lines that the Add sheet shows about a Space file, before anything is added.
//!
//! Each line is one key from the app's table of texts, with the websites it names. No sentence is
//! put together from pieces, so that every line can be translated. The maker's tool prints the same
//! lines in English, so that a maker reads them before anyone else.
//!
//! Where it fits:
//! - The engine passes the keys to the app (`crates/engine/src/spacefile.rs`), which shows them in
//!   the user's language. The maker's tool prints [`text`].

use crate::card::{Card, Connection, Crossing, Internet, PartKind, Unlock};
use serde::Serialize;

/// One line of the sheet: a key in `words/en.js`, and the websites that are listed in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Line {
    /// The key of the line.
    pub key: &'static str,
    /// The websites that take the place of `{sites}`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sites: Vec<String>,
}

/// Makes a line that names no websites.
fn line(key: &'static str) -> Line {
    Line {
        key,
        sites: Vec::new(),
    }
}

/// Who made a Space file, as far as the file itself says.
///
/// Only the app knows whether a key is SealedOff's own, or was checked with its maker's website on
/// this Mac.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", tag = "who")]
pub enum Who {
    /// The file is marked and its card names a website. That is a claim until it is checked.
    Claims {
        /// The website.
        site: String,
    },
    /// The file is not marked, or its card names no website.
    Nobody,
}

/// Returns what can be said about the maker.
pub fn who(card: &Card, marked: bool) -> Who {
    match (&card.maker, marked) {
        (Some(m), true) => Who::Claims {
            site: m.website.clone(),
        },
        _ => Who::Nobody,
    }
}

/// Returns the lines about how the Space will start: what it reaches, how its traffic gets there,
/// what may leave it, and how it opens. A new Space's own page shows the same lines for the same
/// settings.
pub fn starts(card: &Card) -> Vec<Line> {
    let a = &card.asks;
    let mut out = Vec::new();
    out.push(if a.airgapped {
        line("now.airgapped")
    } else {
        match a.internet {
            Internet::Any => line("now.access.any"),
            Internet::None => line("now.access.none"),
            // A website that the user gives as an answer can be reached as well.
            Internet::Listed => Line {
                key: match (a.websites.is_empty(), asks_website(card)) {
                    (true, false) => "now.access.list.none",
                    (true, true) => "file.sheet.reach.yours",
                    (false, false) => "file.sheet.reach",
                    (false, true) => "file.sheet.reach.andYours",
                },
                sites: a.websites.clone(),
            },
        }
    });
    match a.connection {
        Connection::Normal => {}
        Connection::Tor => out.push(line("now.connection.tor")),
        Connection::Pihole => out.push(line("file.sheet.pihole")),
        Connection::Vpn => out.push(line("file.sheet.vpn")),
    }
    out.push(line(match a.copying_out {
        Crossing::Ask => "now.copyOut.ask",
        Crossing::Block => "now.copyOut.block",
    }));
    out.push(line(match a.files {
        Crossing::Ask => "now.files.ask",
        Crossing::Block => "now.files.block",
    }));
    if a.erase_each_time {
        out.push(line("file.sheet.erases"));
    }
    if a.unlock == Unlock::TouchIdEveryTime || a.airgapped {
        out.push(line("file.sheet.everyTime"));
    }
    out
}

/// Returns the lines about the start-up script that comes with the Space file: that it has full control
/// of the Space, and which addresses it makes the Space's own. Empty if there is none.
pub fn startup(card: &Card) -> Vec<Line> {
    let Some(s) = &card.startup else {
        return Vec::new();
    };
    let mut out = vec![line("file.sheet.startup")];
    if !s.names.is_empty() {
        out.push(Line {
            key: "file.sheet.startup.names",
            sites: s.names.clone(),
        });
    }
    out
}

fn asks_website(card: &Card) -> bool {
    card.questions
        .iter()
        .any(|q| q.kind == crate::card::QuestionKind::Website)
}

/// Returns the line that is always shown: what the Space gets from the Mac, and where data that is
/// put into the Space can go.
pub fn promise(card: &Card) -> Line {
    let a = &card.asks;
    // A Space with a VPN has no internet until the user adds the VPN, and can then reach any
    // website.
    match a.internet {
        Internet::None => line("file.sheet.promise.none"),
        Internet::Any => line("file.sheet.promise.any"),
        Internet::Listed => Line {
            key: match (a.websites.is_empty(), asks_website(card)) {
                (true, false) => "file.sheet.promise.none",
                (true, true) => "file.sheet.promise.yours",
                (false, false) => "file.sheet.promise.listed",
                (false, true) => "file.sheet.promise.andYours",
            },
            sites: a.websites.clone(),
        },
    }
}

/// Returns what the Space file holds besides its card, for *What you get*: the kind of each part,
/// its number of entries and its number of bytes. No names are included.
pub fn holds(card: &Card) -> Vec<(PartKind, u64, u64)> {
    card.parts
        .iter()
        .map(|p| (p.kind, p.entries, p.bytes))
        .collect()
}

/// The line about a maker whose website has not been checked.
const CLAIMS: &str = "This Space file says it is from {site}. SealedOff has not checked.";
const NOBODY: &str = "SealedOff can’t tell who made this Space file. Anyone could have.";
const CHECKS: &str = "SealedOff checks who made it, not what it does.";

/// Returns the English text of a line, as in `words/en.js`. `None` for a key that this file
/// does not use.
pub fn english(key: &str) -> Option<&'static str> {
    Some(match key {
        "now.airgapped" => "Never goes online: it was made without a connection",
        "now.access.any" => "Can reach any website",
        "now.access.none" => "Never goes online",
        "now.access.list.none" => "Can’t reach any website until you list one",
        "now.connection.tor" => "Connects through Tor, which hides where you are",
        "now.copyOut.ask" => "Asks you before text is copied out",
        "now.copyOut.block" => "Never lets text be copied out",
        "now.files.ask" => "Asks you before a file goes in or out",
        "now.files.block" => "Never lets files in or out",
        "file.sheet.reach" => "Can reach only these websites, and everything under them: {sites}",
        "file.sheet.pihole" => "Connects through an ad blocker of its own",
        "file.sheet.vpn" => "Has no internet until you give it your VPN’s file",
        "file.sheet.erases" => "Erases its files each time it stops, and leaves no lines in the Audit log",
        "file.sheet.everyTime" => "Asks for Touch ID every time it opens",
        "file.sheet.reach.yours" => "Can reach only the website you give when you add it, and everything under it",
        "file.sheet.reach.andYours" => "Can reach only these websites, the one you give when you add it, and everything under them: {sites}",
        "file.sheet.promise.yours" => "It gets nothing from your Mac or your other Spaces unless you send it. What you type or put into it, it can send to the website you give.",
        "file.sheet.promise.andYours" => "It gets nothing from your Mac or your other Spaces unless you send it. What you type or put into it, it can send to the website you give and to these: {sites}.",
        "file.sheet.promise.any" => "It gets nothing from your Mac or your other Spaces unless you send it. What you type or put into it, it can send to any website.",
        "file.sheet.promise.listed" => "It gets nothing from your Mac or your other Spaces unless you send it. What you type or put into it, it can send to these websites: {sites}.",
        "file.sheet.promise.none" => "It gets nothing from your Mac or your other Spaces unless you send it. What you type or put into it stays in it: it has no internet.",
        "file.sheet.startup" => "Brings a start-up script. It sets this Space up each time it starts, with full control of it. SealedOff asks you before it runs.",
        "file.sheet.startup.names" => "In this Space, these addresses open the Space itself and not a website on the internet: {sites}",
        "file.who.claims" => CLAIMS,
        "file.who.nobody" => NOBODY,
        "file.sheet.checks" => CHECKS,
        _ => return None,
    })
}

/// Returns the whole sheet as text for a maker, word for word as the user will read it.
pub fn text(card: &Card, marked: bool) -> Vec<String> {
    let say = |l: &Line| {
        english(l.key)
            .unwrap_or(l.key)
            .replace("{sites}", &l.sites.join(", "))
    };
    let mut out = vec![card.name.clone()];
    if let Some(about) = &card.about {
        out.push(about.clone());
    }
    out.push(match who(card, marked) {
        Who::Claims { site } => CLAIMS.replace("{site}", &site),
        Who::Nobody => NOBODY.to_string(),
    });
    out.push(String::new());
    out.extend(starts(card).iter().map(say));
    out.push(say(&promise(card)));
    out.extend(startup(card).iter().map(say));
    out.push(String::new());
    out.push(CHECKS.to_string());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::card::tests::card;
    use crate::card::Asks;

    fn keys(c: &Card) -> Vec<&'static str> {
        starts(c).iter().map(|l| l.key).collect()
    }

    #[test]
    fn every_website_is_named_on_the_sheet() {
        let c = card();
        let s = starts(&c);
        assert_eq!(s[0].key, "file.sheet.reach");
        assert_eq!(s[0].sites, ["api.acme.example"]);
        assert_eq!(promise(&c).sites, ["api.acme.example"]);
        let all = text(&c, false).join("\n");
        assert!(all.contains("api.acme.example") && all.contains("and everything under them"));
        assert!(all.contains("SealedOff can’t tell who made this Space file."));
    }

    /// The sheet also names a website that the user will give as an answer, because the Space can
    /// reach it.
    #[test]
    fn a_website_the_person_gives_is_on_the_sheet() {
        let mut c = card();
        c.questions = vec![crate::card::Question {
            id: "server".into(),
            kind: crate::card::QuestionKind::Website,
            label: "Your server".into(),
            help: None,
            default: None,
            choices: vec![],
            optional: false,
        }];
        assert_eq!(starts(&c)[0].key, "file.sheet.reach.andYours");
        assert_eq!(promise(&c).key, "file.sheet.promise.andYours");
        assert_eq!(starts(&c)[0].sites, ["api.acme.example"]);
        c.asks.websites.clear();
        assert_eq!(starts(&c)[0].key, "file.sheet.reach.yours");
        assert_eq!(promise(&c).key, "file.sheet.promise.yours");
        assert!(!text(&c, false).join("\n").contains("no internet"));
    }

    #[test]
    fn the_sheet_says_each_thing_a_space_file_asks_for() {
        let with = |f: &dyn Fn(&mut Asks)| {
            let mut c = card();
            c.asks = Asks::default();
            f(&mut c.asks);
            keys(&c)
        };
        assert_eq!(
            with(&|_| {}),
            ["now.access.any", "now.copyOut.ask", "now.files.ask"]
        );
        assert_eq!(
            with(&|a| {
                a.internet = Internet::None;
                a.airgapped = true;
            }),
            [
                "now.airgapped",
                "now.copyOut.ask",
                "now.files.ask",
                "file.sheet.everyTime"
            ]
        );
        assert_eq!(
            with(&|a| {
                a.connection = Connection::Tor;
                a.copying_out = Crossing::Block;
                a.files = Crossing::Block;
                a.erase_each_time = true;
                a.unlock = Unlock::TouchIdEveryTime;
            }),
            [
                "now.access.any",
                "now.connection.tor",
                "now.copyOut.block",
                "now.files.block",
                "file.sheet.erases",
                "file.sheet.everyTime"
            ]
        );
        assert_eq!(
            with(&|a| a.connection = Connection::Vpn)[1],
            "file.sheet.vpn"
        );
        assert_eq!(
            with(&|a| a.connection = Connection::Pihole)[1],
            "file.sheet.pihole"
        );
        assert_eq!(
            with(&|a| a.internet = Internet::Listed)[0],
            "now.access.list.none"
        );
    }

    #[test]
    fn a_makers_name_is_a_claim_only_with_a_mark() {
        let mut c = card();
        c.maker = Some(crate::card::Maker {
            website: "acme.example".into(),
        });
        assert_eq!(who(&c, false), Who::Nobody);
        assert_eq!(
            who(&c, true),
            Who::Claims {
                site: "acme.example".into()
            }
        );
        assert!(!text(&c, false)
            .join("\n")
            .contains("acme.example. SealedOff"));
        assert!(text(&c, true)
            .join("\n")
            .contains("says it is from acme.example"));
    }

    #[test]
    fn every_line_has_its_english_and_the_app_has_the_same() {
        let mut all: Vec<&str> = vec![
            "now.airgapped",
            "now.access.any",
            "now.access.none",
            "now.access.list.none",
            "now.connection.tor",
            "now.copyOut.ask",
            "now.copyOut.block",
            "now.files.ask",
            "now.files.block",
            "file.sheet.reach",
            "file.sheet.reach.yours",
            "file.sheet.reach.andYours",
            "file.sheet.promise.yours",
            "file.sheet.promise.andYours",
            "file.sheet.pihole",
            "file.sheet.vpn",
            "file.sheet.erases",
            "file.sheet.everyTime",
            "file.sheet.startup",
            "file.sheet.startup.names",
            "file.sheet.promise.any",
            "file.sheet.promise.listed",
            "file.sheet.promise.none",
            "file.who.claims",
            "file.who.nobody",
            "file.sheet.checks",
        ];
        all.extend(crate::code::Code::ALL.iter().map(|c| c.said().key()));
        // In this repository the app's own table must agree with this one. In a copy of the crate
        // alone there is no app to compare with.
        let strings = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../words/en.js");
        let app = std::fs::read_to_string(strings).ok();
        for key in all {
            let english = english(key)
                .or_else(|| {
                    crate::code::Code::ALL
                        .iter()
                        .map(|c| c.said())
                        .find(|s| s.key() == key)
                        .map(|s| s.english())
                })
                .unwrap_or_else(|| panic!("{key} has no English"));
            if let Some(app) = &app {
                let line = format!("'{key}': '{}',", english.replace('\'', "\\'"));
                assert!(app.contains(&line), "words/en.js lacks: {line}");
            }
        }
    }
}
