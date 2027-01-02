// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Reads, adds, saves and tests Space files with a real engine: the command `file`.
//!
//! A Space file is a Space as one file that can be handed on. [`HELP`], which `file help` prints,
//! says what each command takes.
//!
//! The exit code is 0 when the command did its work, 1 when a file was refused or something failed,
//! and 2 when the command could not be run as given. With `--json`, every outcome is one JSON
//! document on standard output. A password is read from standard input and never from the command
//! line, where other programs could see it.
//!
//! How it works:
//! 1. [`early`] answers what needs no engine: the help, and a command line that cannot be run.
//! 2. [`run`] runs the command and, with `--json`, puts a failure into a document too.
//! 3. [`Call`] has a method for each command. `file proof` is the test among them: it offers the
//!    engine every kind of bad Space file and checks that nothing of them stays.
//!
//! Where it fits:
//! - `main.rs` calls [`early`] before it opens the engine, and [`run`] afterwards.
//! - `scripts/space-files-test.sh` runs these commands on real VMs.
//! - The format is read by `crates/spacefile`, and a Space is made from it by the engine
//!   (`crates/engine/src/spacefile.rs`). `crates/tool` is the maker's tool for the same files.

use sealedoff_engine::spacefile::{self, Choice, FileError, FileRead, Plan};
use sealedoff_engine::SpaceManager;
use sealedoff_spacefile::breaks::{self, Stage};
use sealedoff_spacefile::card::QuestionKind;
use sealedoff_spacefile::{Code, Refusal, Where};
use std::io::Read;
use std::path::Path;

/// Any error of this command, as text or as an [`Ended`].
type Error = Box<dyn std::error::Error>;

/// The text of `file help`.
const HELP: &str = "\
sealedoff-dev --state <folder> [backend] file <command>: Space files in a SealedOff of their own

  file plan <file> [--password-stdin]        what SealedOff would say and do; makes nothing
  file add <file> [--name <name>] [--answer <id>=<value>]… [--password-stdin]
                                             add it as a Space (yes-no is answered yes or no)
  file save <space> <file> [--with-files] [--password-stdin] [--strong]
                                             a Space as a Space file, with its files or without
  file break <folder>                        every kind of bad Space file, and expected.json
  file proof [--in-a-space]                  each of those refused by its code, nothing left

  --json   one JSON document on standard output, for every outcome:
           {\"ok\": true, …} or {\"ok\": false, \"refused\" | \"error\": …}

Exit codes: 0 done; 1 refused; 2 the command could not be run as given.
<folder> is a SealedOff of its own: use a new one for a test, and remove it afterwards.
<space> is the id that `file add` and `list` print.

Without a backend nothing real starts: `plan`, and `add` for a file without files in it, work.
A Space file that carries files is unpacked inside a real Space, so `add` and `save --with-files`
need the real backend, from the source tree (I=.cache/guest/space):

  scripts/sealedoff-dev.sh --state /tmp/so --backend apple-vmm --kernel $I/Image \\
    --initramfs $I/initramfs.cpio --base $I/base.img --image-key .cache/keys/image.pub file add My.sealedoff

With the same flags, once it is added:
  … template build <template>       its apps, when `add` says they are built first
  … desktop <space>:@file 60        start it and open what its Space file opens, for 60 seconds
  … connections <space> <site> 20   what it reaches, and what it was refused
  … delete <space>

Log lines go to standard error and .cache/logs/cli.log: SEALEDOFF_LOG=off for none,
SEALEDOFF_LOG_FILE=<file> for another file. Making and checking a Space file is the maker's
tool's: `sealedoff guide`.
";

/// The end of a command that did not do its work.
#[derive(Debug)]
pub struct Ended {
    /// The exit code: 1 for a refusal, 2 for a command that could not be run as given.
    pub code: u8,
    /// What to tell the developer. It is empty when that was already printed as JSON.
    pub says: String,
}

impl std::fmt::Display for Ended {
    /// Writes the text for the developer, and nothing if it was already printed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.says)
    }
}

impl std::error::Error for Ended {}

/// Returns the error for a command that cannot be run as given, with exit code 2.
fn usage(says: impl Into<String>) -> Error {
    Ended {
        code: 2,
        says: says.into(),
    }
    .into()
}

