// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Handles the maker's key and the mark it makes on a Space file: `key`, `sign` and `verify`.
//!
//! A mark is a signature. It shows that two Space files come from the same maker; it does not show
//! who that is, or that the file is good. A maker who changes keys signs a *hand-over* with the old
//! key, so that the new key still counts as the same maker's.
//!
//! How it works:
//! 1. `key new` makes a key pair, and `key show` prints the public key.
//! 2. `key rotate` writes a hand-over from the old key to a new one.
//! 3. `key website` writes the file with which a maker's website names its keys.
//! 4. `sign` marks a packed Space file, and `verify` says whose mark it has.
//!
//! Where it fits:
//! - Called by `mod.rs` beside it. The signatures are made and checked in
//!   `crates/spacefile/src/mark.rs`.
//! - SealedOff does not fetch the website's file yet. `verify --website-file` checks a copy that
//!   the caller fetched.

use crate::args::Args;
use crate::files::*;
use crate::say::*;
use sealedoff_spacefile::card;
use sealedoff_spacefile::mark::{HandOver, Key, SecretKey, Theirs, WebsiteFile, WEBSITE_PATH};
use sealedoff_spacefile::source::{self, NotSigned};
use std::path::PathBuf;

/// `sealedoff key`: runs `new`, `show`, `rotate` or `website`. The secret key is written only to
/// the file of `key new` and is never printed.
pub(crate) fn key(a: &Args) -> Result<(), Fail> {
    match a.word(1, "key command: new, show, rotate or website")? {
        "new" => {
            let Some(path) = &a.out else {
                return Err(
                    usage("`sealedoff key new` needs -o <file> for the secret key.")
                        .try_("sealedoff help key"),
                );
            };
            let key = SecretKey::generate()
                .map_err(|e| usage(format!("A new key could not be made: {e}.")))?;
            write_new(path, format!("{}\n", *key.text()).as_bytes(), true)?;
            let public = key.public().text();
            done(
                serde_json::json!({ "public": public, "secret_file": path }),
                || {
                    println!("{public}");
                    eprintln!("The secret key is in {}. Keep it to yourself, and keep a copy: without it you cannot update your Space files.", path.display());
                },
            );
        }
        "show" => {
            let key = a.secret_key()?.ok_or_else(|| {
                usage("`sealedoff key show` needs --key-file <file>.").try_("sealedoff help key")
            })?;
            let public = key.public().text();
            done(serde_json::json!({ "public": public }), || {
                println!("{public}")
            });
        }
        "rotate" => {
            let old = a.secret_key()?.ok_or_else(|| {
                usage("`sealedoff key rotate` needs the old key: --key-file <file>.")
                    .try_("sealedoff help key")
            })?;
            let to = a.to.as_deref().and_then(Key::parse).ok_or_else(|| {
                usage("`sealedoff key rotate` needs --to <the new public key>.")
                    .try_("sealedoff help key")
            })?;
            let id = a.id.as_deref().filter(|i| card::id_ok(i)).ok_or_else(|| {
                usage("`sealedoff key rotate` needs --id <the Space file's id>.")
                    .try_("sealedoff help key")
            })?;
            if to == old.public() {
                return Err(usage("The new key is the old key."));
            }
            let text = format!("{}\n", old.hand_over(id, &to).text());
            if let Some(path) = &a.out {
                write_new(path, text.as_bytes(), false)?;
            }
            done(
                serde_json::json!({ "hand_over": text.trim_end(), "file": a.out }),
                || {
                    if a.out.is_none() {
                        print!("{text}");
                    }
                },
            );
        }
        "website" => {
            let keys = |v: &[String]| {
                v.iter()
                .map(|k| Key::parse(k))
                .collect::<Option<Vec<Key>>>()
                .ok_or_else(|| usage("That is not a maker's public key (`sealedoff key show --key-file <file>` prints one)."))
            };
            let file = WebsiteFile {
                keys: keys(&a.words[2..])?,
                retired: keys(&a.retired)?,
            };
            if file.keys.is_empty() && file.retired.is_empty() {
                return Err(
                    usage("`sealedoff key website` needs your public key or keys.")
                        .try_("sealedoff help key"),
                );
            }
            let text = file.text();
            done(
                serde_json::json!({ "serve_at": WEBSITE_PATH, "text": text }),
                || {
                    print!("{text}");
                    eprintln!("Serve this at {WEBSITE_PATH} on your website, over https.");
                },
            );
        }
        other => {
            return Err(usage(format!(
                "There is no `sealedoff key {other}`: it is new, show, rotate or website."
            ))
            .try_("sealedoff help key"))
        }
    };
    Ok(())
}

