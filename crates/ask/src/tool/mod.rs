// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Runs `sealedoff-ask`: works out what it was asked to do, and prints or returns the answer.
//!
//! The tool is used in two ways: as a command in a shell, one request each time, or as an
//! assistant's tools over the Model Context Protocol (`sealedoff-ask mcp`). It decides nothing and
//! keeps nothing. The app checks every request again, and the user lets each connection in with
//! Touch ID.
//!
//! How it works:
//! 1. [`main`] takes away the program's own rights, then [`run`] looks at the first argument.
//! 2. `guide`, `status`, `explain`, `help` and `schema` are answered here, without a connection.
//! 3. `show`, `plan`, `do` and `ask` become a request, which [`answer`] checks against the table,
//!    sends to the app and answers with one JSON document.
//!
//! The files beside this one:
//! - `link.rs`: the connection to the app, and the check that it is the app.
//! - `mcp.rs`: the tool as an assistant's tools, over standard input and output.
//! - `shell.rs`: a typed command, turned into a request.
//! - `shut_in.rs`: the sandbox the tool puts itself into.
//!
//! Where it fits:
//! - Called by `../main.rs`.
//! - The table of what can be shown and changed, the texts made from it and the codes of refusals
//!   are in `crates/control`, which the app reads too. The app's end is
//!   `crates/host/src/control/`.
mod link;
mod mcp;
mod shell;
mod shut_in;

use link::Link;
use sealedoff_control::table::{Change, CHANGES};
use sealedoff_control::wire::{self, Request, Verb};
use sealedoff_control::{changes, say, show, Code, Refusal};
use serde_json::{json, Value};
use std::os::unix::net::UnixStream;

/// What is kept between two requests of the same assistant. A command in a shell has one for its
/// single request.
#[derive(Default)]
pub struct Session {
    /// The connection to the app. It is made by the first request that needs it, and `None` again
    /// once it has ended.
    link: Option<Link>,
    /// Whether this is a command in a shell, whose connection ends after one request.
    once: bool,
}

/// Returns the guide for assistants: `GUIDE.md`, with its tables filled in from the table in
/// `crates/control`.
fn guide() -> String {
    include_str!("../../GUIDE.md")
        .replace("{{changes}}", say::changes_table().trim_end())
        .replace("{{choices}}", say::choices_table().trim_end())
        .replace("{{settings}}", say::settings_table().trim_end())
        .replace("{{shows}}", say::shows_table().trim_end())
        .replace("{{window}}", say::window_table().trim_end())
        .replace("{{codes}}", say::codes_table().trim_end())
}

/// Returns what the refusal code `code` means and what to do next, or a refusal that lists every
/// code.
fn explain(code: &str) -> Value {
    match Code::parse(code) {
        Some(c) => wire::ok(
            json!({"code": c.as_str(), "says": c.says(), "next": c.next(), "again": c.again()}),
        ),
        None => wire::refused(&[Refusal::from(Code::WrongValue)
            .field("code")
            .choose(Code::ALL.iter().map(|c| c.as_str()))]),
    }
}

/// Returns whether the app can be reached, and if not, why and what to do. `connected` says whether
/// this session has a connection. The user is not asked for anything.
fn status(connected: bool) -> Value {
    let open = link::listening();
    let word = link::word();
    let refusal = match (open, word) {
        (true, _) => None,
        (false, Some("off")) => Some(Code::Off),
        (false, Some("terms")) => Some(Code::Terms),
        (false, Some("first-run")) => Some(Code::FirstRun),
        (false, Some("no-touch-id")) => Some(Code::NoTouchId),
        _ => Some(Code::NotOpen),
    };
    let mut v = json!({"ready": open, "connected": connected && open});
    if let Some(o) = v.as_object_mut() {
        match refusal {
            Some(c) => {
                o.insert("code".into(), c.as_str().into());
                o.insert("says".into(), c.says().into());
                o.insert("next".into(), c.next().into());
            }
            // Not connected yet: the assistant should warn the user before Touch ID is asked for.
            None if !connected => {
                o.insert("next".into(), "The first show, plan, do or ask connects, and asks the person for Touch ID. Tell them before you call it.".into());
            }
            None => {}
        }
    }
    wire::ok(v)
}

/// Answers `guide`, `status` and `explain`, which need no connection and so no Touch ID. Returns
/// `None` for any other name.
fn no_connection(name: &str, with: &Value, s: &Session) -> Option<Value> {
    Some(match name {
        "guide" => wire::ok(json!({"guide": guide()})),
        "status" => status(s.link.is_some()),
        "explain" => explain(with.get("code").and_then(Value::as_str).unwrap_or("")),
        _ => return None,
    })
}

/// Opens the Space file at `path` to read it, with this program's own rights.
///
/// Fails unless the path begins with `/` and names an ordinary file. The refusal names change 1,
/// because a Space file is always offered in a list of its own.
fn open_file(path: &str) -> Result<std::fs::File, Refusal> {
    use std::os::unix::fs::OpenOptionsExt;
    let not = || Refusal::from(Code::NoFile).at(1).field("file");
    if !path.starts_with('/') {
        return Err(not());
    }
    let f = std::fs::OpenOptions::new()
        .read(true)
        // Without this flag, opening a named pipe would wait for a program at its other end.
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .map_err(|_| not())?;
    let ordinary = f.metadata().is_ok_and(|m| m.is_file());
    ordinary.then_some(f).ok_or_else(not)
}

