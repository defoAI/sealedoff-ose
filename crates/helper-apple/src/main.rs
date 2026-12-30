// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes and deletes the macOS users of Spaces: the program `sealedoff-helper`.
//!
//! It is a tool for developers. The app neither ships nor calls it.
//!
//! How it works:
//! 1. `sealedoff-helper create-user <space-id>` prints the commands that would make the user, and
//!    `delete-user <space-id>` those that would delete it. Nothing is changed.
//! 2. With `--apply` the commands are run, for which the program must be root.
//! 3. If making a user fails partway, what was made is removed again.
//!
//! Where it fits:
//! - Run by hand, before the developer's CLI is run as root.
//! - The commands are planned in `lib.rs`, which also says what the users are for.

use sealedoff_helper_apple::*;
use std::process::{Command, ExitCode};

/// Returns a command for the program at the full path `program`, without the caller's environment.
fn command(program: &str) -> Command {
    let mut c = Command::new(program);
    c.env_clear().current_dir("/");
    c
}

/// Returns what `dscl . -list` prints for `args`. Fails if it can't be run or reports an error.
fn list(args: &[&str]) -> Result<String, String> {
    let out = command(DSCL)
        .args([".", "-list"])
        .args(args)
        .output()
        .map_err(|e| format!("cannot run {DSCL}: {e}"))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        return Err(format!("cannot list {}: {}", args.join(" "), why.trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Reads the Mac's users and groups. A failure must not look like an empty directory: a new user
/// could then get an id that is taken.
fn directory() -> Result<Directory, String> {
    Ok(Directory {
        users: Directory::parse_users(&list(&["/Users", "UniqueID"])?),
        group_exists: Directory::has_group(&list(&["/Groups"])?),
    })
}

/// Runs one planned command. Prints it if it fails, and returns whether it succeeded.
fn run(cmd: &[String]) -> bool {
    let ok = command(&cmd[0])
        .args(&cmd[1..])
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        eprintln!("sealedoff-helper: failed: {}", cmd.join(" "));
    }
    ok
}

/// Reads the arguments, plans the commands, and prints or runs them.
fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let apply = args.iter().any(|a| a == "--apply");
    let (cmd, id) = match (args.first().map(String::as_str), args.get(1)) {
        (Some(c @ ("create-user" | "delete-user")), Some(id)) => (c, id.as_str()),
        _ => {
            eprintln!("usage: sealedoff-helper create-user|delete-user <space-id> [--apply]");
            return ExitCode::from(2);
        }
    };
    // Plan the commands for what the Mac has now.
    let dir = match directory() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("sealedoff-helper: {e}");
            return ExitCode::FAILURE;
        }
    };
    let plan = match cmd {
        "create-user" => plan_create(id, &dir).map(|(name, uid, cmds)| {
            println!("# {name} uid {uid}");
            cmds
        }),
        _ => plan_delete(id, &dir),
    };
    let cmds = match plan {
        Ok(c) => c,
        Err(e) => {
            eprintln!("sealedoff-helper: {e}");
            return ExitCode::FAILURE;
        }
    };
    // Without `--apply` the commands are only printed.
    if !apply {
        for c in &cmds {
            println!("{}", c.join(" "));
        }
        println!("# dry run: nothing was changed (pass --apply as root)");
        return ExitCode::SUCCESS;
    }
    // SAFETY: the call takes nothing, touches no memory and cannot fail.
    if unsafe { libc::geteuid() } != 0 {
        eprintln!("sealedoff-helper: --apply needs root");
        return ExitCode::FAILURE;
    }
    // Run the commands up to the first that fails.
    if cmds.iter().all(|c| run(c)) {
        return ExitCode::SUCCESS;
    }
    if cmd == "create-user" {
        // Every undo command is run, whichever step failed. One that finds nothing to delete
        // changes nothing.
        for c in undo_create(id, &dir).unwrap_or_default() {
            run(&c);
        }
    }
    ExitCode::FAILURE
}
