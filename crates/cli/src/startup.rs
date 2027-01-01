// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The command `startup`: a Space's start-up script, set, allowed, tried and read.
//!
//! A start-up script is a folder whose file `run` is run as root inside a Space at each start,
//! before the apps open. Whoever writes one has to see that it works, and see why when it does not.
//! So every step is a command here, and `try` does the whole of it on a real Space: it starts the
//! Space, runs the script, runs the folder's `check` as the Space's ordinary user, prints what both
//! said as it comes, and ends with 0 only if both did.
//!
//! How it works:
//! 1. `set` reads a folder from this Mac and hands it to the engine, which keeps it. `allow` is the
//!    yes of the Space's owner; this tool is the developer's own, so the command is the yes.
//! 2. [`run_in`] sends the folder to a Space that has just started, runs the script and keeps how it
//!    went. `show.rs` calls it too, so that a window opens on a Space that is set up.
//! 3. `log` prints what the last runs printed.
//!
//! Where it fits:
//! - Called by [`crate::run`] for `startup`. The engine's side is `crates/engine/src/startup.rs`.
//! - `scripts/startup-test.sh` is a test made of these commands.

use crate::file::Ended;
use crate::guest::session;
use crate::{Args, Done, Error};
use sealedoff_engine::session::{Session, StartupSaid};
use sealedoff_engine::startup::{state_word, what_word, Ran, StartupFile};
use sealedoff_engine::SpaceManager;
use sealedoff_protocol::{HostMsg, StartupState, StartupWhat, ABILITY_STARTUP};
use std::io::Write;
use std::path::Path;
use std::time::{Duration, Instant};

/// What `startup help` prints.
const HELP: &str = "\
sealedoff-dev --state <folder> [backend] startup <space> [command]: a Space's start-up script

  startup <space>                        whether it has one, whether it may run, and the last run
  startup <space> set <folder> [--names a.example,b.example]
                                         take the folder as its script; it is off afterwards
  startup <space> allow | off | remove   let it run; no longer; take it out of the Space
  startup <space> try [--within <s>] [--check-within <s>] [--no-check] [--keep <s>]
                                         start the Space, run the script and then its check, and
                                         print what they say as it comes
  startup <space> log [script|check] [--run <n>]
                                         what a run printed: the last one, or the n-th before it

  --json   one JSON document on standard output, and nothing else there

The folder holds a file `run`, which is run as root each time the Space starts, before its apps
open. It may hold a file `check`, which `try` runs as the Space's ordinary user afterwards: it is
how the script's writer says what has to work. Both must be files that can be run. Everything else
in the folder is there for them, in the folder they are started in.

`--names` are names that are the Space's own. SealedOff never looks them up for the Space and lets
nothing out to them, with the script on, off or failed; the script makes them mean the Space.

Exit codes: 0 done, and for `try` the script and the check ended with 0; 1 one of them did not, or
the script may not run; 2 the command could not be run as given.
`try` and `show` need the real backend, as every command that starts a Space.
";

