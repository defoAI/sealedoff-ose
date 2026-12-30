// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Runs the command that was given on the command line.
//!
//! Each command is a function that takes the command line and prints its own result, or returns the
//! error that `main.rs` prints.
//!
//! The files beside this one:
//! - `make.rs`: makes, checks, packs and unpacks a maker's folder (`new`, `check`, `pack`,
//!   `unpack`).
//! - `mark.rs`: the maker's key and the mark it makes (`key`, `sign`, `verify`).
//! - `look.rs`: what a Space file holds, and what changed between two (`show`, `diff`).
//! - `share.rs`: a Space file as a link and as a button (`link`, `badge`).
//! - `about.rs`: the tool and the format (`help`, `version`, `explain`, `schema`).
//!
//! Where it fits:
//! - `main.rs` calls `run` once. The commands, their switches and their help are listed in
//!   `../table.rs`.

use crate::args::Args;
use crate::say::{json, usage, Fail};
use crate::table::{help_for, usage_text, COMMANDS, GUIDE};
use sealedoff_spacefile::source;

mod about;
mod look;
mod make;
mod mark;
mod share;

/// Runs the command in `a`. Without a command it prints the general help, and with `--help` the
/// help of the command. An unknown command is an error that suggests the most similar one.
pub(crate) fn run(a: Args) -> Result<(), Fail> {
    let Some(command) = a.words.first().map(String::as_str) else {
        if a.help || !json() {
            print!("{}", usage_text());
            return Ok(());
        }
        return Err(usage("Which command?").try_("sealedoff help"));
    };
    if a.help {
        match help_for(command) {
            Some(h) => print!("{h}"),
            None => print!("{}", usage_text()),
        }
        return Ok(());
    }
    match command {
        "help" => about::help(&a),
        "version" => about::version(&a),
        "explain" => about::explain(&a),
        "new" => make::new(&a),
        "check" => make::check(&a),
        "pack" => make::pack(&a),
        "unpack" => make::unpack(&a),
        "show" => look::show(&a),
        "diff" => look::diff(&a),
        "sign" => mark::sign(&a),
        "verify" => mark::verify(&a),
        "key" => mark::key(&a),
        "link" => share::link(&a),
        "badge" => share::badge(&a),
        "guide" => {
            print!("{GUIDE}");
            Ok(())
        }
        "schema" => {
            println!(
                "{}",
                serde_json::to_string_pretty(&about::schema()).expect("plain data")
            );
            Ok(())
        }
        other => {
            let near = source::nearest(other, COMMANDS.iter().map(|c| c.name))
                .map(|k| format!(" Did you mean `sealedoff {k}`?"))
                .unwrap_or_default();
            Err(usage(format!(
                "There is no command {other}.{near} The commands: {}.",
                COMMANDS
                    .iter()
                    .map(|c| c.name)
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
            .try_("sealedoff help"))
        }
    }
}