/// Returns the error for a Space file that was refused, with exit code 1.
///
/// With `json` it prints the refusal at once, in the shape that the maker's tool uses. Otherwise
/// the text has the code, what the maker can do, and the sentence that a user of the app reads.
fn refused(json: bool, r: &Refusal) -> Error {
    if json {
        let mut v = serde_json::to_value(r).expect("plain data");
        if let Some(o) = v.as_object_mut() {
            o.remove("says");
            o.insert("rule".into(), r.code.rule().into());
            o.insert("do".into(), r.code.to_do().into());
            o.insert("person_reads".into(), r.sentence().into());
        }
        println!("{}", serde_json::json!({ "ok": false, "refused": [v] }));
        return Ended {
            code: 1,
            says: String::new(),
        }
        .into();
    }
    Ended {
        code: 1,
        says: format!(
            "{r}\n  {}\n  A person reads: {}",
            r.code.to_do(),
            r.sentence()
        ),
    }
    .into()
}

/// Reads the password from the first line of standard input if `--password-stdin` was given, and
/// returns `None` if it was not. An empty password is an error.
fn password(args: &[String]) -> Result<Option<String>, Error> {
    if !args.iter().any(|a| a == "--password-stdin") {
        return Ok(None);
    }
    let mut line = String::new();
    std::io::stdin().take(4096).read_to_string(&mut line)?;
    let line = line.lines().next().unwrap_or("").to_string();
    if line.is_empty() {
        return Err(usage(
            "The password is empty: with --password-stdin it is the first line of standard input.",
        ));
    }
    Ok(Some(line))
}

/// Returns the words of a command without its options. Fails for an option that the command does
/// not take, so that none is ignored silently.
fn words(args: &[String]) -> Result<Vec<&str>, Error> {
    let command = args.first().map(String::as_str).unwrap_or("");
    let (plain, valued): (&[&str], &[&str]) = match command {
        "plan" => (&["--password-stdin"], &[]),
        "add" => (&["--password-stdin"], &["--name", "--answer"]),
        "save" => (&["--password-stdin", "--with-files", "--strong"], &[]),
        "proof" => (&["--in-a-space"], &[]),
        _ => (&[], &[]),
    };
    let mut out = Vec::new();
    let mut it = args.iter().map(String::as_str);
    while let Some(a) = it.next() {
        // The value that follows such an option is not one of the words.
        if valued.contains(&a) {
            it.next()
                .ok_or_else(|| usage(format!("{a} needs a value: `file help`")))?;
        } else if a.starts_with("--") && a != "--json" && !plain.contains(&a) {
            let all: Vec<&str> = plain.iter().chain(valued).copied().collect();
            return Err(usage(format!(
                "`file {command}` has no switch {a}. It takes: {}, --json.",
                all.join(", ")
            )));
        } else if !a.starts_with("--") {
            out.push(a);
        }
    }
    Ok(out)
}

/// Returns the path of a Space file. Fails if there is no file at that path, or if it is a folder.
fn space_file(path: Option<&&str>) -> Result<std::path::PathBuf, Error> {
    let path = path.ok_or_else(|| usage("Which Space file? `file help` has each command."))?;
    match std::fs::metadata(path) {
        Err(e) => Err(usage(format!("The Space file {path}: {}.", e.kind()))),
        Ok(m) if m.is_dir() => Err(usage(format!(
            "{path} is a folder: `sealedoff pack {path}` makes a Space file of it."
        ))),
        Ok(_) => Ok(path.into()),
    }
}