/// Answers one request that needs the app: checks it, connects if there is no connection yet, sends
/// it and waits.
///
/// Everything the table can find wrong is refused before the app is reached, so a mistake never
/// costs the user a Touch ID. `hand` is given a second handle on the connection before the wait
/// begins, so that another thread can end it. `meanwhile` is called every few seconds during the
/// wait. Returns the document for the assistant, whether it is an answer or a refusal.
fn answer(
    verb: Verb,
    with: &Value,
    session: &mut Session,
    hand: &mut dyn FnMut(Option<UnixStream>),
    meanwhile: &mut dyn FnMut(),
) -> Value {
    let checked = match verb {
        Verb::Show => show(with).map(|_| ()),
        _ => changes(with).map(|_| ()),
    };
    if let Err(all) = checked {
        return wire::refused(&all);
    }
    // A Space file is opened here and handed over open. Its path is replaced, so the app never
    // learns it.
    let mut with = with.clone();
    let mut file = None;
    if let Some(path) = wire::file_in(&with).filter(|_| verb != Verb::Show) {
        match open_file(path) {
            Ok(f) => file = Some(f),
            Err(r) => return wire::refused(&[r]),
        }
        if let Some(p) = with.pointer_mut("/changes/0/file") {
            *p = json!(wire::HANDED_OVER);
        }
    }
    // Connect at the first request that gets this far.
    if session.link.is_none() {
        match Link::open(session.once) {
            Ok(l) => session.link = Some(l),
            Err(r) => return wire::refused(&[r]),
        }
    }
    let Some(l) = session.link.as_mut() else {
        return wire::refused(&[Code::Ended.into()]);
    };
    hand(l.hand());
    let out = l.ask(&Request { verb, with }, file.as_ref(), meanwhile);
    match out {
        Ok(v) => {
            // A code that begins with `AS-1` is about the connection itself, so this one is given
            // up and the next request makes a new one. The same goes for any refusal that came
            // before the user let the connection in.
            let ended = v
                .pointer("/refused/0/code")
                .and_then(Value::as_str)
                .is_some_and(|c| c.starts_with("AS-1"));
            if ended || !l.heard() {
                session.link = None;
            }
            v
        }
        Err(r) => {
            session.link = None;
            wire::refused(&[r])
        }
    }
}

/// Returns the text of `sealedoff-ask help`: the commands, and the names of all changes.
fn usage() -> String {
    let mut s = String::from(
        "sealedoff-ask: look at SealedOff's Spaces on this Mac and change them, with its person's leave

  sealedoff-ask guide                    start here: the whole guide
  sealedoff-ask status                   whether SealedOff can be reached; asks for nothing
  sealedoff-ask show <what> [...]        look at one thing
  sealedoff-ask plan <change> [...]      what a change would do; changes nothing
  sealedoff-ask do <change> [...]        make a change that needs no yes
  sealedoff-ask ask <change> [...]       ask the person on the Mac's screen, then make it
  sealedoff-ask explain <code>           what a refusal's code means
  sealedoff-ask help <change>            a change's fields
  sealedoff-ask schema                   the JSON schema of what show and the changes take
  sealedoff-ask mcp                      the same as an assistant's tools, over standard input

plan, do and ask also take a list: '{\"changes\": [...]}', or - to read it from standard input.
Each command that reaches SealedOff asks the person for Touch ID.
Answers are JSON. Exit codes: 0 done, 1 refused or the answer is no, 2 not run as given.

changes:
",
    );
    for c in CHANGES {
        s.push_str(&format!("  {}\n", c.name));
    }
    s
}

/// Prints the answer `v` and returns the program's exit code: 0 for done, 1 for refused, 2 for a
/// request that was not made as it should be.
fn print(v: &Value) -> i32 {
    println!("{v}");
    if v.get("ok") == Some(&Value::Bool(true)) {
        return 0;
    }
    // Codes that begin with `AS-3` are about the form of the request, so they give 2. The one
    // exception is a change that only the user can make: nothing is wrong with how it was asked
    // for.
    let form = v
        .pointer("/refused/0/code")
        .and_then(Value::as_str)
        .is_some_and(|c| c.starts_with("AS-3") && c != Code::WindowOnly.as_str());
    if form {
        2
    } else {
        1
    }
}

