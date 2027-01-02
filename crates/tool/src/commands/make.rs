// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Makes, checks, packs and unpacks a maker's folder: `new`, `check`, `pack` and `unpack`.
//!
//! A maker works in a folder with the card, `space.toml`, and the files that go into the Space's
//! home. Packing turns that folder into one Space file; unpacking turns a Space file back into such
//! a folder.
//!
//! How it works:
//! 1. `new` writes a folder with a card that explains itself.
//! 2. `check` reports every broken rule in a folder or a Space file at once, or prints the sheet
//!    that the user will read.
//! 3. `pack` writes the Space file, with a mark if a key was given and locked if a password was
//!    given.
//! 4. `unpack` writes the card in both its forms and unpacks each part into a folder.
//!
//! Where it fits:
//! - Called by `mod.rs` beside it. `../files.rs` does the reading and writing.
//! - `crates/spacefile/src/source.rs` reads `space.toml` and knows the rules for a folder.

use crate::args::Args;
use crate::files::*;
use crate::say::*;
use sealedoff_spacefile::archive::{self, Unpack};
use sealedoff_spacefile::card;
use sealedoff_spacefile::container;
use sealedoff_spacefile::seal::Cost;
use sealedoff_spacefile::source::{self, Found};
use sealedoff_spacefile::{Code, PartKind, Refusal, Where, ENDING};
use std::path::{Path, PathBuf};

/// Returns the text of a new card. With `open`, the Space is for one website: its browser opens
/// that address, and it may reach only that website.
fn starter_for(id: &str, name: &str, open: Option<&str>) -> Result<String, Fail> {
    let text = source::starter(id, name);
    let Some(address) = open else {
        return Ok(text);
    };
    let wrong = || {
        usage("--open takes an address like https://wiki.example.org/ : https://, a website's name, a path.")
    };
    let parsed = card::address(address).ok_or_else(wrong)?;
    let website = parsed.website.ok_or_else(wrong)?;
    // The address replaces lines of the starting card, so each line has to be there.
    let swap = |text: String, from: &str, to: &str| -> Result<String, Fail> {
        if !text.contains(from) {
            return Err(usage("the starting card is not as this tool expects"));
        }
        Ok(text.replacen(from, to, 1))
    };
    let text = swap(
        text,
        "# [[open]]\n# app     = \"firefox\"\n# address = \"https://app.example.org/\"\n",
        &format!("[[open]]\napp     = \"firefox\"\naddress = \"{address}\"\n"),
    )?;
    let text = swap(text, "internet    = \"any\" ", "internet    = \"listed\"")?;
    swap(
        text,
        "# websites  = [\"app.example.org\"]",
        &format!("websites    = [\"{website}\"]   # every website it needs: a page's pictures and sign-in often come from others"),
    )
}

/// `sealedoff new`: makes a folder to start from. Fails if the folder is there already, or if the
/// id, the name or the address breaks a rule.
pub(crate) fn new(a: &Args) -> Result<(), Fail> {
    let folder = Path::new(a.word(1, "folder to make")?);
    let id =
        a.id.clone()
            .unwrap_or_else(|| "example.you.my-space".into());
    let name = a.name.clone().unwrap_or_else(|| "My Space".into());
    let text = starter_for(&id, &name, a.open.as_deref())?;
    // Check the card before anything is written, because the id and the name come from the user.
    let (card, broken) = source::read(&text);
    let card = match card {
        Some(c) if broken.is_empty() => c,
        _ => return Err(refused(broken)),
    };
    let rules = card.check(true);
    if !rules.is_empty() {
        return Err(refused(
            rules
                .into_iter()
                .map(|r| Found {
                    line: source::line_of(&text, &r.at),
                    hint: source::hint(&r),
                    refusal: r,
                })
                .collect(),
        ));
    }
    // Make the folder, its card and its empty `files` folder.
    std::fs::create_dir(folder).map_err(at("the new folder", folder))?;
    write_new(&folder.join(source::CARD_FILE), text.as_bytes(), false)?;
    let files = folder.join(source::FILES);
    std::fs::create_dir(&files).map_err(at("the new folder", &files))?;
    let next = [
        format!("sealedoff check {}", folder.display()),
        format!("sealedoff pack {} -o <file>.{ENDING}", folder.display()),
    ];
    done(
        serde_json::json!({ "folder": folder, "card": folder.join(source::CARD_FILE), "files": files, "next": next }),
        || {
            println!(
                "{}: fill in {}, put files for the Space's home into {}/, then `{}`.",
                folder.display(),
                source::CARD_FILE,
                source::FILES,
                next[0]
            );
        },
    );
    Ok(())
}