/// `sealedoff sign`: marks a packed Space file with the maker's key. The file is replaced unless
/// `-o` names another. Its password is needed if it is locked.
pub(crate) fn sign(a: &Args) -> Result<(), Fail> {
    let path = a.word(1, "Space file")?;
    let key = a.secret_key()?.ok_or_else(|| {
        usage("`sealedoff sign` needs your maker's key: --key-file <file>, or SEALEDOFF_MAKER_KEY. `sealedoff key new -o <file>` makes one.")
            .try_("sealedoff help key")
    })?;
    // Read the hand-overs that lead from older keys to this one.
    let mut hand_overs = Vec::new();
    for f in &a.hand_over {
        let text = std::fs::read_to_string(f).map_err(at("the hand-over", f))?;
        hand_overs.push(HandOver::parse(&text).ok_or_else(|| {
            usage(format!(
                "{} is not a hand-over (`sealedoff key rotate` writes one).",
                f.display()
            ))
        })?);
    }
    // Write the marked file beside the old one, which it then replaces.
    let password = a.password(false)?;
    let mut f = open_file(path)?;
    let out = a.out.clone().unwrap_or_else(|| PathBuf::from(path));
    let mut file = New::begin(&out, true)?;
    source::sign(&mut f, password, &key, hand_overs, &mut file).map_err(|e| match e {
        NotSigned::Refused(r) => one(r),
        NotSigned::Write(e) => at("the file", &out)(e),
    })?;
    file.done()?;
    done(
        serde_json::json!({ "file": out, "marked_by": key.public().text() }),
        || println!("{}  marked by {}", out.display(), key.public().text()),
    );
    Ok(())
}

/// `sealedoff verify`: prints which key marked a Space file.
///
/// With `--key`, the answer is no unless that key made the mark or handed on to the one that did.
/// With `--website-file`, the answer is no if that file does not name the key, or lists it as
/// retired.
pub(crate) fn verify(a: &Args) -> Result<(), Fail> {
    let (_, _, o) = opened(a, a.word(1, "Space file")?)?;
    let Some(mark) = &o.mark else {
        if a.key.is_some() {
            return Err(no("It is not marked, so no key marked it."));
        }
        done(serde_json::json!({ "marked_by": null }), || {
            println!("Not marked: SealedOff will say nobody can tell who made it.")
        });
        return Ok(());
    };
    // Compare the mark with the key that the caller expects.
    let mut theirs = None;
    if let Some(want) = &a.key {
        let want = Key::parse(want).ok_or_else(|| {
            usage("--key takes a maker's public key, as `sealedoff key show --key-file <file>` prints it.")
        })?;
        if mark.key != want && !mark.follows(&want) {
            return Err(no(format!(
                "It is marked, whole, but by another key: {}. That is not the key given, nor one it was handed on to.",
                mark.key.text()
            )));
        }
    }
    // Look the key up in the website's file.
    if let Some(path) = &a.website_file {
        let bytes = std::fs::read(path).map_err(at("the website's file", path))?;
        let file = WebsiteFile::read(&bytes).ok_or_else(|| {
            usage(format!(
                "{} is not a maker's website file (`sealedoff key website` writes one).",
                path.display()
            ))
        })?;
        theirs = Some(file.says(&mark.key));
    }
    let says = theirs.map(|t| match t {
        Theirs::Yes => "yes",
        Theirs::Retired => "retired",
        Theirs::No => "no",
    });
    // As JSON, a no also says what the file told, so the document is printed here and not by `main`.
    let vouched = !matches!(theirs, Some(Theirs::No | Theirs::Retired));
    if !vouched {
        let mut f = no(format!(
            "The website's file says of this key: {}.",
            says.unwrap_or("no")
        ));
        if json() {
            println!(
                "{}",
                serde_json::json!({ "ok": false, "marked_by": mark.key.text(), "website_file_says": says, "error": { "kind": "no", "says": f.says } })
            );
            f.says.clear();
        }
        return Err(f);
    }
    done(
        serde_json::json!({ "marked_by": mark.key.text(), "handed_on": mark.hand_overs.len(), "website": o.card.maker.as_ref().map(|m| &m.website), "website_file_says": says }),
        || {
            println!("Marked by {}", mark.key.text());
            if let Some(m) = &o.card.maker {
                println!(
                    "Says it is from {0}. SealedOff does not check that yet. To check it yourself, fetch \
                     https://{0}{WEBSITE_PATH} and give it to --website-file.",
                    m.website
                );
            }
            if let Some(s) = says {
                println!("The website's file says of this key: {s}");
            }
        },
    );
    Ok(())
}