/// Returns the name and size of everything in the state folder that a Space, a key or a template
/// would leave there.
fn footprint(state: &Path) -> Vec<(String, u64)> {
    /// Adds the files below `dir` to `out`, named by their path from `root`.
    fn walk(dir: &Path, root: &Path, out: &mut Vec<(String, u64)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let p = e.path();
            let name = p
                .strip_prefix(root)
                .unwrap_or(&p)
                .to_string_lossy()
                .into_owned();
            // Left out is what may change although a file was refused: the logs, the lock, and what
            // the feed and the Audit log noted. Left out too are SealedOff's own files: the checked
            // pieces of the signed base, kept from the first start, and the sealed root, which
            // holds a count that gets longer now and then. Every record that the root seals is
            // compared by itself.
            if name.starts_with("logs")
                || name == "lock"
                || name.starts_with("audit")
                || name.starts_with("activity")
                || name.starts_with("verified")
                || name == "state.root"
                || name == "spaces.copy.json"
            {
                continue;
            }
            match e.metadata() {
                Ok(m) if m.is_dir() => walk(&p, root, out),
                Ok(m) => out.push((name, m.len())),
                Err(_) => {}
            }
        }
    }
    let mut out = Vec::new();
    walk(state, state, &mut out);
    // The first start writes an empty list of Spaces. That is the same as having no list yet.
    if !out.iter().any(|(name, _)| name == "spaces.json") {
        out.push((
            "spaces.json".into(),
            sealedoff_engine::sealed::stored_len(2),
        ));
    }
    out.sort();
    out
}

/// Answers what needs no engine: the help, and a command that cannot be run as given.
///
/// Returns the exit code if that was all, or `None` if the command is to be run.
pub fn early(args: &[String]) -> Option<u8> {
    if args.is_empty()
        || args
            .iter()
            .any(|a| a == "--help" || a == "-h" || a == "help")
    {
        print!("{HELP}");
        return Some(0);
    }
    let wrong = match words(args) {
        Err(e) => Some(e),
        Ok(w) => match w.first().copied() {
            Some("plan" | "add") => space_file(w.get(1)).err(),
            Some("save" | "break" | "proof") => None,
            other => Some(no_such(other.unwrap_or(""))),
        },
    }?;
    if args.iter().any(|a| a == "--json") {
        println!(
            "{}",
            serde_json::json!({ "ok": false, "error": { "kind": "usage", "says": wrong.to_string() } })
        );
    } else {
        eprintln!("SealedOff: {wrong}");
    }
    Some(2)
}

/// Returns the error for a `file` command that does not exist, and names the one that was probably
/// meant.
fn no_such(said: &str) -> Error {
    let near = sealedoff_spacefile::source::nearest(
        said,
        ["plan", "add", "save", "break", "proof"].into_iter(),
    );
    usage(match near {
        Some(k) => format!("There is no `file {said}`. Did you mean `file {k}`? `file help` has each command."),
        None => format!("There is no `file {said}`: it is plan, add, save, break or proof. `file help` has each command."),
    })
}

/// Runs the `file` command that `args` gives. `real` says that the Spaces are real VMs, in which
/// the files of a Space file can be unpacked.
pub fn run(m: &mut SpaceManager, state: &Path, real: bool, args: &[String]) -> Result<(), Error> {
    let json = args.iter().any(|a| a == "--json");
    let done = command(m, state, real, json, args);
    match done {
        Err(e) if json => {
            let (code, says) = match e.downcast_ref::<Ended>() {
                Some(e) => (e.code, e.says.clone()),
                None => (1, e.to_string()),
            };
            // What was already printed as JSON has an empty text, and is not printed twice.
            if !says.is_empty() {
                let kind = if code == 2 { "usage" } else { "failed" };
                println!(
                    "{}",
                    serde_json::json!({ "ok": false, "error": { "kind": kind, "says": says } })
                );
            }
            Err(Ended {
                code,
                says: String::new(),
            }
            .into())
        }
        done => done,
    }
}

/// One `file` command: the engine it runs on, and what was given with it.
struct Call<'a> {
    /// The engine.
    m: &'a mut SpaceManager,
    /// The state folder, which `file proof` compares before and after.
    state: &'a Path,
    /// Whether the Spaces are real VMs, in which a Space file's files can be unpacked.
    real: bool,
    /// Whether every outcome is printed as one JSON document.
    json: bool,
    /// Everything that was given after `file`.
    args: &'a [String],
    /// The same without the options: the command, then what it is about.
    given: Vec<&'a str>,
}

/// What a refused Space file must leave unchanged, as it was at one moment.
#[derive(PartialEq)]
struct AsItIs {
    /// The files of the state folder, as [`footprint`] lists them.
    files: Vec<(String, u64)>,
    /// How many Spaces there are.
    spaces: usize,
    /// How many templates there are.
    templates: usize,
}