/// `sealedoff check`: reports every rule that a folder or a Space file breaks. If none is broken,
/// prints the sheet that the user will read, and notes on what SealedOff does not do yet.
pub(crate) fn check(a: &Args) -> Result<(), Fail> {
    let path = a.word(1, "folder or Space file")?;
    if is_folder(path) {
        // A folder is packed in memory, which checks every rule.
        let packed = folder_packed(path)?;
        let needs = packed.needs_mark();
        let mut notes = not_yet(&packed.card);
        notes.extend(links_out(&folder_links(Path::new(path))));
        let mut v = card_json(&packed.card, None);
        v["checked"] = "folder".into();
        v["needs_mark"] = needs.into();
        v["notes"] = serde_json::json!(notes);
        done(v, || {
            describe(&packed.card, None);
            if needs {
                println!("It needs a mark: pack it with --key-file, or SealedOff will not add it.");
            }
            for n in &notes {
                println!("Note: {n}");
            }
            println!("No rule broken. Next: sealedoff pack {path} -o <file>.{ENDING}");
        });
    } else {
        // A Space file is checked as a whole, so that every broken rule is reported at once.
        let mut f = open_file(path)?;
        let (session, o) = container::check_all(&mut f, a.password(false)?).map_err(|all| {
            let found = all.into_iter().map(|r| Found {
                hint: source::hint(&r),
                refusal: r,
                line: None,
            });
            refused(found.collect())
        })?;
        // Read the parts as the Space would unpack them, without writing anything, and check that
        // every program the card names is there and can be run.
        let listed = entries(&f, &session, &o.card)?;
        if let Some(p) = &o.card.programs {
            let files = listed
                .iter()
                .filter(|e| e.part == PartKind::Programs && e.what == 'f')
                .map(|e| (e.path.as_str(), e.mode));
            let missing = p.missing(files).into_iter().map(|at| Found {
                refusal: Refusal::new(Code::Programs, Where::Card, at),
                line: None,
                hint: None,
            });
            let missing: Vec<Found> = missing.collect();
            if !missing.is_empty() {
                return Err(refused(missing));
            }
        }
        // The same for the start-up script, whose file `run` it is.
        let runs = listed.iter().any(|e| {
            e.part == PartKind::Startup
                && e.what == 'f'
                && e.path == source::STARTUP_RUN
                && e.mode & 0o111 != 0
        });
        if o.card.startup.is_some() && !runs {
            return Err(refused(vec![Found {
                refusal: Refusal::new(Code::Startup, Where::Startup, source::STARTUP_RUN),
                line: None,
                hint: None,
            }]));
        }
        let marked = o.mark.as_ref().map(|m| &m.key);
        let notes = not_yet(&o.card);
        let mut v = card_json(&o.card, marked);
        v["checked"] = "file".into();
        v["size"] = o.size.into();
        v["sha256"] = serde_json::json!(o.sha256);
        v["locked"] = serde_json::json!(o.locked.map(Cost::name));
        v["notes"] = serde_json::json!(notes);
        done(v, || {
            describe(&o.card, marked);
            for n in &notes {
                println!("Note: {n}");
            }
            println!("No rule broken.");
        });
    }
    Ok(())
}

