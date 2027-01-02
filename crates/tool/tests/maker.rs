// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Runs the maker's tool as a maker would, and checks what it prints, what it writes and how it
//! exits.
//!
//! The tests start the built program in a temporary folder. They follow a Space file from the
//! folder it is made in to the link it is shared by, and try every way in which the tool has to say
//! no.
//!
//! Where it fits:
//! - The rules themselves are tested in `crates/spacefile`. These tests are about the tool: its
//!   commands, its messages, its exit codes and its JSON.

use std::path::Path;
use std::process::{Command, Output, Stdio};

/// Runs the tool in `dir` with empty standard input and without a key in the environment.
fn tool(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_sealedoff"))
        .args(args)
        .current_dir(dir)
        .env_remove("SEALEDOFF_MAKER_KEY")
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// Runs the tool in `dir` with `stdin` as its standard input.
fn with_stdin(dir: &Path, args: &[&str], stdin: &str) -> Output {
    use std::io::Write;
    let mut c = Command::new(env!("CARGO_BIN_EXE_sealedoff"))
        .args(args)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    c.wait_with_output().unwrap()
}

/// Returns what the tool printed to standard output.
fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// Returns what the tool printed to standard error.
fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

/// Checks that the tool exited with 0, and returns its standard output.
fn ok(o: Output) -> String {
    assert_eq!(o.status.code(), Some(0), "{}{}", out(&o), err(&o));
    out(&o)
}

/// Returns standard output as JSON. Fails the test if it is not one JSON document.
fn json(o: Output) -> serde_json::Value {
    serde_json::from_str(&out(&o)).unwrap_or_else(|_| panic!("{}{}", out(&o), err(&o)))
}

/// Replaces `from` by `to` in the card of the folder `space`.
fn set(dir: &Path, from: &str, to: &str) {
    change(&dir.join("space"), from, to);
}

/// Replaces `from` by `to` in the card of `folder`. Fails the test if `from` is not in it.
fn change(folder: &Path, from: &str, to: &str) {
    let p = folder.join("space.toml");
    let t = std::fs::read_to_string(&p).unwrap();
    assert!(t.contains(from), "{from}");
    std::fs::write(p, t.replacen(from, to, 1)).unwrap();
}

/// The whole way of a first Space file: made, checked with a rule broken and mended, and packed.
#[test]
fn a_maker_makes_a_space_file_from_a_folder() {
    let d = tempfile::tempdir().unwrap();
    let d = d.path();
    ok(tool(
        d,
        &[
            "new",
            "space",
            "--id",
            "example.acme.desk",
            "--name",
            "Acme Desk",
        ],
    ));
    std::fs::write(d.join("space/files/welcome.txt"), "hello\n").unwrap();

    // The new folder breaks no rule, and `check` prints the sheet that the user will read.
    let checked = ok(tool(d, &["check", "space"]));
    assert!(checked.contains("Can reach any website"), "{checked}");
    assert!(
        checked.contains("SealedOff can’t tell who made this Space file. Anyone could have."),
        "{checked}"
    );

    // With a broken rule, the error has the code, the line, what to do and what the user would read.
    set(d, "copying-out = \"ask\"", "copying-out = \"allow\"");
    let no = tool(d, &["check", "space"]);
    assert_eq!(no.status.code(), Some(1));
    let said = err(&no);
    assert!(
        said.contains("space.toml:")
            && said.contains("SF-209")
            && said.contains("asks.copying_out"),
        "{said}"
    );
    assert!(
        said.contains("asks for something a Space file may not"),
        "{said}"
    );
    let v = json(tool(d, &["check", "space", "--json"]));
    assert_eq!(
        (v["ok"].as_bool(), v["refused"][0]["code"].as_str()),
        (Some(false), Some("SF-209"))
    );
    assert!(v["refused"][0]["line"].as_u64().is_some());
    set(d, "copying-out = \"allow\"", "copying-out = \"block\"");

    // Packing the same folder twice gives the same bytes.
    ok(tool(d, &["pack", "space", "-o", "a.sealedoff"]));
    ok(tool(d, &["pack", "space", "-o", "b.sealedoff"]));
    assert_eq!(
        std::fs::read(d.join("a.sealedoff")).unwrap(),
        std::fs::read(d.join("b.sealedoff")).unwrap()
    );
    // An existing file is not overwritten.
    assert_eq!(
        tool(d, &["pack", "space", "-o", "a.sealedoff"])
            .status
            .code(),
        Some(2)
    );

    let shown = json(tool(d, &["show", "a.sealedoff", "--json"]));
    assert_eq!(shown["id"], "example.acme.desk");
    assert_eq!(shown["marked_by"], serde_json::Value::Null);
    assert_eq!(shown["parts"][0]["kind"], "files");
    assert!(ok(tool(d, &["show", "a.sealedoff", "--list"])).contains("welcome.txt"));
    assert!(ok(tool(d, &["check", "a.sealedoff"])).contains("Never lets text be copied out"));

    ok(tool(d, &["unpack", "a.sealedoff", "back"]));
    assert_eq!(
        std::fs::read_to_string(d.join("back/files/welcome.txt")).unwrap(),
        "hello\n"
    );
    assert!(d.join("back/card.json").exists());
}

/// Marks a Space file, checks the mark in every way, hands on to a new key, and compares a newer
/// version.
#[test]
fn a_maker_marks_a_space_file_and_hands_the_key_on() {
    let d = tempfile::tempdir().unwrap();
    let d = d.path();
    ok(tool(
        d,
        &[
            "new",
            "space",
            "--id",
            "example.acme.desk",
            "--name",
            "Acme Desk",
        ],
    ));
    // The new table goes at the end of the card, because in TOML every line after a table's name
    // belongs to that table.
    let p = d.join("space/space.toml");
    let t = std::fs::read_to_string(&p).unwrap();
    std::fs::write(&p, format!("{t}\n[maker]\nwebsite = \"acme.example\"\n")).unwrap();

    let public = ok(tool(d, &["key", "new", "-o", "maker.key"]));
    let public = public.trim();
    assert!(public.starts_with("sealedoff-maker-v1:"));
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(d.join("maker.key"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(
        ok(tool(d, &["key", "show", "--key-file", "maker.key"])).trim(),
        public
    );

    ok(tool(
        d,
        &[
            "pack",
            "space",
            "-o",
            "desk.sealedoff",
            "--key-file",
            "maker.key",
        ],
    ));
    let v = json(tool(d, &["verify", "desk.sealedoff", "--json"]));
    assert_eq!(
        (v["marked_by"].as_str(), v["website"].as_str()),
        (Some(public), Some("acme.example"))
    );
    assert!(ok(tool(d, &["check", "desk.sealedoff"]))
        .contains("says it is from acme.example. SealedOff has not checked."));
    ok(tool(d, &["verify", "desk.sealedoff", "--key", public]));
    // The output says that SealedOff does not check the website yet.
    assert!(ok(tool(d, &["verify", "desk.sealedoff"]))
        .contains("from acme.example. SealedOff does not check that yet."));

    // The website's file names the key.
    let site = tool(d, &["key", "website", public]);
    std::fs::write(d.join("site.json"), out(&site)).unwrap();
    assert!(ok(tool(
        d,
        &["verify", "desk.sealedoff", "--website-file", "site.json"]
    ))
    .contains("says of this key: yes"));

    // A key file that others can read is refused.
    std::fs::set_permissions(d.join("maker.key"), std::fs::Permissions::from_mode(0o644)).unwrap();
    let no = tool(d, &["sign", "desk.sealedoff", "--key-file", "maker.key"]);
    assert_eq!(no.status.code(), Some(2));
    assert!(err(&no).contains("chmod 600"));
    std::fs::set_permissions(d.join("maker.key"), std::fs::Permissions::from_mode(0o600)).unwrap();

    // The old key hands on to a new one.
    let new_public = ok(tool(d, &["key", "new", "-o", "new.key"]));
    ok(tool(
        d,
        &[
            "key",
            "rotate",
            "--key-file",
            "maker.key",
            "--to",
            new_public.trim(),
            "--id",
            "example.acme.desk",
            "-o",
            "hand.txt",
        ],
    ));
    ok(tool(
        d,
        &[
            "sign",
            "desk.sealedoff",
            "--key-file",
            "new.key",
            "--hand-over",
            "hand.txt",
            "-o",
            "desk2.sealedoff",
        ],
    ));
    let v = json(tool(d, &["verify", "desk2.sealedoff", "--json"]));
    assert_eq!(
        (v["marked_by"].as_str(), v["handed_on"].as_u64()),
        (Some(new_public.trim()), Some(1))
    );
    // Whoever knows the old key still recognises the maker, but the old website file does not name
    // the new key.
    ok(tool(d, &["verify", "desk2.sealedoff", "--key", public]));
    assert_eq!(
        tool(
            d,
            &["verify", "desk2.sealedoff", "--website-file", "site.json"]
        )
        .status
        .code(),
        Some(1)
    );
    // Another maker's key did not mark this Space file.
    ok(tool(d, &["key", "new", "-o", "stranger.key"]));
    let stranger = ok(tool(d, &["key", "show", "--key-file", "stranger.key"]));
    let no = tool(d, &["verify", "desk.sealedoff", "--key", stranger.trim()]);
    assert_eq!(no.status.code(), Some(1));
    // The error says that the mark is by another key, and not that the mark is broken.
    assert!(err(&no).contains("by another key") && !err(&no).contains("SF-311"));

    // The secret key is never printed.
    let secret = std::fs::read_to_string(d.join("maker.key")).unwrap();
    for o in [
        tool(d, &["key", "show", "--key-file", "maker.key"]),
        tool(d, &["verify", "desk.sealedoff"]),
    ] {
        assert!(!out(&o).contains(secret.trim()) && !err(&o).contains(secret.trim()));
    }

    // `diff` says what changed in a newer version.
    set(d, "version = \"0.1.0\"", "version = \"0.2.0\"");
    set(d, "internet    = \"any\"", "internet    = \"none\"");
    ok(tool(
        d,
        &[
            "pack",
            "space",
            "-o",
            "desk3.sealedoff",
            "--key-file",
            "maker.key",
        ],
    ));
    let v = json(tool(
        d,
        &["diff", "desk.sealedoff", "desk3.sealedoff", "--json"],
    ));
    assert_eq!(
        (
            v["newer"].as_bool(),
            v["same_maker"].as_bool(),
            v["sheet_changed"].as_bool()
        ),
        (Some(true), Some(true), Some(true))
    );
}

/// A small Space file becomes a link and a button, a large one does not, and a locked one opens
/// only with its password.
#[test]
fn a_small_space_file_is_a_link_and_a_locked_one_needs_its_password() {
    let d = tempfile::tempdir().unwrap();
    let d = d.path();
    ok(tool(d, &["new", "space"]));
    ok(tool(d, &["pack", "space", "-o", "small.sealedoff"]));
    let link = ok(tool(d, &["link", "small.sealedoff"]));
    assert!(link.starts_with("https://sealedoff.app/add#z1."));
    let badge = ok(tool(d, &["badge", link.trim()]));
    assert!(badge.contains("Add My Space to SealedOff") && badge.contains(link.trim()));
    assert_eq!(
        tool(d, &["badge", "https://sealedoff.app/add#z1.AAAA"])
            .status
            .code(),
        Some(1)
    );

    // A Space file with more than a card is too large for a link.
    let mut seed = 7u64;
    let noise: Vec<u8> = (0..20_000)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as u8
        })
        .collect();
    std::fs::write(d.join("space/files/noise.bin"), noise).unwrap();
    ok(tool(d, &["pack", "space", "-o", "big.sealedoff"]));
    let no = tool(d, &["link", "big.sealedoff"]);
    assert_eq!(no.status.code(), Some(1));
    assert!(err(&no).contains("Too large for a link"));

    // A Space file is locked with a password from standard input.
    ok(with_stdin(
        d,
        &[
            "pack",
            "space",
            "-o",
            "locked.sealedoff",
            "--password-stdin",
        ],
        "five words for a file\n",
    ));
    let no = tool(d, &["show", "locked.sealedoff"]);
    assert_eq!(no.status.code(), Some(1));
    assert!(err(&no).contains("SF-301"));
    let no = with_stdin(
        d,
        &["show", "locked.sealedoff", "--password-stdin"],
        "not the password\n",
    );
    assert_eq!(no.status.code(), Some(1));
    assert!(err(&no).contains("SF-302"));
    let shown = ok(with_stdin(
        d,
        &["show", "locked.sealedoff", "--password-stdin", "--json"],
        "five words for a file\n",
    ));
    assert!(shown.contains("\"locked\":\"standard\""), "{shown}");
    // Refused before anything is asked, so it is the same with a terminal and without; and what may
    // be a password is not said back.
    let no = tool(d, &["show", "locked.sealedoff", "--password", "typed-here"]);
    assert_eq!(no.status.code(), Some(2));
    assert!(err(&no).contains("typed at a prompt") && !err(&no).contains("typed-here"));

    // When two locked files are compared, the password is read once and used for both.
    let both = [
        "diff",
        "locked.sealedoff",
        "locked.sealedoff",
        "--password-stdin",
    ];
    ok(with_stdin(d, &both, "five words for a file\n"));
    // A password that is too long is an error; it is not cut off.
    let no = with_stdin(
        d,
        &["show", "locked.sealedoff", "--password-stdin"],
        &"x".repeat(5000),
    );
    assert_eq!(no.status.code(), Some(2));
    assert!(err(&no).contains("too long"));
    for fd in ["-1", "0", "1", "2", "nine"] {
        let no = tool(d, &["show", "locked.sealedoff", "--password-fd", fd]);
        assert_eq!(no.status.code(), Some(2), "{fd}");
        assert!(
            err(&no).contains("--password-fd needs"),
            "{fd}: {}",
            err(&no)
        );
    }
}

/// A command that fails leaves neither a half-written file nor a folder.
#[test]
fn what_fails_part_way_leaves_nothing_behind() {
    let d = tempfile::tempdir().unwrap();
    let d = d.path();
    ok(tool(d, &["new", "space"]));
    std::fs::write(d.join("space/files/note.txt"), "hello").unwrap();
    ok(tool(d, &["pack", "space", "-o", "a.sealedoff"]));
    // An existing file is replaced only with `--replace`, and then as a whole.
    let was = std::fs::read(d.join("a.sealedoff")).unwrap();
    let no = tool(d, &["pack", "space", "-o", "a.sealedoff"]);
    assert_eq!(no.status.code(), Some(2));
    assert!(err(&no).contains("--replace"));
    assert_eq!(std::fs::read(d.join("a.sealedoff")).unwrap(), was);
    // In a folder that is not writable, nothing is left behind.
    std::fs::create_dir(d.join("shut")).unwrap();
    use std::os::unix::fs::PermissionsExt;
    let shut = |mode| {
        std::fs::set_permissions(d.join("shut"), std::fs::Permissions::from_mode(mode)).unwrap()
    };
    shut(0o500);
    let no = tool(d, &["pack", "space", "-o", "shut/b.sealedoff"]);
    shut(0o700);
    assert_eq!(no.status.code(), Some(2));
    assert_eq!(std::fs::read_dir(d.join("shut")).unwrap().count(), 0);
    let left: Vec<_> = std::fs::read_dir(d)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.ends_with(".writing"))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

/// A folder with `startup/` packs to a file that carries the script and its names, and unpacks to the
/// same folder again. Without a `run` that can be run it is refused.
#[test]
fn a_start_up_script_travels_in_the_file() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    ok(tool(d.path(), &["new", "site", "--id", "org.example.site"]));
    let startup = d.path().join("site/startup");
    std::fs::create_dir(&startup).unwrap();
    std::fs::write(startup.join("run"), "#!/bin/sh\necho ready\n").unwrap();
    std::fs::write(startup.join("names"), "# ours\nfiles.example.org\n").unwrap();
    std::fs::write(startup.join(".DS_Store"), "x").unwrap();
    let refused = tool(d.path(), &["check", "site"]);
    assert!(err(&refused).contains("SF-223"), "{}", err(&refused));
    let may_run = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(startup.join("run"), may_run).unwrap();
    ok(tool(d.path(), &["pack", "site", "-o", "a.sealedoff"]));
    let card = json(tool(d.path(), &["show", "a.sealedoff", "--list", "--json"]));
    assert_eq!(card["card"]["format"], 2);
    assert_eq!(card["card"]["startup"]["names"][0], "files.example.org");
    assert_eq!(card["entries"].as_array().unwrap().len(), 2, "{card}");
    ok(tool(d.path(), &["check", "a.sealedoff"]));
    ok(tool(d.path(), &["unpack", "a.sealedoff", "again"]));
    ok(tool(d.path(), &["pack", "again", "-o", "b.sealedoff"]));
    let read = |n: &str| std::fs::read(d.path().join(n)).unwrap();
    assert_eq!(read("a.sealedoff"), read("b.sealedoff"));
}