/// Runs the one command in `args` and returns the program's exit code.
fn run(args: &[String]) -> i32 {
    let rest = args.get(1..).unwrap_or_default();
    // These commands take nothing, so a word after one of them is a mistake.
    if let (Some("guide" | "schema" | "status" | "mcp"), Some(more)) =
        (args.first().map(String::as_str), rest.first())
    {
        return print(&wire::refused(&[Refusal::unknown(more)]));
    }
    // First the commands that are answered here. What is left after them is one of the four verbs.
    let verb = match args.first().map(String::as_str) {
        None | Some("help" | "--help" | "-h") => {
            match rest.first() {
                None => print!("{}", usage()),
                Some(name) if Verb::parse(name).is_some() => print!("{}", usage()),
                Some(name) => match Change::find(name) {
                    Some(c) => print!("{}", say::help(c)),
                    None => {
                        let mut r = Refusal::from(Code::NoSuchChange)
                            .choose(CHANGES.iter().map(|c| c.name));
                        r.meant =
                            sealedoff_control::parse::nearest(name, CHANGES.iter().map(|c| c.name))
                                .map(Into::into);
                        return print(&wire::refused(&[r]));
                    }
                },
            }
            return 0;
        }
        Some("--version" | "-V") => {
            println!("sealedoff-ask {}", env!("CARGO_PKG_VERSION"));
            return 0;
        }
        Some("guide") => {
            println!("{}", guide());
            return 0;
        }
        Some("schema") => {
            println!(
                "{}",
                json!({"show": say::show_schema(), "changes": say::changes_schema()})
            );
            return 0;
        }
        Some("status") => return print(&status(false)),
        Some("explain") => return print(&explain(rest.first().map_or("", String::as_str))),
        Some("mcp") => {
            mcp::serve();
            return 0;
        }
        Some(v) => match Verb::parse(v) {
            Some(v) => v,
            None => {
                let verbs = [
                    "show", "plan", "do", "ask", "guide", "status", "explain", "help", "schema",
                    "mcp",
                ];
                let mut r = Refusal::from(Code::NotUnderstood).choose(verbs);
                r.meant = sealedoff_control::parse::nearest(v, verbs.into_iter()).map(Into::into);
                // The first word may be a change without its verb, as in `sealedoff-ask set-space
                // …`.
                if Change::find(v).is_some() {
                    r.meant = Some(format!("plan {v}"));
                }
                return print(&wire::refused(&[r]));
            }
        },
    };
    // One of the four verbs: turn the words into a request, send it, and print the answer.
    let mut session = Session {
        once: true,
        ..Default::default()
    };
    let with = match verb {
        Verb::Show => shell::show(rest),
        _ => shell::changes(rest, &mut std::io::stdin().lock()),
    };
    match with {
        Ok(w) => print(&answer(verb, &w, &mut session, &mut |_| (), &mut || ())),
        Err(r) => print(&wire::refused(&[r])),
    }
}

/// Runs the program: takes away the rights it does not need, runs the one command it was given, and
/// exits with that command's code.
pub fn main() {
    if !shut_in::shut_in() {
        // Nothing is written to a socket that leads to another program, which could take this one
        // for the program it expects there.
        if !shut_in::leads_elsewhere(2) {
            eprintln!("sealedoff-ask: macOS did not close this program off, so it does nothing");
        }
        std::process::exit(2);
    }
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    std::process::exit(run(&args));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every table is filled in, the limits and names are those of the table, and every example in
    /// the guide is a request that the table accepts.
    #[test]
    fn the_guide_is_whole() {
        let g = guide();
        assert!(!g.contains("{{"), "a table is missing");
        use sealedoff_control::table::{MAX_CHANGES, MAX_WEBSITES};
        let most = format!("At most {MAX_CHANGES} changes and {MAX_WEBSITES} websites in a list");
        assert!(g.contains(&most), "{most}");
        for c in CHANGES {
            assert!(g.contains(&format!("`{}`", c.name)), "{}", c.name);
        }
        // Commands and JSON lists are tried. Examples with placeholders are skipped.
        let mut examples = 0;
        for line in g.lines().map(str::trim) {
            if let Some(rest) = line.strip_prefix("sealedoff-ask ") {
                let args: Vec<String> = rest.split_whitespace().map(Into::into).collect();
                if rest.contains(['<', '\'', '…']) {
                    continue;
                }
                let (verb, rest) = args.split_first().unwrap();
                match Verb::parse(verb) {
                    Some(Verb::Show) => {
                        assert!(show(&shell::show(rest).unwrap()).is_ok(), "{line}")
                    }
                    Some(_) => {
                        let v = shell::changes(rest, &mut std::io::empty()).unwrap();
                        assert!(changes(&v).is_ok(), "{line}");
                    }
                    None => {}
                }
                examples += 1;
            }
            if line.starts_with("{\"changes\"") {
                let v: Value = serde_json::from_str(line).unwrap();
                assert!(changes(&v).is_ok(), "{line}: {:?}", changes(&v));
                examples += 1;
            }
        }
        assert!(examples >= 6);
    }

    /// A Space file must be given by its whole path, and must be an ordinary file.
    #[test]
    fn a_path_is_whole_and_an_ordinary_file() {
        for bad in ["here.sealedoff", "/dev/null", "/tmp", "/no/such"] {
            assert!(open_file(bad).unwrap_err().is(Code::NoFile), "{bad}");
        }
        let f = tempfile::NamedTempFile::new().unwrap();
        assert!(open_file(f.path().to_str().unwrap()).is_ok());
    }
}
