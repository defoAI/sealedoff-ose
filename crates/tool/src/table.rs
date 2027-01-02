// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Lists every command of the tool, with its switches and its help.
//!
//! The table is the one place that says what a command takes. The command line is checked against
//! it, and the help is printed from it, so the two cannot disagree; a test holds the written help
//! to the switches.
//!
//! Where it fits:
//! - `args.rs` checks switches and words against `COMMANDS` and `EVERY`.
//! - `commands/mod.rs` and `commands/about.rs` print the help. A new command also needs a line in
//!   `run` in `commands/mod.rs`.

/// One command of the tool.
pub(crate) struct Command {
    pub(crate) name: &'static str,
    /// How the command is written, with its words and switches.
    pub(crate) form: &'static str,
    /// The most words it takes after its name.
    pub(crate) words: usize,
    /// The switches it takes besides those in [`EVERY`].
    pub(crate) switches: &'static [&'static str],
    /// What it does, in one line, for the list of commands.
    pub(crate) does: &'static str,
    /// Its page of help, with an example.
    pub(crate) more: &'static str,
}

/// The switches that every command takes, each with whether a value follows it.
pub(crate) const EVERY: &[(&str, bool)] = &[
    ("--json", false),
    ("--help", false),
    ("--version", false),
    ("--password", false),
    ("--password-stdin", false),
    ("--password-fd", true),
];