#[test]
fn the_tool_says_which_format_it_writes() {
    let d = tempfile::tempdir().unwrap();
    let one = ok(tool(d.path(), &["version"]));
    assert!(one.contains("format 1"), "{one}");
    assert_eq!(ok(tool(d.path(), &["--version"])), one);
    assert!(ok(tool(d.path(), &["help"])).contains("sealedoff version"));
}

#[test]
fn the_tool_explains_every_code_and_says_what_a_card_may_say() {
    let d = tempfile::tempdir().unwrap();
    let d = d.path();
    let all = ok(tool(d, &["explain"]));
    assert!(all.lines().count() >= 50);
    for line in all.lines() {
        let code = line.split_whitespace().next().unwrap();
        let one = ok(tool(d, &["explain", code]));
        assert!(
            one.contains("Do:") && one.contains("A person reads:"),
            "{one}"
        );
    }
    assert_eq!(tool(d, &["explain", "SF-999"]).status.code(), Some(2));
    let schema: serde_json::Value = serde_json::from_str(&ok(tool(d, &["schema"]))).unwrap();
    assert_eq!(
        schema["asks"]["copying-out"],
        serde_json::json!(["ask", "block"])
    );
    assert_eq!(schema["symbols"].as_array().unwrap().len(), 16);
    assert_eq!(tool(d, &["nonsense"]).status.code(), Some(2));
    assert!(ok(tool(d, &[])).contains("sealedoff new"));
    // A file of another kind is refused.
    std::fs::write(d.join("x.sealedoff"), b"PK\x03\x04 a zip").unwrap();
    let no = tool(d, &["check", "x.sealedoff", "--json"]);
    assert_eq!(no.status.code(), Some(1));
    assert_eq!(json(no)["refused"][0]["code"], "SF-101");
}

