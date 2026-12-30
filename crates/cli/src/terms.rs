// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Asks for SealedOff's terms before a command runs, as the Mac app does before its first screen.
//!
//! The terms and the privacy notice are the same texts that the app shows, and the engine keeps
//! the same record of the agreement: sealed, in the state folder, sent to nobody. This tool
//! and the engine are under the GPL, which allows commercial use. The licence that the terms ask for
//! then is for the Mac app, and they take away no right that the GPL gives. The tool says so where
//! it asks.
//!
//! How it works:
//! 1. `open` in `main.rs` hands [`own`] to the engine, which from then on makes and starts nothing
//!    until they are agreed to.
//! 2. [`ask`] runs before every command but `terms`. In a terminal it shows what matters most and
//!    waits for the word [`YES`]. Without a terminal nobody can answer, so it refuses and names the
//!    command that agrees.
//! 3. [`terms`] is that command. It also prints the texts in full.
//!
//! Where it fits:
//! - The rules, the record and the engine's refusal are in the engine's `terms.rs`.
//! - The texts are in `crates/cli/legal`, and [`VERSION`] and [`GATE`] go with them. They are
//!   changed together with the app's.
//! - `tests/terms.rs` runs the tool as a developer does.

use crate::{Args, Done, Error};
use sealedoff_engine::terms::{Shown, Standing, Terms};
use sealedoff_engine::SpaceManager;
use std::io::{BufRead, IsTerminal, Write};

/// The version of the texts below: the date they were approved, as `YYYY-MM-DD`.
const VERSION: &str = "2026-12-31";
/// The last version that changed something that matters. Whoever agreed to an earlier one is asked
/// again.
const GATE: &str = "2026-12-30";
const TERMS: &str = include_str!("../legal/terms.txt");
const PRIVACY: &str = include_str!("../legal/privacy.txt");
/// The language of the two texts, for the record.
const LANGUAGE: &str = "en";

/// The word to type. A whole word, so that a key pressed by habit agrees to nothing.
const YES: &str = "agree";

/// What matters most in the terms, in the app's own words, and where to read all of them.
const POINTS: &str = "\
Before you start

  Strong, not unbreakable
    SealedOff makes it much harder for one Space to reach another. It can’t promise it will
    never happen.
  Only you hold the keys
    Lose both your master password and recovery key, and nobody can open your Spaces. Not even us.
  Nothing about you is sent to us
    Your Spaces use the internet. SealedOff itself only fetches apps and updates.

To read them in full: `terms read` for the Terms, `terms read privacy` for the Privacy notice.
This tool and the engine are open source, under the GPL-3.0: you may use them for commercial work
too. The licence that the Terms ask for then is for the Mac app. They take away no right that the
GPL gives you.
";

/// Returns the terms that this tool carries, for the engine.
pub fn own() -> Result<Terms, Error> {
    Ok(Terms::new(VERSION, GATE, TERMS, PRIVACY)?)
}

/// Makes sure that the terms are agreed to, and asks for them in a terminal if they are not.
///
/// Fails if the answer is not [`YES`], or if there is no terminal to ask in.
pub fn ask(m: &mut SpaceManager) -> Done {
    let standing = m.terms_standing();
    if !standing.needed() {
        return Ok(());
    }
    // Everything goes to the error output, so that what a command prints stays what it was.
    let mut err = std::io::stderr();
    if !std::io::stdin().is_terminal() || !err.is_terminal() {
        return Err("Agree to SealedOff’s terms first: `terms` shows them, `terms agree` agrees to them, once for each state folder.".into());
    }
    writeln!(err, "{}{POINTS}", why(&standing))?;
    write!(
        err,
        "Type `{YES}` if you agree to the Terms and the Privacy notice. Anything else ends here: "
    )?;
    err.flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    if !agrees(&line) {
        return Err("Not agreed, so nothing was done. Your Spaces stay as they are.".into());
    }
    agree(m)
}

/// Checks whether what was typed is [`YES`] and nothing else.
fn agrees(line: &str) -> bool {
    line.trim().eq_ignore_ascii_case(YES)
}

/// Says why the terms are asked for again, or nothing if they are asked for the first time.
fn why(standing: &Standing) -> String {
    match standing {
        Standing::Needed {
            untrusted: true, ..
        } => "Your agreement to the terms didn’t check out, so it is asked again.\n\n".into(),
        Standing::Needed {
            before: Some(a), ..
        } => format!(
            "The terms have changed. You agreed to the terms of {}.\n\n",
            a.version
        ),
        _ => String::new(),
    }
}

/// Records the agreement to the texts that this tool carries.
fn agree(m: &mut SpaceManager) -> Done {
    let own = own()?;
    let shown = Shown {
        version: own.version,
        terms_sha256: own.terms_sha256,
        privacy_sha256: own.privacy_sha256,
    };
    let tool = concat!("sealedoff-dev ", env!("CARGO_PKG_VERSION"));
    m.agree_to_terms(&shown, tool, LANGUAGE)?;
    Ok(())
}

/// Runs `terms`: where the agreement stands, the texts in full, or the agreement itself.
pub fn terms(m: &mut SpaceManager, args: Args) -> Done {
    match (args.word(1), args.word(2)) {
        (None, _) => {
            print!("{POINTS}\n{}", stands(&m.terms_standing()));
            Ok(())
        }
        (Some("read"), None | Some("terms")) => {
            print!("{TERMS}");
            Ok(())
        }
        (Some("read"), Some("privacy")) => {
            print!("{PRIVACY}");
            Ok(())
        }
        (Some("agree"), None) => {
            if m.terms_standing().needed() {
                println!("{}{POINTS}", why(&m.terms_standing()));
                agree(m)?;
            }
            print!("{}", stands(&m.terms_standing()));
            Ok(())
        }
        _ => Err("terms, terms read [terms|privacy] or terms agree".into()),
    }
}

/// Returns the line that says whether the terms are agreed to in this state folder.
fn stands(standing: &Standing) -> String {
    match standing {
        Standing::Agreed { agreement, newer } => {
            let newer = newer.as_ref().map_or(String::new(), |v| {
                format!(" They were updated on {v}; there is nothing you need to do.")
            });
            format!(
                "You agreed to the terms of {} in this state folder.{newer}\n",
                agreement.version
            )
        }
        _ => format!("{}Not agreed yet: `terms agree` agrees.\n", why(standing)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The date in the texts is the version that is recorded, so a changed text without a new
    /// version is noticed.
    #[test]
    fn the_texts_say_the_date_they_are_recorded_under() {
        let months = [
            "January",
            "February",
            "March",
            "April",
            "May",
            "June",
            "July",
            "August",
            "September",
            "October",
            "November",
            "December",
        ];
        let part = |r: std::ops::Range<usize>| VERSION[r].parse::<usize>().unwrap();
        let said = format!(
            "Last changed {} {} {}\n",
            part(8..10),
            months[part(5..7) - 1],
            part(0..4)
        );
        for text in [TERMS, PRIVACY] {
            assert!(text.contains(&said), "no \"{}\"", said.trim());
        }
        assert!(own().is_ok());
    }

    #[test]
    fn only_the_whole_word_agrees() {
        for yes in ["agree\n", " Agree \n"] {
            assert!(agrees(yes), "{yes:?}");
        }
        for no in ["", "\n", "y\n", "yes\n", "a\n", "I do not agree\n"] {
            assert!(!agrees(no), "{no:?}");
        }
    }
}
