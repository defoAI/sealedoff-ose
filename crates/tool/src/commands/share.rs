// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Turns a small Space file into a link, and a link into a button for a website: `link` and
//! `badge`.
//!
//! A link holds the whole Space file, so it works without a server. That is possible only for a
//! file that has a card and nothing else, because a link cannot be long.
//!
//! Where it fits:
//! - Called by `mod.rs` beside it. `crates/spacefile/src/link.rs` makes and reads the links.

use crate::args::Args;
use crate::say::*;
use sealedoff_spacefile::{container, link};
use std::path::Path;

/// `sealedoff link`: prints a Space file as a link. Fails if the file is too large, or if it breaks
/// a rule.
pub(crate) fn link(a: &Args) -> Result<(), Fail> {
    let path = a.word(1, "Space file")?;
    let there = std::fs::metadata(path).map_err(at("the Space file", Path::new(path)))?;
    if there.len() > link::MAX_FILE {
        return Err(no("Too large for a link: a link carries a card, not files. Put the Space file on your website instead."));
    }
    let bytes = std::fs::read(path).map_err(at("the Space file", Path::new(path)))?;
    container::open(&mut std::io::Cursor::new(&bytes), None).map_err(one)?;
    match link::make(&bytes) {
        Ok(l) => done(
            serde_json::json!({ "link": l, "characters": l.chars().count() }),
            || println!("{l}"),
        ),
        Err(over) => {
            return Err(no(format!("Too large for a link by {over} characters: a link carries a card, not files. Put the Space file on your website instead.")));
        }
    }
    Ok(())
}

/// `sealedoff badge`: prints the HTML of a button that opens a link.
pub(crate) fn badge(a: &Args) -> Result<(), Fail> {
    let l = a.word(1, "link")?;
    let bytes = link::read(l).map_err(one)?;
    let o = container::open(&mut std::io::Cursor::new(&bytes), None).map_err(one)?;
    // The rules for a card's name allow no markup. It is escaped all the same, because it becomes
    // part of a web page.
    let name = o
        .card
        .name
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('"', "&quot;");
    let html = format!("<a href=\"{l}\" rel=\"noopener\" style=\"display:inline-block;padding:10px 16px;border-radius:10px;background:#111;color:#fff;font:600 15px system-ui,sans-serif;text-decoration:none\">Add {name} to SealedOff</a>");
    done(serde_json::json!({ "html": html }), || println!("{html}"));
    Ok(())
}