/// Every card that `GUIDE.md` shows is checked by the tool itself, so the guide cannot teach a
/// mistake.
#[test]
fn every_card_in_the_guide_breaks_no_rule() {
    let guide = include_str!("../GUIDE.md");
    let dir = tempfile::tempdir().unwrap();
    let mut cards = 0;
    for (n, block) in guide.split("```toml\n").skip(1).enumerate() {
        let folder = dir.path().join(format!("card-{n}"));
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(
            folder.join("space.toml"),
            block.split("```").next().unwrap(),
        )
        .unwrap();
        let o = tool(dir.path(), &["check", folder.to_str().unwrap(), "--json"]);
        assert!(o.status.success(), "card {n} of the guide: {}", out(&o));
        cards += 1;
    }
    assert_eq!(cards, 3);
    assert_eq!(ok(tool(dir.path(), &["guide"])), guide);
}

/// What scripts and assistants rely on: every outcome is one JSON document, all mistakes of a card
/// are reported in one run with their lines, and every error names the next step.
#[test]
fn every_outcome_is_one_json_document_and_every_mistake_is_named() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let wiki = d.join("wiki");
    ok(tool(
        d,
        &[
            "new",
            "wiki",
            "--id",
            "org.example.wiki",
            "--name",
            "Team wiki",
            "--open",
            "https://wiki.example.org/start",
        ],
    ));
    let v = json(tool(d, &["check", "wiki", "--json"]));
    assert_eq!(v["ok"], true);
    assert_eq!(v["card"]["asks"]["websites"][0], "wiki.example.org");
    assert_eq!(
        v["card"]["open"][0]["address"],
        "https://wiki.example.org/start"
    );

    // Six mistakes are reported in one run: two unknown names, two wrong requests, a version and a
    // name that is too long.
    let good = std::fs::read_to_string(wiki.join("space.toml")).unwrap();
    change(&wiki, "color   = ", "colour  = ");
    change(&wiki, "\"0.1.0\"", "\"1.0\"");
    change(
        &wiki,
        "name    = \"Team wiki\"",
        "name    = \"A name that is a good deal longer than forty characters\"",
    );
    change(&wiki, "connection  = \"normal\"", "connection  = \"wifi\"");
    change(&wiki, "copying-out = \"ask\"", "copying-out = \"maybe\"");
    let mut t = std::fs::read_to_string(wiki.join("space.toml")).unwrap();
    t.push_str("\n[maker]\nname = \"x\"\nwebsite = \"example.org\"\n");
    let maker_line = t.lines().position(|l| l == "name = \"x\"").unwrap() + 1;
    std::fs::write(wiki.join("space.toml"), t).unwrap();
    let o = tool(d, &["check", "wiki", "--json"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(err(&o).is_empty(), "{}", err(&o));
    let v: serde_json::Value = serde_json::from_str(&out(&o)).unwrap();
    let refused = v["refused"].as_array().unwrap();
    let hint = |at: &str| {
        let r = refused
            .iter()
            .find(|r| r["at"] == at)
            .unwrap_or_else(|| panic!("{at}: {v}"));
        (
            r["line"].as_u64().unwrap() as usize,
            r["hint"].as_str().unwrap().to_string(),
        )
    };
    assert_eq!(refused.len(), 6, "{v}");
    assert!(hint("colour").1.contains("Did you mean `color`?"));
    assert_eq!(hint("maker.name").0, maker_line);
    assert!(hint("asks.connection")
        .1
        .contains("normal, tor, pihole, vpn"));
    assert!(hint("asks.copying_out").1.contains("ask, block"));
    assert!(hint("version").1.contains("1.2.0"));
    assert!(hint("name").1.contains("at most 40"));
    std::fs::write(wiki.join("space.toml"), good).unwrap();

    // Every error names the next step, as text and as JSON.
    for (args, code, holds) in [
        (vec!["chekc", "wiki"], 2, "Did you mean `sealedoff check`?"),
        (vec!["pack", "wiki", "--jsno"], 2, "Did you mean --json?"),
        (vec!["show", "nothing.sealedoff"], 2, "nothing.sealedoff"),
        (vec!["show", "wiki"], 2, "is a folder"),
        (vec!["pack"], 2, "sealedoff pack <folder>"),
        (vec!["explain", "SF-999"], 2, "sealedoff explain"),
    ] {
        let o = tool(d, &args);
        assert_eq!(o.status.code(), Some(code), "{args:?}");
        assert!(err(&o).contains(holds), "{args:?}: {}", err(&o));
        let mut with = args.clone();
        with.push("--json");
        let o = tool(d, &with);
        assert_eq!(o.status.code(), Some(code), "{with:?}");
        let v: serde_json::Value = serde_json::from_str(&out(&o)).unwrap();
        assert_eq!(v["ok"], false, "{with:?}");
        assert!(
            v["error"]["says"].is_string() && err(&o).is_empty(),
            "{with:?}"
        );
    }
    let schema = json(tool(d, &["schema"]));
    for field in [
        "maker.website",
        "questions[].help",
        "asks.copying-out",
        "asks.unlock",
        "open[].window",
    ] {
        assert!(schema["fields"][field]["what"].is_string(), "{field}");
    }
    for c in [
        "new", "check", "pack", "show", "unpack", "sign", "verify", "link", "badge", "diff", "key",
        "explain", "schema", "guide",
    ] {
        let help = ok(tool(d, &["help", c]));
        assert!(help.starts_with(&format!("sealedoff {c}")), "{c}");
        assert_eq!(ok(tool(d, &[c, "--help"])), help, "{c}");
    }

    // No file is replaced without being asked for, and `diff` lists the changes field by field.
    ok(tool(d, &["pack", "wiki", "-o", "1.sealedoff"]));
    let again = tool(d, &["pack", "wiki", "-o", "1.sealedoff"]);
    assert_eq!(again.status.code(), Some(2));
    assert!(err(&again).contains("--replace"));
    assert_eq!(
        json(tool(
            d,
            &["pack", "wiki", "-o", "1.sealedoff", "--replace", "--json"]
        ))["ok"],
        true
    );
    change(&wiki, "\"0.1.0\"", "\"0.2.0\"");
    change(
        &wiki,
        "[\"wiki.example.org\"]",
        "[\"wiki.example.org\", \"cdn.example.net\"]",
    );
    ok(tool(d, &["pack", "wiki", "-o", "2.sealedoff"]));
    let v = json(tool(d, &["diff", "1.sealedoff", "2.sealedoff", "--json"]));
    assert_eq!(
        v["changed"],
        serde_json::json!(["asks.websites", "version"])
    );
    assert_eq!(
        (&v["newer"], &v["sheet_changed"], &v["is_an_update"]),
        (&true.into(), &true.into(), &false.into())
    );

    // When the caller asks about a key, an unmarked file gives the answer no.
    ok(tool(d, &["key", "new", "-o", "k"]));
    let key = ok(tool(d, &["key", "show", "--key-file", "k"]));
    assert_eq!(
        tool(d, &["verify", "2.sealedoff", "--key", key.trim()])
            .status
            .code(),
        Some(1)
    );
}

/// Unpacking and packing again gives the same bytes, and a link that points outside the files is
/// reported with its target.
#[test]
fn an_unpacked_space_file_packs_again_and_links_are_named() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    ok(tool(
        d,
        &["new", "a", "--id", "com.example.a", "--name", "Links"],
    ));
    let files = d.join("a/files");
    std::fs::create_dir(files.join("in")).unwrap();
    std::fs::write(files.join("in/x"), "x").unwrap();
    std::os::unix::fs::symlink("/etc/hosts", files.join("hosts")).unwrap();
    std::os::unix::fs::symlink("../in/x", files.join("in/near")).unwrap();
    let mut t = std::fs::read_to_string(d.join("a/space.toml")).unwrap();
    t.push_str("\n[[questions]]\nid = \"some-one\"\nkind = \"yes-no\"\nlabel = \"Well?\"\n\n[lang.de.questions.some-one]\nlabel = \"Nun?\"\n");
    std::fs::write(d.join("a/space.toml"), t).unwrap();
    let notes = json(tool(d, &["check", "a", "--json"]))["notes"].to_string();
    assert!(notes.contains("hosts is a link to /etc/hosts"), "{notes}");
    assert!(!notes.contains("in/near"), "{notes}");
    ok(tool(d, &["pack", "a", "-o", "1.sealedoff"]));
    let v = json(tool(d, &["show", "1.sealedoff", "--list", "--json"]));
    let entries = v["entries"].as_array().unwrap();
    assert!(entries
        .iter()
        .any(|e| e["path"] == "hosts" && e["to"] == "/etc/hosts"));
    ok(tool(d, &["unpack", "1.sealedoff", "b"]));
    ok(tool(d, &["pack", "b", "-o", "2.sealedoff"]));
    assert_eq!(
        std::fs::read(d.join("1.sealedoff")).unwrap(),
        std::fs::read(d.join("2.sealedoff")).unwrap()
    );
}

