// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Reads the command line, the password of a Space file and the maker's secret key.
//!
//! The password and the secret key are never accepted on the command line, because other programs
//! on the computer can read that. The password is typed at a prompt or read from standard input or
//! an open file; the key is read from a file that only its owner can read, or from the environment.
//!
//! How it works:
//! 1. `args` finds the command and checks every switch against that command's entry in `table.rs`.
//! 2. A command asks `Args` for its words, its password and its key when it needs them.
//! 3. At a prompt the terminal shows nothing of what is typed. Its settings are put back
//!    afterwards, also when a signal ends the program.
//!
//! Where it fits:
//! - `main.rs` calls `args` first; every command in `commands/` gets the result.
//! - `table.rs` says which switches each command takes. Errors are made with the functions of
//!   `say.rs`.

use crate::say::{at, usage, Fail};
use crate::table::{Command, COMMANDS, EVERY};
use sealedoff_spacefile::mark::SecretKey;
use sealedoff_spacefile::seal::Cost;
use sealedoff_spacefile::source;
use std::cell::OnceCell;
use std::fs::File;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::path::PathBuf;
use std::sync::OnceLock;
use zeroize::Zeroizing;

/// The command line of one run: the command's words, its switches and their values.
#[derive(Default)]
pub(crate) struct Args {
    /// The command's name, followed by its other words, such as a folder or a file.
    pub(crate) words: Vec<String>,
    pub(crate) help: bool,
    pub(crate) replace: bool,
    /// The address of `--open`: the website that a new Space opens.
    pub(crate) open: Option<String>,
    /// Where the password comes from; `None` when no password was given.
    password: Option<Password>,
    /// The password once it has been read. Standard input holds it only once, but a command that
    /// opens two Space files needs it twice.
    read: OnceCell<Zeroizing<String>>,
    /// Whether `--strong` was given: a password that takes more work to try.
    strong: bool,
    /// Whether `--list` was given: show every entry of the Space file.
    pub(crate) list: bool,
    pub(crate) out: Option<PathBuf>,
    /// The file with the maker's secret key.
    key_file: Option<PathBuf>,
    /// The public key that `verify` compares the mark with.
    pub(crate) key: Option<String>,
    /// Files in which an older key hands on to a newer one.
    pub(crate) hand_over: Vec<PathBuf>,
    /// A copy of the file on the maker's website that lists the maker's keys.
    pub(crate) website_file: Option<PathBuf>,
    pub(crate) id: Option<String>,
    pub(crate) name: Option<String>,
    /// The new public key that `key rotate` hands on to.
    pub(crate) to: Option<String>,
    /// Public keys that the maker no longer uses.
    pub(crate) retired: Vec<String>,
}

/// Where the password of a Space file is read from.
enum Password {
    /// The user types it at the terminal.
    Prompt,
    /// It is the first line of standard input.
    Stdin,
    /// It is the first line of a file that is already open under this number.
    Fd(i32),
}

/// Returns whether `command` takes `switch`. For an unknown command it returns true, so that the
/// error is about the command and not about its switch.
fn takes(command: Option<&Command>, switch: &str) -> bool {
    EVERY.iter().any(|(s, _)| *s == switch) || command.is_none_or(|c| c.switches.contains(&switch))
}

/// Makes the error for a switch that `command` does not take: how the command is used if another
/// command knows the switch, or the most similar switch if none does.
fn not_taken(command: Option<&Command>, switch: &str) -> Fail {
    let mut known: Vec<&str> = EVERY.iter().map(|(s, _)| *s).collect();
    known.extend(COMMANDS.iter().flat_map(|c| c.switches));
    match command {
        // Another command takes this switch.
        Some(c) if known.contains(&switch) => usage(format!(
            "`sealedoff {}` has no switch {switch}. It is: sealedoff {}",
            c.name, c.form
        ))
        .try_(&format!("sealedoff help {}", c.name)),
        _ => {
            let near = source::nearest(switch, known.into_iter())
                .map(|k| format!(" Did you mean {k}?"))
                .unwrap_or_default();
            usage(format!("There is no switch {switch}.{near}")).try_("sealedoff help")
        }
    }
}

/// Returns the command in `raw`, which is the first word that does not begin with a hyphen; `None`
/// if there is no command of that name.
fn command_of(raw: &[String]) -> Option<&'static Command> {
    let word = raw.iter().find(|w| !w.starts_with('-'))?;
    COMMANDS.iter().find(|c| c.name == word)
}

