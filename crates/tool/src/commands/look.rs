// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Shows what a packed Space file holds, and what changed between two of them: `show` and `diff`.
//!
//! Where it fits:
//! - Called by `mod.rs` beside it. `opened` and `entries` in `../files.rs` read the Space files.
//! - `diff` tells a maker whether a newer file could update a Space made from the older one.
//!   SealedOff itself does not make such updates yet.

use crate::args::Args;
use crate::files::*;
use crate::say::*;
use sealedoff_spacefile::card;
use sealedoff_spacefile::code::shown;
use sealedoff_spacefile::seal::Cost;
use sealedoff_spacefile::sheet;

/// `sealedoff show`: prints what is in a Space file, and every entry of its parts with `--list`.
pub(crate) fn show(a: &Args) -> Result<(), Fail> {
    let (f, session, o) = opened(a, a.word(1, "Space file")?)?;
    let marked = o.mark.as_ref().map(|m| &m.key);
    let listed = if a.list {
        entries(&f, &session, &o.card)?
    } else {
        Vec::new()
    };
    let mut v = card_json(&o.card, marked);
    v["size"] = o.size.into();
    v["sha256"] = serde_json::json!(o.sha256);
    v["locked"] = serde_json::json!(o.locked.map(Cost::name));
    if a.list {
        v["entries"] = listed
            .iter()
            .map(|e| {
                serde_json::json!({
                    "part": part_name(e.part),
                    "kind": match e.what { 'd' => "folder", 'l' => "link", _ => "file" },
                    "mode": format!("{:04o}", e.mode),
                    "bytes": e.bytes,
                    "path": e.path,
                    "to": e.to,
                })
            })
            .collect();
    }
    done(v, || {
        describe(&o.card, marked);
        if let Some(cost) = o.locked {
            println!("Locked with a password ({})", cost.name());
        }
        println!("{}  sha256 {}", size(o.size), o.sha256);
        let mut last = None;
        for e in &listed {
            if last != Some(e.part) {
                println!("\n{}/", part_name(e.part));
                last = Some(e.part);
            }
            let to =
                e.to.as_ref()
                    .map(|t| format!(" -> {}", shown(t, MOST_SHOWN)))
                    .unwrap_or_default();
            let path = shown(&e.path, MOST_SHOWN);
            println!("{} {:04o} {:>10}  {path}{to}", e.what, e.mode, e.bytes);
        }
    });
    Ok(())
}

/// `sealedoff diff`: prints what changed from an older Space file to a newer one, and whether the
/// newer one could be an update of the older.
pub(crate) fn diff(a: &Args) -> Result<(), Fail> {
    let (_, _, old) = opened(a, a.word(1, "older Space file")?)?;
    let (_, _, new) = opened(a, a.word(2, "second, newer Space file")?)?;
    let (o, n) = (
        serde_json::to_value(&old.card).expect("plain"),
        serde_json::to_value(&new.card).expect("plain"),
    );
    /// Adds every field that differs between `o` and `n` to `out`, with its full place:
    /// `asks.websites` and not just `asks`.
    fn differ(
        at: &str,
        o: &serde_json::Value,
        n: &serde_json::Value,
        out: &mut Vec<serde_json::Value>,
    ) {
        match (o, n) {
            _ if o == n => {}
            (serde_json::Value::Object(a), serde_json::Value::Object(b)) => {
                let names: std::collections::BTreeSet<&String> = a.keys().chain(b.keys()).collect();
                for name in names {
                    let place = if at.is_empty() {
                        name.clone()
                    } else {
                        format!("{at}.{name}")
                    };
                    differ(
                        &place,
                        a.get(name).unwrap_or(&serde_json::Value::Null),
                        b.get(name).unwrap_or(&serde_json::Value::Null),
                        out,
                    );
                }
            }
            _ => out.push(serde_json::json!({ "field": at, "from": o, "to": n })),
        }
    }
    // Compare the two cards field by field. The parts are compared as a whole further down, because
    // their sizes and hashes tell a maker nothing.
    let mut changes = Vec::new();
    for f in o
        .as_object()
        .into_iter()
        .chain(n.as_object())
        .flat_map(|m| m.keys())
        .collect::<std::collections::BTreeSet<_>>()
    {
        if f != "parts" {
            differ(
                f,
                o.get(f).unwrap_or(&serde_json::Value::Null),
                n.get(f).unwrap_or(&serde_json::Value::Null),
                &mut changes,
            );
        }
    }
    let files_changed = old.card.parts != new.card.parts;
    let changed: Vec<String> = changes
        .iter()
        .filter_map(|c| c["field"].as_str().map(str::to_string))
        .collect();
    let sheet_changed = sheet::starts(&old.card) != sheet::starts(&new.card)
        || sheet::promise(&old.card) != sheet::promise(&new.card);
    // The maker is the same if the key is the same, or if the older key handed on to the newer one.
    let same_maker = match (&old.mark, &new.mark) {
        (Some(a), Some(b)) => a.key == b.key || b.follows(&a.key),
        (None, None) => true,
        _ => false,
    };
    let marked = old.mark.is_some() && new.mark.is_some();
    let newer = card::Version::parse(&new.card.version) > card::Version::parse(&old.card.version);
    let same_id = old.card.id == new.card.id;
    // An update has to come from the same maker, which only a mark can show.
    let update = same_id && newer && same_maker && marked;
    done(
        serde_json::json!({
            "from": { "id": old.card.id, "version": old.card.version },
            "to": { "id": new.card.id, "version": new.card.version },
            "same_id": same_id, "newer": newer, "same_maker": same_maker, "both_marked": marked,
            "is_an_update": update, "sealedoff_updates_spaces": false,
            "changed": changed, "changes": changes, "files_changed": files_changed,
            "sheet_changed": sheet_changed,
            "sheet": sheet::text(&new.card, new.mark.is_some()),
        }),
        || {
            println!(
                "{} {} -> {} {}",
                old.card.id, old.card.version, new.card.id, new.card.version
            );
            if changes.is_empty() {
                println!("Changed: nothing in the card");
            }
            for c in &changes {
                println!(
                    "Changed: {}: {} -> {}",
                    c["field"].as_str().unwrap_or(""),
                    c["from"],
                    c["to"]
                );
            }
            if files_changed {
                println!("Changed: the files it carries");
            }
            if sheet_changed {
                println!("What it asks for changed. A person would read:");
                for l in sheet::text(&new.card, new.mark.is_some()).iter().skip(1) {
                    println!("  {l}");
                }
            }
            if !same_id {
                println!("Not the same id: SealedOff adds it as another Space.");
            } else if !newer {
                println!("Not a newer version: SealedOff will not update a Space with it.");
            } else if !marked {
                println!("Not both marked: only a Space file marked with its maker's key can update a Space; these add a new Space each (`sealedoff help key`).");
            } else if !same_maker {
                println!("Not marked by the same maker: SealedOff adds it as a new Space, never as an update.");
            } else {
                println!("A newer version from the same maker: it would be an update, once SealedOff makes them.");
            }
            println!("SealedOff does not update a Space from a Space file yet: whoever adds the second gets another Space beside the first, and reads its whole sheet.");
        },
    );
    Ok(())
}