/// `sealedoff schema | head` ends without an error message.
#[test]
fn a_closed_pipe_ends_it_quietly() {
    let mut c = Command::new(env!("CARGO_BIN_EXE_sealedoff"))
        .arg("schema")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(c.stdout.take());
    let o = c.wait_with_output().unwrap();
    assert!(!err(&o).contains("panicked"), "{}", err(&o));
}

/// Nothing in `files/` is left out silently, an unreadable file is named, and another command's
/// switch is an error.
#[test]
fn what_cannot_be_packed_is_refused_by_name() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    ok(tool(
        d,
        &["new", "a", "--id", "com.example.a", "--name", "Whole"],
    ));
    let files = d.join("a/files");
    std::fs::create_dir(files.join("in")).unwrap();
    std::fs::write(files.join("ok.txt"), "x").unwrap();
    std::fs::write(files.join("in/bad\tname"), "x").unwrap();
    assert!(Command::new("mkfifo")
        .arg(files.join("pipe"))
        .status()
        .unwrap()
        .success());
    for command in ["check", "pack"] {
        let o = tool(d, &[command, "a", "--json"]);
        assert_eq!(o.status.code(), Some(1), "{command}");
        let v: serde_json::Value = serde_json::from_str(&out(&o)).unwrap();
        let said: Vec<(&str, &str)> = v["refused"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (r["code"].as_str().unwrap(), r["at"].as_str().unwrap()))
            .collect();
        assert_eq!(
            said,
            [("SF-408", "in/bad\\tname"), ("SF-403", "pipe")],
            "{command}"
        );
    }
    std::fs::remove_file(files.join("pipe")).unwrap();
    std::fs::remove_file(files.join("in/bad\tname")).unwrap();
    std::fs::set_permissions(files.join("ok.txt"), std::fs::Permissions::from_mode(0o000)).unwrap();
    // This works only for a user who is not root, because root can read every file.
    if std::fs::File::open(files.join("ok.txt")).is_err() {
        let o = tool(d, &["check", "a"]);
        assert_eq!(o.status.code(), Some(2));
        assert!(err(&o).contains("ok.txt"), "{}", err(&o));
    }
    std::fs::set_permissions(files.join("ok.txt"), std::fs::Permissions::from_mode(0o644)).unwrap();
    ok(tool(d, &["check", "a"]));
    let o = tool(d, &["check", "a", "--list"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(err(&o).contains("`sealedoff check` has no switch --list"));
}