/// Reads the whole command line. Fails on an unknown switch, on a switch without its value, and on
/// more words than the command takes, so that no mistake is silently ignored.
pub(crate) fn args(raw: Vec<String>) -> Result<Args, Fail> {
    let mut a = Args::default();
    let command = command_of(&raw);
    let mut it = raw.into_iter();
    // The words after `--retired` are its values, until the next switch.
    let mut retired = false;
    while let Some(w) = it.next() {
        if !w.starts_with('-') || w == "-" {
            if retired {
                a.retired.push(w);
            } else {
                a.words.push(w);
            }
            continue;
        }
        let name = match w.as_str() {
            "-h" => "--help",
            "-o" => "--out",
            w => w,
        };
        if !takes(command, name) {
            return Err(not_taken(command, &w));
        }
        let mut value = || it.next().ok_or_else(|| usage(format!("{w} needs a value")));
        retired = name == "--retired";
        match name {
            "--json" | "--retired" => {}
            "--help" => a.help = true,
            "--version" => a.words = vec!["version".into()],
            "--replace" => a.replace = true,
            "--open" => a.open = Some(value()?),
            "--strong" => a.strong = true,
            "--list" => a.list = true,
            "--password" => a.password = Some(Password::Prompt),
            "--password-stdin" => a.password = Some(Password::Stdin),
            "--password-fd" => {
                let n = value()?.parse().ok().filter(|n| *n > 2).ok_or_else(|| {
                    usage("--password-fd needs the number of a file opened for it: 3 or more. For standard input there is --password-stdin.")
                })?;
                a.password = Some(Password::Fd(n));
            }
            "--out" => a.out = Some(value()?.into()),
            "--key-file" => a.key_file = Some(value()?.into()),
            "--key" => a.key = Some(value()?),
            "--hand-over" => a.hand_over.push(value()?.into()),
            "--website-file" => a.website_file = Some(value()?.into()),
            "--id" => a.id = Some(value()?),
            "--name" => a.name = Some(value()?),
            "--to" => a.to = Some(value()?),
            _ => return Err(not_taken(command, &w)),
        }
    }
    // A word too many is a misunderstanding. It may be a password that was written after
    // `--password`, so the error does not repeat it.
    if let Some(c) = command.filter(|c| a.words.len().saturating_sub(1) > c.words) {
        let password = match a.password {
            Some(Password::Prompt) => " --password takes no value: it is typed at a prompt.",
            _ => "",
        };
        return Err(usage(format!(
            "`sealedoff {}` was given more than it takes.{password} It is: sealedoff {}",
            c.name, c.form
        ))
        .try_(&format!("sealedoff help {}", c.name)));
    }
    Ok(a)
}

/// The most bytes of a password that are read. It is far more than anyone types, and keeps a wrong
/// file from being read whole.
const MAX_PASSWORD: usize = 4096;

/// The terminal at which the password is typed, with the settings it had before.
struct Terminal {
    tty: File,
    before: libc::termios,
}

/// The terminal, opened once. It is never closed, because the signal handler may need it at any
/// time.
static TERMINAL: OnceLock<Terminal> = OnceLock::new();

/// Returns the terminal, opening it at the first call; `None` if the program has none.
fn terminal() -> Option<&'static Terminal> {
    if let Some(t) = TERMINAL.get() {
        return Some(t);
    }
    let tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .ok()?;
    // SAFETY: a `termios` holds only numbers, for which zero is a valid value.
    let mut before: libc::termios = unsafe { std::mem::zeroed() };
    // SAFETY: `tty` is open, and `before` is a valid place for the settings.
    if unsafe { libc::tcgetattr(tty.as_raw_fd(), &mut before) } != 0 {
        return None;
    }
    Some(TERMINAL.get_or_init(|| Terminal { tty, before }))
}

/// Handles a signal that ends the program during a prompt: puts the terminal's settings back and
/// lets the signal end the program as usual. Otherwise the user's shell would no longer show what
/// is typed.
extern "C" fn interrupted(signal: libc::c_int) {
    if let Some(t) = TERMINAL.get() {
        // SAFETY: `tcsetattr` is allowed in a signal handler, and the terminal is never closed.
        unsafe { libc::tcsetattr(t.tty.as_raw_fd(), libc::TCSANOW, &t.before) };
    }
    // SAFETY: both functions are allowed in a signal handler.
    unsafe {
        libc::signal(signal, libc::SIG_DFL);
        libc::raise(signal);
    }
}

/// The signals that can end the program during a prompt: Ctrl+C, a request to end, and a closed
/// terminal.
const ENDING_SIGNALS: [libc::c_int; 3] = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];