/// Runs the command `startup`.
pub fn startup(m: &mut SpaceManager, args: Args) -> Done {
    if matches!(args.word(1), None | Some("help")) {
        print!("{HELP}");
        return Ok(());
    }
    let id = args.space()?.to_string();
    let words = args.rest(3);
    let json = args.rest(2).iter().any(|w| w == "--json");
    let flag = |name: &str| {
        let at = words.iter().position(|w| w == name)?;
        words.get(at + 1).cloned()
    };
    let seconds = |name: &str, or: u32| -> Result<u32, Error> {
        Ok(flag(name).map(|s| s.parse()).transpose()?.unwrap_or(or))
    };
    match args.word(2).filter(|w| *w != "--json") {
        None => state(m, &id, json),
        Some("set") => {
            let folder = args.word(3).ok_or("which folder?")?;
            let names: Vec<String> = flag("--names")
                .map(|n| n.split(',').map(str::to_string).collect())
                .unwrap_or_default();
            let kept = m.set_startup(&id, read_folder(Path::new(folder))?, &names)?;
            say(
                json,
                serde_json::json!({ "ok": true, "space": id, "startup": kept }),
                &format!(
                    "{id}: took {} files, {} bytes{}; it is off until `startup {id} allow`",
                    kept.files,
                    kept.bytes,
                    match kept.names.as_slice() {
                        [] => String::new(),
                        names => format!(", and {} as its own", names.join(", ")),
                    }
                ),
            )
        }
        Some("allow") => {
            m.allow_startup(&id)?;
            say(
                json,
                serde_json::json!({ "ok": true, "space": id, "allowed": true }),
                &format!("{id}: its start-up script runs as root at each start from now on"),
            )
        }
        Some("off") => {
            m.stop_startup(&id)?;
            say(
                json,
                serde_json::json!({ "ok": true, "space": id, "allowed": false }),
                &format!("{id}: its start-up script no longer runs"),
            )
        }
        Some("remove") => {
            m.remove_startup(&id)?;
            say(
                json,
                serde_json::json!({ "ok": true, "space": id }),
                &format!("{id}: has no start-up script now"),
            )
        }
        Some("log") => {
            let what = words
                .iter()
                .map(String::as_str)
                .find(|w| ["script", "check"].contains(w));
            let back: usize = flag("--run").map(|s| s.parse()).transpose()?.unwrap_or(0);
            log(
                m,
                &id,
                what.or(args.word(3).filter(|w| ["script", "check"].contains(w))),
                back,
                json,
            )
        }
        Some("try") => {
            let all = args.rest(3);
            let has = |w: &str| all.iter().any(|x| x == w);
            let opts = Try {
                within: seconds("--within", 180)?,
                check_within: seconds("--check-within", 120)?,
                check: !has("--no-check"),
                keep: seconds("--keep", 0)?,
                json,
            };
            try_it(m, &id, &opts)
        }
        Some(other) => Err(Box::new(Ended {
            code: 2,
            says: format!("no such command: startup <space> {other}. `startup help` lists them."),
        })),
    }
}

/// Prints `json` as one document, or `text` for a person.
fn say(json: bool, doc: serde_json::Value, text: &str) -> Done {
    if json {
        println!("{doc}");
    } else {
        println!("{text}");
    }
    Ok(())
}