/// `sealedoff pack`: packs a folder into one Space file. Without `-o`, the file is named after the
/// last part of the card's id and its version.
pub(crate) fn pack(a: &Args) -> Result<(), Fail> {
    let folder = a.word(1, "folder to pack")?;
    if !is_folder(folder) {
        return Err(usage(format!(
            "{folder} is not a folder. `sealedoff pack` packs a maker's folder ({} and {}/): `sealedoff new <folder>` makes one.",
            source::CARD_FILE,
            source::FILES
        )));
    }
    // Collect what the maker should know before giving the file to others.
    let packed = folder_packed(folder)?;
    let key = a.secret_key()?;
    let unmarked = packed.needs_mark() && key.is_none();
    let mut warnings: Vec<String> = Vec::new();
    if unmarked {
        warnings.push("It needs a mark and was packed without one: SealedOff will not add it until it is signed (`sealedoff sign`).".into());
    }
    warnings.extend(not_yet(&packed.card));
    warnings.extend(links_out(&folder_links(Path::new(folder))));
    let out = a.out.clone().unwrap_or_else(|| {
        let name: String = packed
            .card
            .id
            .rsplit('.')
            .next()
            .unwrap_or("space")
            .to_string();
        PathBuf::from(format!("{name}-{}.{ENDING}", packed.card.version))
    });
    // Write the Space file. Until `done`, a failure leaves no file behind.
    let password = a.password(true)?;
    let cost = a.cost();
    let (id, version) = (packed.card.id.clone(), packed.card.version.clone());
    let parts = packed.card.parts.clone();
    let mut file = New::begin(&out, a.replace)?;
    packed
        .write(&mut file, key.as_ref(), password.map(|p| (p, cost)))
        .map_err(|e| usage(format!("It could not be packed: {e}.")))?;
    let (length, sha) = file.done()?;
    done(
        serde_json::json!({ "file": out, "size": length, "sha256": sha, "id": id, "version": version, "marked_by": key.as_ref().map(|k| k.public().text()), "locked": password.map(|_| cost.name()), "parts": parts, "warnings": warnings }),
        || {
            for w in &warnings {
                eprintln!("Note: {w}");
            }
            println!(
                "{}  {}  sha256 {sha}{}{}",
                out.display(),
                size(length),
                if password.is_some() {
                    "  locked with the password"
                } else {
                    ""
                },
                if key.is_some() { "  marked" } else { "" }
            );
        },
    );
    Ok(())
}

/// `sealedoff unpack`: turns a Space file into a folder that can be changed and packed again. If
/// anything fails, the folder is removed.
pub(crate) fn unpack(a: &Args) -> Result<(), Fail> {
    let (f, session, o) = opened(a, a.word(1, "Space file")?)?;
    let folder = Path::new(a.word(2, "folder to make")?);
    // Write the card exactly as it was packed.
    let new = Made::folder(folder)?;
    write_new(
        &folder.join("card.json"),
        &serde_json::to_vec_pretty(&o.card).expect("plain data"),
        false,
    )?;
    // Write it as `space.toml` too, which is what a maker edits and `pack` reads.
    write_new(
        &folder.join(source::CARD_FILE),
        source::to_toml(&o.card)
            .map_err(|e| {
                usage(format!(
                    "The card could not be written as {}: {e}.",
                    source::CARD_FILE
                ))
            })?
            .as_bytes(),
        false,
    )?;
    let mut made = vec![folder.join("card.json"), folder.join(source::CARD_FILE)];
    // Unpack each part into its own folder.
    for part in &o.card.parts {
        let into = folder.join(part_name(part.kind));
        std::fs::create_dir(&into).map_err(at("the new folder", &into))?;
        let unread = |e| usage(format!("The Space file could not be read: {e}."));
        let bytes = session
            .part(f.try_clone().map_err(unread)?, &o.card, part.kind)
            .map_err(unread)?;
        archive::unpack_into(
            bytes,
            part,
            &into,
            Unpack {
                owner: None,
                over: false,
            },
        )
        .map_err(one)?;
        made.push(into);
    }
    new.kept();
    done(
        serde_json::json!({ "folder": folder, "made": made, "next": format!("sealedoff check {}", folder.display()) }),
        || {
            println!("{}: {} (the card), card.json (the same, as packed){}. To change it: edit {0}/{1}, then `sealedoff pack {0}`.",
                folder.display(),
                source::CARD_FILE,
                o.card.parts.iter().map(|p| format!(", {}/", part_name(p.kind))).collect::<String>());
        },
    );
    Ok(())
}