/// Keeps the terminal from showing what is typed for as long as it exists. Dropping it restores the
/// terminal and the signals.
struct Quiet(&'static Terminal);

impl Quiet {
    /// Installs the signal handler, then turns off the terminal's echo.
    fn begin(t: &'static Terminal) -> Quiet {
        for s in ENDING_SIGNALS {
            // SAFETY: `interrupted` calls only functions that are allowed in a signal handler.
            unsafe { libc::signal(s, interrupted as *const () as libc::sighandler_t) };
        }
        let mut quiet = t.before;
        quiet.c_lflag &= !libc::ECHO;
        // SAFETY: the terminal is never closed, and `quiet` is a copy of its own settings.
        unsafe { libc::tcsetattr(t.tty.as_raw_fd(), libc::TCSAFLUSH, &quiet) };
        Quiet(t)
    }
}

impl Drop for Quiet {
    fn drop(&mut self) {
        // SAFETY: the terminal is never closed, and `before` holds the settings it had.
        unsafe { libc::tcsetattr(self.0.tty.as_raw_fd(), libc::TCSAFLUSH, &self.0.before) };
        for s in ENDING_SIGNALS {
            // SAFETY: this restores the default action, which the signal had before.
            unsafe { libc::signal(s, libc::SIG_DFL) };
        }
    }
}

/// Shows the question `says` at the terminal and returns the line that the user types, without
/// showing it.
fn prompt(says: &str) -> Result<Zeroizing<String>, Fail> {
    let t = terminal().ok_or_else(|| {
        usage("There is no terminal to ask for the password on: give it with --password-stdin (its first line) or --password-fd <n>.")
    })?;
    let mut tty = &t.tty;
    let quiet = Quiet::begin(t);
    // If the question cannot be shown, the password can still be typed.
    let _ = tty.write_all(says.as_bytes());
    let line = first_line(&mut tty);
    drop(quiet);
    let _ = tty.write_all(b"\n");
    line
}

/// Returns the first line of `from` as a password. Fails if it is empty, too long or not text.
/// Every buffer on the way is wiped.
fn first_line(from: &mut impl Read) -> Result<Zeroizing<String>, Fail> {
    // The buffer has its full size from the start. If it grew, a copy of the password could stay
    // behind in memory.
    let mut line = Zeroizing::new(Vec::with_capacity(MAX_PASSWORD + 1));
    let mut b = Zeroizing::new([0u8; 1]);
    loop {
        match from.read(&mut *b) {
            Ok(1) if b[0] != b'\n' => line.push(b[0]),
            Ok(_) => break,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(usage(format!("The password could not be read: {e}."))),
        }
        if line.len() > MAX_PASSWORD {
            return Err(usage(format!(
                "The password is too long: at most {MAX_PASSWORD} bytes."
            )));
        }
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    let text = std::str::from_utf8(&line).map_err(|_| usage("The password is not text."))?;
    if text.is_empty() {
        return Err(usage(
            "The password is empty: with --password-stdin it is the first line of standard input.",
        ));
    }
    Ok(Zeroizing::new(text.to_string()))
}

impl Args {
    /// Returns the Space file's password, or `None` if none was given. It is read at the first call
    /// and remembered for the next ones.
    ///
    /// With `making`, the password is for a new Space file, and a prompt asks for it twice.
    pub(crate) fn password(&self, making: bool) -> Result<Option<&str>, Fail> {
        let Some(from) = &self.password else {
            return Ok(None);
        };
        if let Some(read) = self.read.get() {
            return Ok(Some(read));
        }
        let password = match from {
            Password::Stdin => first_line(&mut std::io::stdin())?,
            Password::Fd(n) => {
                // SAFETY: the caller opened this file for the tool to read the password from, and
                // nothing else here uses it. If it is not open, reading it fails.
                first_line(&mut unsafe { File::from_raw_fd(*n) })?
            }
            Password::Prompt => {
                let first = prompt("The Space file's password: ")?;
                if making && *prompt("Again: ")? != *first {
                    return Err(usage("The two passwords were not the same."));
                }
                first
            }
        };
        Ok(Some(self.read.get_or_init(|| password)))
    }

    /// Returns how much work it takes to try a password: more with `--strong`.
    pub(crate) fn cost(&self) -> Cost {
        if self.strong {
            Cost::Strong
        } else {
            Cost::Standard
        }
    }

    /// Returns the maker's secret key from `--key-file` or from `SEALEDOFF_MAKER_KEY`, or `None` if
    /// neither is given. Fails if others on this computer can read the key file.
    pub(crate) fn secret_key(&self) -> Result<Option<SecretKey>, Fail> {
        let text = match (&self.key_file, std::env::var("SEALEDOFF_MAKER_KEY")) {
            (Some(path), _) => {
                use std::os::unix::fs::MetadataExt;
                let meta = std::fs::metadata(path).map_err(at("the key file", path))?;
                if meta.mode() & 0o077 != 0 {
                    return Err(usage(format!(
                        "The key file {} can be read by others on this computer: `chmod 600` it first.",
                        path.display()
                    )));
                }
                Zeroizing::new(std::fs::read_to_string(path).map_err(at("the key file", path))?)
            }
            (None, Ok(k)) => Zeroizing::new(k),
            (None, Err(_)) => return Ok(None),
        };
        SecretKey::parse(&text).map(Some).ok_or_else(|| {
            usage("That is not a maker's secret key: `sealedoff key new -o <file>` makes one.")
                .try_("sealedoff help key")
        })
    }

    /// Returns word `n` of the command line, where 0 is the command. If it is missing, the error
    /// says that `what` is needed and how the command is used.
    pub(crate) fn word(&self, n: usize, what: &str) -> Result<&str, Fail> {
        let command = self.words.first().map(String::as_str).unwrap_or("");
        self.words.get(n).map(String::as_str).ok_or_else(|| {
            let form = COMMANDS
                .iter()
                .find(|c| c.name == command)
                .map(|c| format!(" It is: sealedoff {}", c.form))
                .unwrap_or_default();
            usage(format!("`sealedoff {command}` needs a {what}.{form}"))
                .try_(&format!("sealedoff help {command}"))
        })
    }
}