/// Every command, in the order in which the help lists them.
pub(crate) const COMMANDS: &[Command] = &[
    Command {
        name: "new",
        form: "new <folder> [--id <id>] [--name <name>] [--open <https address>]",
        words: 1,
        switches: &["--id", "--name", "--open"],
        does: "a folder to start from",
        more: "\
Makes <folder> with space.toml (the card, every field explained beside it) and files/ (what
goes into the Space's home). Nothing is written over: the folder must not be there yet.

  --id <id>      yours for good, a name you own written backwards: com.example.my-space
  --name <name>  the Space's name, as a person will see it
  --open <addr>  a Space that is one website: its browser opens the address, and it may reach
                 that website alone (list the others it needs in asks.websites)

  sealedoff new wiki --id org.example.wiki --name \"Team wiki\" --open https://wiki.example.org/
  sealedoff check wiki && sealedoff pack wiki -o Wiki.sealedoff
",
    },
    Command {
        name: "check",
        form: "check <folder | file> [--password-stdin]",
        words: 1,
        switches: &[],
        does: "every rule it breaks, and what a person will read",
        more: "\
Holds a maker's folder, or a packed Space file, to every rule SealedOff applies, and makes
nothing. With no rule broken it prints the Add sheet as a person will read it, and exits 0.
Every broken rule is printed with its code, its place (space.toml and the line, for a folder),
the rule, and what to do; then it exits 1. A folder's rules are all listed in one run.

  sealedoff check my-space
  sealedoff check My.sealedoff --json
  printf '%s\\n' \"$PASSWORD\" | sealedoff check Locked.sealedoff --password-stdin
",
    },
    Command {
        name: "pack",
        form: "pack <folder> [-o <file>] [--replace] [--key-file <f>] [--password-stdin] [--strong]",
        words: 1,
        switches: &["--out", "--replace", "--key-file", "--strong"],
        does: "write the Space file (marked, with a key)",
        more: "\
Checks the folder as `check` does, then writes one Space file: the card, and files/,
startup/ and programs/ when they hold anything. The same folder packs to the same bytes with the same
release of this tool, on any computer.

  -o <file>         where to write it (else <last part of the id>-<version>.sealedoff, here)
  --replace         write over a file that is there (without it, nothing is written over)
  --key-file <f>    mark it with your maker's key (see `sealedoff help key`)
  --password-stdin  lock it with a password, read from the first line of standard input
  --strong          lock at the higher cost (slower to open, harder to guess)

  sealedoff pack my-space -o My.sealedoff --replace
  printf '%s\\n' \"$PASSWORD\" | sealedoff pack my-space -o Locked.sealedoff --password-stdin
",
    },
    Command {
        name: "show",
        form: "show <file> [--list] [--password-stdin]",
        words: 1,
        switches: &["--list"],
        does: "what is in it",
        more: "\
The card of a Space file, the Add sheet a person will read, who marked it, its size and
SHA-256. --list adds every file, folder and link it carries (kind, mode, size, path); with
--json they are in `entries`.

  sealedoff show My.sealedoff --list
",
    },
    Command {
        name: "unpack",
        form: "unpack <file> <folder> [--password-stdin]",
        words: 2,
        switches: &[],
        does: "its card and parts, into a new folder",
        more: "\
Writes space.toml, card.json (the same card, as it was packed) and files/ into a new folder.
The folder must not be there yet. It is a maker's folder again: change it and pack it, with
another password or none. A mark does not come along: only its maker's key makes that one.

  sealedoff unpack My.sealedoff my-space
  sealedoff pack my-space -o Changed.sealedoff
",
    },
    Command {
        name: "sign",
        form: "sign <file> --key-file <f> [--hand-over <f>] [-o <file>]",
        words: 1,
        switches: &["--key-file", "--hand-over", "--out"],
        does: "mark a packed Space file with your key",
        more: "\
Marks a packed Space file with a maker's key, in place or into -o. `pack --key-file` does the
same while packing. --hand-over adds the note an older key wrote for this one
(`sealedoff key rotate`), so a newer Space file from the new key still updates the Space.
Without -o the marked file takes the place of the one given; with it, of any file there. A
locked file needs its password, as every command does, and stays locked with it.

  sealedoff sign My.sealedoff --key-file maker.key
  sealedoff sign My.sealedoff --key-file maker.key -o Signed.sealedoff
  printf '%s\\n' \"$PASSWORD\" | sealedoff sign Locked.sealedoff --key-file maker.key --password-stdin
",
    },
    Command {
        name: "verify",
        form: "verify <file> [--key <key>] [--website-file <f>]",
        words: 1,
        switches: &["--key", "--website-file"],
        does: "who marked it, and whether that is who you expect",
        more: "\
Says whose key marked the Space file. --key <public key> exits 1 unless it is that key (or one
it handed on to). --website-file <f> reads a maker's website file as SealedOff would and says
what it says of the key: yes, retired or no (1 for retired and no).

  sealedoff verify My.sealedoff --key \"$(sealedoff key show --key-file maker.key)\"
",
    },
    Command {
        name: "link",
        form: "link <file>",
        words: 1,
        switches: &[],
        does: "the Space file as a link, if it is small enough",
        more: "\
A Space file with a card alone (no files) can travel as a link of at most 4096 characters.
Exits 1 when it is too large for one.

  sealedoff link Wiki.sealedoff
",
    },
    Command {
        name: "badge",
        form: "badge <link>",
        words: 1,
        switches: &[],
        does: "an Add to SealedOff button, as HTML",
        more: "\
The HTML of a button for a web page, for a link made by `sealedoff link`.

  sealedoff badge \"$(sealedoff link Wiki.sealedoff)\"
",
    },
    Command {
        name: "diff",
        form: "diff <older file> <newer file>",
        words: 2,
        switches: &[],
        does: "what changed between two versions",
        more: "\
Each field of the card that differs, with both values; whether the sheet changed (and then
what they read), whether the second is a newer version of the first, and whether both are
marked by the same maker (only then is it an update of the first). SealedOff does not update a
Space from a Space file yet: it adds the newer one as another Space. A password given is tried
on both.

  sealedoff diff Wiki-1.0.0.sealedoff Wiki-1.1.0.sealedoff
