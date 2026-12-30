// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Runs `sealedoff`, the command-line tool with which makers create, check and sign Space files.
//!
//! A Space file describes a Space that other people can add to SealedOff. The tool packs a folder
//! into such a file, checks it against every rule the app applies, signs it with the maker's key,
//! and shows what the user will read before adding it. It needs neither a Mac nor SealedOff, and it
//! never opens a Space.
//!
//! How it works:
//! 1. `args.rs` reads the command line. A switch or a word that the command does not take is an
//!    error.
//! 2. `commands/mod.rs` runs the command.
//! 3. A command that succeeds prints its result itself. For one that fails, `main` prints the error
//!    and what to try next, and exits with the error's code.
//!
//! The exit code is 0 when the command is done, 1 when a rule is broken or the answer is no, and 2
//! when the command could not be run as it was given.
//!
//! The files beside this one:
//! - `args.rs`: the command line, the password and the maker's key.
//! - `table.rs`: every command with its switches and its help.
//! - `commands/`: what each command does.
//! - `files.rs`: reading and writing folders and Space files.
//! - `say.rs`: output as text or JSON, and errors.
//!
//! Where it fits:
//! - The format and its rules are in `crates/spacefile`, which the engine uses too, so the tool and
//!   the app accept the same files.
//! - `GUIDE.md` explains the tool to makers, and `tests/maker.rs` runs it as they do.

// `schema` in `commands/about.rs` lists every field of the card in one `json!`,
// which is deeper than the default limit.
#![recursion_limit = "256"]

mod args;
mod commands;
mod files;
mod say;
mod table;

use args::args;
use commands::run;
use say::{json, JSON};

/// Runs the command on the command line, prints an error if there is one, and exits with its code.
fn main() {
    // Rust ignores SIGPIPE, so printing to a closed pipe would panic. With the default action,
    // `sealedoff schema | head` simply ends.
    // SAFETY: no other thread runs yet, and the default action needs no handler.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    let raw: Vec<String> = std::env::args().skip(1).collect();
    // Errors in the command line itself have to be printed as JSON too, so this is set first.
    JSON.store(
        raw.iter().any(|a| a == "--json"),
        std::sync::atomic::Ordering::Relaxed,
    );
    let code = match args(raw).and_then(run) {
        Ok(()) => 0,
        Err(f) => {
            if json() {
                if !f.says.is_empty() || !f.refused.is_empty() {
                    let mut v = serde_json::json!({ "ok": false });
                    if f.refused.is_empty() {
                        v["error"] = serde_json::json!({ "kind": f.kind, "says": f.says });
                    } else {
                        v["refused"] = f.refused.into();
                    }
                    v["try"] = serde_json::json!(f.try_);
                    println!("{v}");
                }
            } else if !f.says.is_empty() {
                eprintln!("{}", f.says);
                if let Some(t) = &f.try_ {
                    eprintln!("More: `{t}`");
                }
            }
            f.code
        }
    };
    std::process::exit(code);
}