/// Reads the files of `folder` on this Mac as a start-up folder. A file that can be run stays one.
/// Links are refused: the folder has to be whole by itself.
fn read_folder(folder: &Path) -> Result<Vec<StartupFile>, Error> {
    use std::os::unix::fs::PermissionsExt;
    // What a Mac or an editor leaves in a folder and no script means.
    const NOT_ITS: &[&str] = &[".DS_Store", "__pycache__", ".git"];
    fn walk(root: &Path, dir: &Path, out: &mut Vec<StartupFile>) -> Result<(), Error> {
        for entry in std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let entry = entry?;
            let (path, kind) = (entry.path(), entry.file_type()?);
            if NOT_ITS.iter().any(|n| entry.file_name() == *n) {
                continue;
            }
            if kind.is_dir() {
                walk(root, &path, out)?;
            } else if kind.is_file() {
                let can_run = entry.metadata()?.permissions().mode() & 0o111 != 0;
                let rel = path
                    .strip_prefix(root)?
                    .to_str()
                    .ok_or("a name that is no text")?;
                out.push(StartupFile {
                    path: rel.to_string(),
                    mode: if can_run { 0o755 } else { 0o644 },
                    data: std::fs::read(&path)?,
                });
            } else {
                return Err(format!("{}: only files and folders, no links", path.display()).into());
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(folder, folder, &mut out)?;
    Ok(out)
}

/// Prints whether Space `id` has a script, whether it may run, and how its last run went.
fn state(m: &SpaceManager, id: &str, json: bool) -> Done {
    let kept = m.startup(id)?.cloned();
    let runs = m.startup_runs(id);
    let last = |what: StartupWhat| runs.iter().rev().find(|r| r.what == what_word(what));
    if json {
        let brief = |r: &Ran| serde_json::json!({ "at": r.at, "state": r.state, "exit": r.exit, "seconds": r.seconds, "ok": r.ok() });
        println!(
            "{}",
            serde_json::json!({
                "ok": true,
                "space": id,
                "startup": kept,
                "may_run": kept.as_ref().is_some_and(|k| k.may_run()),
                "script": last(StartupWhat::Script).map(brief),
                "check": last(StartupWhat::Check).map(brief),
            })
        );
        return Ok(());
    }
    let Some(kept) = kept else {
        println!("{id}: no start-up script");
        return Ok(());
    };
    println!(
        "{id}: a start-up script of {} files, {} bytes, {}{}",
        kept.files,
        kept.bytes,
        if kept.may_run() {
            "runs as root at each start"
        } else {
            "off"
        },
        if kept.check { ", with a check" } else { "" },
    );
    if !kept.names.is_empty() {
        println!(
            "  its own names, never looked up for it: {}",
            kept.names.join(", ")
        );
    }
    for what in [StartupWhat::Script, StartupWhat::Check] {
        if let Some(r) = last(what) {
            println!("  last {}: {}", what_word(what), went(r));
        }
    }
    Ok(())
}

/// Returns how a run went, in a few words.
fn went(r: &Ran) -> String {
    let how = match r.state.as_str() {
        "ended" if r.exit == 0 => "ended well".to_string(),
        "ended" => format!("ended with {}", r.exit),
        "timedOut" => "took too long and was ended".to_string(),
        "notStarted" => "could not be started".to_string(),
        other => other.to_string(),
    };
    format!("{how} after {} s", r.seconds)
}

/// Prints what a run in Space `id` printed: the last one of `what`, or the one `back` before it.
fn log(m: &SpaceManager, id: &str, what: Option<&str>, back: usize, json: bool) -> Done {
    let runs = m.startup_runs(id);
    let of: Vec<&Ran> = runs
        .iter()
        .rev()
        .filter(|r| what.is_none_or(|w| r.what == w))
        .collect();
    let Some(r) = of.get(back) else {
        return Err(Box::new(Ended {
            code: 1,
            says: format!("{id}: nothing is kept of such a run. `startup {id} try` runs it."),
        }));
    };
    if json {
        println!(
            "{}",
            serde_json::json!({ "ok": r.ok(), "space": id, "run": r })
        );
    } else {
        eprintln!(
            "{id}: the {} {}{}",
            r.what,
            went(r),
            if r.cut {
                "; it printed more than is kept"
            } else {
                ""
            }
        );
        print!("{}", r.output);
    }
    if r.ok() {
        Ok(())
    } else {
        Err(Box::new(Ended {
            code: 1,
            says: String::new(),
        }))
    }
}

/// Returns what is kept of a run: when it began, how it went and what it printed.
fn ran(what: StartupWhat, said: &StartupSaid) -> Ran {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    Ran {
        at: now.saturating_sub(said.seconds.into()),
        what: what_word(what).into(),
        state: state_word(said.state).into(),
        exit: said.exit,
        seconds: said.seconds,
        output: String::from_utf8_lossy(&said.output).into_owned(),
        cut: said.cut,
    }
}

/// Hands the start-up folder of Space `id`, which has just started and been told its services, to
/// its agent, runs the script and keeps how it went. `printed` gets what the script prints as it
/// comes. Returns `None` for a Space that has no script, or whose script is off.
pub fn run_in(
    m: &mut SpaceManager,
    session: &mut Session,
    id: &str,
    within: u32,
    printed: impl FnMut(&[u8]),
) -> Result<Option<Ran>, Error> {
    let Some(files) = m.startup_folder(id)? else {
        return Ok(None);
    };
    if !session.can(ABILITY_STARTUP)? {
        return Err(format!(
            "{id} runs an older system that knows no start-up scripts: build its template again"
        )
        .into());
    }
    session.startup_send(&files)?;
    let said = session.startup_run(StartupWhat::Script, within, printed)?;
    let ran = ran(StartupWhat::Script, &said);
    m.startup_ran(id, ran.clone())?;
    Ok(Some(ran))
}

/// What `try` was asked for.
struct Try {
    within: u32,
    check_within: u32,
    check: bool,
    /// How long the Space stays open afterwards, in seconds, to look into it.
    keep: u32,
    json: bool,
}

/// Starts Space `id`, runs its script and its check, prints what they say, and closes the Space.
fn try_it(m: &mut SpaceManager, id: &str, opts: &Try) -> Done {
    let kept = m
        .startup(id)?
        .cloned()
        .ok_or_else(|| format!("{id} has no start-up script: `startup {id} set <folder>`"))?;
    if !kept.may_run() {
        return Err(Box::new(Ended {
            code: 1,
            says: format!("{id}: its start-up script is off. `startup {id} allow` lets it run."),
        }));
    }
    // What a run prints goes to standard error as it comes, so that standard output stays one
    // document with --json, and a person sees where a script hangs.
    let live = |what: &'static str| {
        let mut at_start = true;
        move |bytes: &[u8]| {
            let mut err = std::io::stderr().lock();
            for line in bytes.split_inclusive(|b| *b == b'\n') {
                if at_start {
                    let _ = write!(err, "{what:>6} | ");
                }
                let _ = err.write_all(line);
                at_start = line.ends_with(b"\n");
            }
        }
    };
    let began = Instant::now();
    m.start(id)?;
    let mut s = session(m, id)?;
    if let Some(language) = m.language_message(id) {
        s.send(&language)?;
    }
    // The Space is told its services first: from then on its kernel takes no more parts, and only
    // then does its agent run anything as root.
    if s.can(sealedoff_protocol::ABILITY_SERVICES)? {
        s.send(&m.services_message(id))?;
    }
    let booted = began.elapsed();
    let script = run_in(m, &mut s, id, opts.within, live("script"));
    let script = match script {
        Ok(ran) => ran.expect("checked above that it may run"),
        Err(e) => {
            let _ = m.lock(id);
            return Err(e);
        }
    };
    let mut check = None;
    if opts.check && kept.check && script.ok() {
        let said = s.startup_run(StartupWhat::Check, opts.check_within, live("check"))?;
        let r = ran(StartupWhat::Check, &said);
        m.startup_ran(id, r.clone())?;
        check = Some(r);
    }
    if opts.keep > 0 {
        eprintln!("{id} stays open for {} s", opts.keep);
        std::thread::sleep(Duration::from_secs(opts.keep.into()));
    }
    // Closed as the app closes one, so that what the script started is asked to end.
    let asked = Instant::now();
    s.send(&HostMsg::Shutdown)?;
    while m.state(id) == sealedoff_hypervisor::VmState::Running
        && asked.elapsed() < Duration::from_secs(12)
    {
        std::thread::sleep(Duration::from_millis(50));
    }
    let clean = m.state(id) != sealedoff_hypervisor::VmState::Running;
    m.ended_by_itself(id, clean);
    m.lock(id)?;
    let ok = script.ok() && check.as_ref().is_none_or(Ran::ok);
    if opts.json {
        println!(
            "{}",
            serde_json::json!({
                "ok": ok,
                "space": id,
                "started_ms": booted.as_millis() as u64,
                "script": script,
                "check": check,
                "closed_by_itself": clean,
            })
        );
    } else {
        println!("{id}: started in {:.1} s", booted.as_secs_f64());
        println!("  script: {}", went(&script));
        match (&check, kept.check, opts.check) {
            (Some(c), ..) => println!("  check: {}", went(c)),
            (None, true, true) => println!("  check: not run, because the script did not end well"),
            (None, false, _) => println!("  check: the folder has none"),
            (None, true, false) => println!("  check: not asked for"),
        }
        if script.state == state_word(StartupState::NotStarted) {
            println!("  `startup {id} log` has what was said");
        }
    }
    if ok {
        Ok(())
    } else {
        Err(Box::new(Ended {
            code: 1,
            says: String::new(),
        }))
    }
}