/// Chooses the function for the command that `args` begins with, and runs it. The parameters are
/// those of [`run`].
fn command(
    m: &mut SpaceManager,
    state: &Path,
    real: bool,
    json: bool,
    args: &[String],
) -> Result<(), Error> {
    if args.is_empty()
        || args
            .iter()
            .any(|a| a == "--help" || a == "-h" || a == "help")
    {
        print!("{HELP}");
        return Ok(());
    }
    let mut call = Call {
        m,
        state,
        real,
        json,
        args,
        given: words(args)?,
    };
    match call.arg(0) {
        Some("plan") => call.plan(),
        Some("add") => call.add(),
        Some("save") => call.save(),
        Some("break") => call.write_bad_ones(),
        Some("proof") => call.proof(),
        other => Err(no_such(other.unwrap_or(""))),
    }
}

impl Call<'_> {
    /// Returns the word at `i`. The command itself is word 0.
    fn arg(&self, i: usize) -> Option<&str> {
        self.given.get(i).copied()
    }

    /// Returns the value that follows the option `name`.
    fn flag(&self, name: &str) -> Option<String> {
        let mut pairs = self.args.windows(2);
        pairs.find(|w| w[0] == name).map(|w| w[1].clone())
    }

    /// Reads the Space file that was given, and asks the engine what it would make of it. Nothing
    /// is made yet.
    fn read_and_plan(&mut self) -> Result<(FileRead, Plan), Error> {
        let path = space_file(self.given.get(1))?;
        let read = spacefile::read(&path, password(self.args)?.as_deref())
            .map_err(|r| refused(self.json, &r))?;
        let plan = self
            .m
            .file_plan(&read)
            .map_err(|r| refused(self.json, &r))?;
        Ok((read, plan))
    }

    /// Runs `file plan <file>`: prints what SealedOff would show and do.
    fn plan(&mut self) -> Result<(), Error> {
        let (read, plan) = self.read_and_plan()?;
        if self.json {
            println!("{}", serde_json::json!({ "ok": true, "plan": plan }));
        } else {
            say_plan(&read, &plan);
        }
        Ok(())
    }

    /// Runs `file add <file>`: makes a Space from the Space file.
    fn add(&mut self) -> Result<(), Error> {
        let (read, plan) = self.read_and_plan()?;
        let choice = self.answers(&read)?;
        if !self.real && !read.opened.card.parts.is_empty() {
            return Err(usage("It carries files, and files are unpacked inside a real Space: give the real backend (`file help` has the flags). Nothing was made."));
        }
        let made = match spacefile::add(self.m, &read, &plan.file, choice) {
            Ok(r) => r,
            Err(FileError::Refused(r)) => return Err(refused(self.json, &r)),
            Err(e) => return Err(e.to_string().into()),
        };
        if self.json {
            println!(
                "{}",
                serde_json::json!({ "ok": true, "space": made.id, "name": made.name, "template": made.template, "builds": plan.builds })
            );
        } else {
            println!(
                "added {} ({}) on {}{}",
                made.name,
                made.id,
                made.template.as_deref().unwrap_or("-"),
                if plan.builds {
                    "; build its template before its first start"
                } else {
                    ""
                }
            );
        }
        Ok(())
    }

    /// Returns the name and the answers that were given for the new Space.
    ///
    /// Every answer must belong to a question of the file and be one it takes, and every question
    /// that needs an answer must have one. All of it is checked before anything is made.
    fn answers(&self, read: &FileRead) -> Result<Choice, Error> {
        let mut choice = Choice {
            name: self.flag("--name"),
            ..Default::default()
        };
        for w in self.args.windows(2).filter(|w| w[0] == "--answer") {
            let (id, value) = w[1]
                .split_once('=')
                .ok_or_else(|| usage("--answer takes <question's id>=<answer>"))?;
            if choice.answers.insert(id.into(), value.into()).is_some() {
                return Err(usage(format!("{id} is answered twice.")));
            }
        }
        let asked = &read.opened.card.questions;
        if let Some(id) = choice
            .answers
            .keys()
            .find(|k| !asked.iter().any(|q| &q.id == *k))
        {
            let ids: Vec<&str> = asked.iter().map(|q| q.id.as_str()).collect();
            return Err(usage(format!(
                "It asks no question {id}. It asks: {}.",
                if ids.is_empty() {
                    "nothing".into()
                } else {
                    ids.join(", ")
                }
            )));
        }
        // A question without an answer takes its default, or stays open if it is optional.
        for q in asked {
            let given = choice
                .answers
                .get(&q.id)
                .map(|a| a.trim())
                .filter(|a| !a.is_empty());
            let wrong = match given.or(q.default.as_deref()) {
                Some(a) if q.takes(a) => continue,
                None if q.optional => continue,
                Some(_) => "does not take the answer given",
                None => "needs an answer",
            };
            let takes = match q.kind {
                QuestionKind::YesNo => "yes or no".into(),
                QuestionKind::Choice => format!("one of: {}", q.choices.join(", ")),
                QuestionKind::Website => {
                    "a website's name, like desk.example.org, without https://".into()
                }
                _ => "one line of text".to_string(),
            };
            return Err(usage(format!(
                "{} ({}) {wrong}: --answer {}=<{takes}>. Nothing was made.",
                q.id, q.label, q.id
            )));
        }
        Ok(choice)
    }

    /// Runs `file save <space> <file>`: writes a Space as a Space file. An existing file is not
    /// overwritten.
    fn save(&mut self) -> Result<(), Error> {
        let id = self
            .arg(1)
            .map(str::to_string)
            .ok_or_else(|| usage("Which Space? `file save <space> <file>`; `list` names them."))?;
        let out = self
            .arg(2)
            .map(str::to_string)
            .ok_or_else(|| usage("Save it where? `file save <space> <file>`"))?;
        // What can be refused at once is checked before the engine begins to pack.
        if self.m.space(&id).is_none() {
            return Err(usage(format!(
                "There is no Space {id} here: `list` names them by id."
            )));
        }
        if Path::new(&out).exists() {
            return Err(usage(format!(
                "{out} is already there, and nothing is written over."
            )));
        }
        let with_files = self.args.iter().any(|a| a == "--with-files");
        if with_files && !self.real {
            return Err(usage("Files are packed inside a real Space: give the real backend (`file help` has the flags)."));
        }
        let strong = self.args.iter().any(|a| a == "--strong");
        let saved = spacefile::save(
            self.m,
            &id,
            with_files,
            Path::new(&out),
            password(self.args)?.as_deref(),
            strong,
        )
        .map_err(|r| refused(self.json, &r))?;
        let left_out = saved.left_out;
        if self.json {
            println!("{}", serde_json::json!({ "ok": true, "saved": saved }));
        } else {
            println!(
                "{out}: {} bytes, sha256 {}{}",
                saved.size,
                saved.sha256,
                if left_out > 0 {
                    format!("; {left_out} of its websites are not ones a Space file can name")
                } else {
                    String::new()
                }
            );
        }
        Ok(())
    }

    /// Runs `file break <folder>`: writes every kind of bad Space file into the folder.
    /// `expected.json` beside them gives the code each must be refused with, at which stage, and
    /// whether it is locked with the test password.
    fn write_bad_ones(&self) -> Result<(), Error> {
        let dir = Path::new(
            self.arg(1)
                .ok_or_else(|| usage("Write them where? `file break <folder>`"))?,
        );
        std::fs::create_dir_all(dir)?;
        let mut expected = serde_json::Map::new();
        for bad in all_bad() {
            std::fs::write(dir.join(format!("{}.sealedoff", bad.name)), &bad.bytes)?;
            expected.insert(bad.name.into(), serde_json::json!({ "code": bad.code.as_str(), "at": if bad.stage == Stage::Read { "read" } else { "unpack" }, "locked": bad.locked }));
        }
        std::fs::write(
            dir.join("expected.json"),
            serde_json::to_vec_pretty(&expected)?,
        )?;
        println!("{} bad Space files in {}", expected.len(), dir.display());
        Ok(())
    }

    /// Runs `file proof`: offers the engine every bad Space file, as a user would.
    ///
    /// Each must be refused with its own code before anything is made, the good ones must be
    /// readable, and the state folder must be as it was at the start.
    fn proof(&mut self) -> Result<(), Error> {
        let scratch = self.state.join("proof");
        // An earlier run may have left its folder. If it cannot be removed, the next steps fail and
        // say so.
        let _ = std::fs::remove_dir_all(&scratch);
        std::fs::create_dir_all(&scratch)?;
        let before = self.as_it_is();
        // Some files are bad only in what is packed inside, which nothing on the Mac opens. With
        // `--in-a-space` they are offered to a real Space, which must refuse them, and that Space
        // must be gone afterwards.
        let in_a_space = self.args.iter().any(|a| a == "--in-a-space");
        let (mut read_refused, mut later, mut inside, mut wrong) = (0, 0, 0, Vec::new());
        for bad in all_bad() {
            let (wanted, got) = self.offer(&scratch, &bad, in_a_space)?;
            // Each outcome is either one that is right, and counted, or goes on the list of what is
            // wrong.
            match (bad.stage, got) {
                (Stage::Read, Err(r)) if r.code == bad.code => read_refused += 1,
                (Stage::Unpack, Err(r)) if r.code == wanted => inside += 1,
                (Stage::Unpack, Ok(())) if !in_a_space => later += 1,
                // A start-up script stays packed on the Mac. What is wrong inside it is found when
                // the Space unpacks it to run it, and then nothing runs.
                (Stage::Unpack, Ok(())) if bad.name.starts_with("startup-") => later += 1,
                (_, got) => wrong.push(format!(
                    "{}: wanted {}, got {}",
                    bad.name,
                    wanted.as_str(),
                    got.err()
                        .map(|r| r.code.as_str().to_string())
                        .unwrap_or_else(|| "added".into())
                )),
            }
        }
        // The good files are read whole and planned, which makes nothing. The one with programs is
        // only read, because this SealedOff does not take programs yet.
        let mut good = 0;
        for (name, bytes, locked) in all_good() {
            let path = scratch.join(format!("{name}.sealedoff"));
            std::fs::write(&path, &bytes)?;
            match spacefile::read(&path, locked.then_some(breaks::PASSWORD)) {
                Ok(read) if name == "with-programs" || self.m.file_plan(&read).is_ok() => good += 1,
                Ok(_) => wrong.push(format!("{name}: not planned")),
                Err(r) => wrong.push(format!("{name}: {}", r.code.as_str())),
            }
            std::fs::remove_file(&path)?;
        }
        std::fs::remove_dir(&scratch)?;
        // Nothing may be left of any of them.
        let after = self.as_it_is();
        if after != before {
            let differs = what_differs(&before, &after);
            wrong.push(format!(
                "the state folder is not as it was: {}",
                differs.join("; ")
            ));
        }
        println!("{read_refused} refused as read, {inside} refused in a Space or for their programs, {later} left for a Space to refuse (--in-a-space), {good} good ones read");
        if !wrong.is_empty() {
            return Err(wrong.join("\n").into());
        }
        println!("proof: passed, nothing left behind");
        Ok(())
    }

    /// Offers the engine one bad file. Returns the code that it must be refused with, and what the
    /// engine did.
    ///
    /// Without `in_a_space`, a file that only a Space could refuse counts as accepted once it is
    /// planned.
    fn offer(
        &mut self,
        scratch: &Path,
        bad: &breaks::Bad,
        in_a_space: bool,
    ) -> Result<(Code, Result<(), Refusal>), Error> {
        let path = scratch.join(format!("{}.sealedoff", bad.name));
        std::fs::write(&path, &bad.bytes)?;
        let m = &mut *self.m;
        let mut programs = false;
        let got = spacefile::read(&path, bad.locked.then_some(breaks::PASSWORD)).and_then(|read| {
            programs = read.opened.card.programs.is_some();
            let plan = m.file_plan(&read)?;
            if bad.stage == Stage::Unpack && !in_a_space {
                return Ok(());
            }
            match spacefile::add(m, &read, &plan.file, Choice::default()) {
                Err(FileError::Refused(r)) => Err(r),
                Err(e) => Err(Refusal::new(Code::ReaderEnded, Where::File, e.to_string())),
                Ok(made) => {
                    // A bad file that became a Space is a failure of the proof. The Space is
                    // removed all the same.
                    m.file_abandon(&made.id);
                    Ok(())
                }
            }
        });
        std::fs::remove_file(&path)?;
        // This SealedOff refuses a file with a maker's programs whole, whatever else is wrong with
        // it.
        let wanted = if programs {
            Code::NewerFormat
        } else {
            bad.code
        };
        Ok((wanted, got))
    }

    /// Returns what a refused Space file must leave unchanged, as it is now.
    fn as_it_is(&self) -> AsItIs {
        AsItIs {
            files: footprint(self.state),
            spaces: self.m.spaces().count(),
            templates: self.m.templates().len(),
        }
    }
}