",
    },
    Command {
        name: "key",
        form: "key new -o <f> | show --key-file <f> | rotate … | website <key>…",
        words: usize::MAX,
        switches: &["--out", "--key-file", "--to", "--id", "--retired"],
        does: "a maker's key, its public half, handing it on, the file for your website",
        more: "\
\x20 sealedoff key new -o maker.key          a new secret key, in a file only you can read;
                                          prints its public half. Never written over.
  sealedoff key show --key-file maker.key its public half
  sealedoff key rotate --key-file <old> --to <new public key> --id <id> [-o <f>]
                                          a note from the old key handing <id> on to the new
  sealedoff key website <key>… [--retired <key>…]
                                          the file to serve on your website, over https

The secret key is given by --key-file or in SEALEDOFF_MAKER_KEY, never on the command line. The
file is the safer of the two: only you can read it, where other programs of yours can read the
environment of this one. The variable is for a build machine that has no file to keep it in.
A Space file is marked so that a newer one from the same key can update the Space, and so
that SealedOff can say who made it once it checks makers' websites.
",
    },
    Command {
        name: "explain",
        form: "explain [<code>]",
        words: 1,
        switches: &[],
        does: "what a code means, and what to do",
        more: "\
Every refusal has a code (SF-202). `sealedoff explain SF-202` says the rule, what a maker
does about it, and the sentence a person reads in SealedOff. With no code: every code.
",
    },
    Command {
        name: "schema",
        form: "schema",
        words: 0,
        switches: &[],
        does: "everything a card may say, as JSON",
        more: "\
Every field of space.toml with its kind, whether it is needed, the values it takes and its
limits; what a Space file may ask for; the templates, colours and symbols; the most of each
thing. Always JSON.
",
    },
    Command {
        name: "guide",
        form: "guide",
        words: 0,
        switches: &[],
        does: "the whole guide: making, checking, changing and debugging a Space file",
        more: "Prints the guide, in Markdown. It is written to be read once, by a person or an agent.\n",
    },
    Command {
        name: "version",
        form: "version",
        words: 0,
        switches: &[],
        does: "the format it writes, and the oldest SealedOff that reads it",
        more: "\
The number of the Space file format and the oldest SealedOff that adds such a file. --version
does the same. The tool comes with SealedOff and has no version of its own.
",
    },
];

/// The end of the general help: the switches of every command, and the exit codes.
pub(crate) const SWITCHES: &str = "\
\x20 --json                 one JSON document on standard output, for every command and every
                         outcome: {\"ok\": true, …} or {\"ok\": false, \"error\" | \"refused\": …}
  --password-stdin       the password, read from the first line of standard input
  --password-fd <n>      …read from an open file
  --password             …typed at a prompt (needs a terminal); it takes no value
  SEALEDOFF_MAKER_KEY    the secret key, instead of --key-file

Exit codes: 0 done; 1 a rule is broken, or the answer is no (each with its code);
2 the command could not be run as given (a mistyped command, a file that is not there).
A password or a secret key is never given on the command line.
";

/// Returns the general help: every command with what it needs, and the switches they share.
pub(crate) fn usage_text() -> String {
    let mut out = String::from("sealedoff: make and check Space files\n\n");
    for c in COMMANDS {
        // Only what the command cannot do without. Its optional switches are in its own help.
        let needs = match c.name {
            "check" => "<folder or file>",
            "key" => "new | show | rotate | website",
            _ => c.form[c.name.len()..]
                .split(" [")
                .next()
                .unwrap_or("")
                .trim(),
        };
        let form = format!("sealedoff {} {needs}", c.name);
        out.push_str(&format!("  {:<46}  {}\n", form.trim_end(), c.does));
    }
    out.push_str(
        "\n  sealedoff help <command>                        its switches, with an example\n",
    );
    out.push_str(
        "  sealedoff guide                                 start here: the whole guide\n\n",
    );
    out.push_str(SWITCHES);
    out
}

/// Returns the page of help for one command, or `None` if there is no such command.
pub(crate) fn help_for(name: &str) -> Option<String> {
    let c = COMMANDS.iter().find(|c| c.name == name)?;
    Some(format!("sealedoff {}\n  {}\n\n{}", c.form, c.does, c.more))
}

/// The maker's guide, which `sealedoff guide` prints. It is built into the program.
pub(crate) const GUIDE: &str = include_str!("../GUIDE.md");

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the words of `text`; a switch counts as one word.
    fn words(text: &str) -> impl Iterator<Item = &str> {
        text.split(|x: char| !(x.is_ascii_alphanumeric() || x == '-'))
    }

    /// The help is written by hand, so this checks that it names every switch the command takes and
    /// no other.
    #[test]
    fn each_commands_help_names_its_switches() {
        for c in COMMANDS {
            let named = |s: &str| {
                let short = s == "--out" && c.form.contains("-o <");
                short || [c.form, c.more].iter().any(|t| words(t).any(|w| w == s))
            };
            for s in c.switches {
                assert!(named(s), "{}: {s} is not in its help", c.name);
            }
            for w in words(c.form).filter(|w| w.starts_with("--") && w.len() > 2) {
                let takes = c.switches.contains(&w) || EVERY.iter().any(|(s, _)| *s == w);
                assert!(takes, "{}: {w} is in its form, and refused", c.name);
            }
        }
    }
}