/// Returns every kind of bad Space file, of both formats.
fn all_bad() -> Vec<breaks::Bad> {
    let card = breaks::fixture();
    let mut all = breaks::all(&card);
    all.extend(breaks::all_2(&card));
    all
}

/// Returns the good Space files of both formats: name, bytes, and whether each is locked.
fn all_good() -> Vec<(&'static str, Vec<u8>, bool)> {
    let card = breaks::fixture();
    let mut all = breaks::good(&card);
    all.extend(breaks::good_2(&card));
    all
}

/// Prints a plan as text: what the Add sheet would show, and what `file add` can be given.
fn say_plan(read: &FileRead, plan: &Plan) {
    println!("{} {} ({})", plan.name, plan.version, plan.id);
    let words = sealedoff_spacefile::sheet::english;
    for l in &plan.starts {
        println!(
            "  {}",
            words(l.key)
                .unwrap_or(l.key)
                .replace("{sites}", &l.sites.join(", "))
        );
    }
    println!(
        "  {}",
        words(plan.promise.key)
            .unwrap_or(plan.promise.key)
            .replace("{sites}", &plan.promise.sites.join(", "))
    );
    for l in &plan.startup {
        let text = words(l.key).unwrap_or(l.key);
        println!("  {}", text.replace("{sites}", &l.sites.join(", ")));
    }
    println!(
        "  apps: {}{}{}",
        plan.template,
        plan.packages
            .iter()
            .map(|p| format!(" + {p}"))
            .collect::<String>(),
        plan.kits
            .iter()
            .map(|k| format!(" + kit {k}"))
            .collect::<String>()
    );
    println!(
        "  would be called {}, {} {}{}",
        plan.free_name,
        plan.color.key(),
        plan.symbol.key(),
        if plan.builds {
            "; its apps are built first"
        } else {
            ""
        }
    );
    for q in &plan.questions {
        println!("  asks: {} ({}): --answer {}=…", q.label, q.id, q.id);
    }
    for h in &read.opened.card.parts {
        println!("  carries: {} entries, {} bytes", h.entries, h.bytes);
    }
    if let Some(key) = &plan.maker {
        println!("  marked by {key}");
    }
    if let Some(name) = &plan.already {
        println!("  already added, as {name}: adding it makes another Space");
    }
}

/// Returns what is different between two moments, at most twelve lines of it.
fn what_differs(before: &AsItIs, after: &AsItIs) -> Vec<String> {
    // Files are named by their place in the state folder. These are SealedOff's own records and
    // never the files inside a Space, which are encrypted in its disk.
    let mut differs: Vec<String> = Vec::new();
    for (name, size) in &after.files {
        match before.files.iter().find(|(n, _)| n == name) {
            None => differs.push(format!("new {name} ({size})")),
            Some((_, was)) if was != size => differs.push(format!("{name} ({was} to {size})")),
            Some(_) => {}
        }
    }
    for (name, size) in &before.files {
        if !after.files.iter().any(|(n, _)| n == name) {
            differs.push(format!("gone {name} ({size})"));
        }
    }
    if (after.spaces, after.templates) != (before.spaces, before.templates) {
        differs.push(format!(
            "{} Spaces and {} templates, {} and {} before",
            after.spaces, after.templates, before.spaces, before.templates
        ));
    }
    differs.truncate(12);
    differs
}
