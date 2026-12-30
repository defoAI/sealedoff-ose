// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Adds a Space from a file an assistant offers, and saves a Space's settings as a file.
//!
//! Both need the user to look at something bigger than a question: the Add sheet, which shows what
//! is in the file, and the Mac's save panel, which asks where to save. Each stands in for the usual
//! question, and a finger follows it.
//!
//! Where it fits:
//! - Called by `mod.rs` when a list holds only one of these two changes.
//! - Whether the user may be asked, and what their answer means, is in `asking.rs`. Reading, adding
//!   and saving Space files is in `../../spacefile.rs`.

use super::super::{serve, with_engine, words};
use super::asking::{answer, finger, may_ask};
use super::doing::still;
use super::{code_of, no, Act, Who};
use sealedoff_control::parse::Asked;
use sealedoff_control::wire::{self, Waiting};
use sealedoff_control::{Code, Refusal};
use sealedoff_engine::assistants::Said;
use serde_json::{json, Value};
use std::fs::File;
use std::sync::Arc;

/// Offers the file to the user: the Add sheet comes forward, and they add the Space there or don't.
/// Returns the answer to the assistant.
pub(super) fn add_file(who: &Who, a: &Asked, x: &Act, file: Option<File>) -> Value {
    let refused = |r: Refusal| wire::refused(&[r.at(1)]);
    let Some(file) = file else {
        return refused(no(Code::NoFile));
    };
    let file = Arc::new(file);
    // A file that can't be used is refused before the user is asked anything.
    if let Err(r) = crate::spacefile::said_of(who.app, &file) {
        return refused(r);
    }
    if let Err(r) = may_ask(who, &x.about) {
        return refused(r);
    }
    (who.say)(Waiting::Answer);
    let suggested = crate::spacefile::Suggested {
        name: a.text("name").map(Into::into),
        answers: a.answers(),
    };
    // The sheet stays until the user answers or the connection ends.
    let out = crate::spacefile::offer_and_wait(
        who.app,
        file,
        suggested,
        &|| serve::stands(who.id),
        &|reason| finger(who, reason),
    );
    let (said, then) = match out {
        Ok(id) => (Said::Yes, Ok(id)),
        Err(crate::spacefile::NotAdded::Busy) => {
            serve::asked(who.id);
            return refused(no(Code::OtherQuestion));
        }
        Err(crate::spacefile::NotAdded::No) => (Said::No, Err(no(Code::SaidNo))),
        Err(crate::spacefile::NotAdded::Nobody) => (Said::Nothing, Err(no(Code::NoAnswer))),
        Err(crate::spacefile::NotAdded::Failed(said)) => (
            Said::Yes,
            Err(crate::spacefile::as_told(&said).unwrap_or_else(|| no(code_of(&said)))),
        ),
    };
    if let Err(r) = answer(who, &x.about, said) {
        return refused(r);
    }
    match then {
        Ok(id) => {
            let told = with_engine(who.app, |m| {
                m.note_assistant(x.note, Some(&id));
                m.told_as("space", &id)
            });
            wire::ok(
                json!({"done": [{"change": "add-space-file", "outcome": "done", "space": told}]}),
            )
        }
        Err(r) => refused(r),
    }
}

/// Saves a Space's settings, never its files, where the user chooses, after a finger. Returns the
/// answer to the assistant.
pub(super) fn save_file(who: &Who, a: &Asked, x: &Act) -> Value {
    let ends = sealedoff_platform_macos::files::save_panel_ends();
    let refused = |r: Refusal| wire::refused(&[r.at(1)]);
    if let Err(r) = may_ask(who, &x.about) {
        return refused(r);
    }
    (who.say)(Waiting::Answer);
    let id = x.space.clone().unwrap_or_default();
    let hide = who.app.settings_now().hide_details;
    let t = sealedoff_desktop_macos::Strings::load();
    let place = crate::spacefile::ask_where(who.app, &id, &words::body(&t, x.lines.iter()), ends);
    let said = match &place {
        // The panel went away without an answer: the connection ended, or SealedOff closed it.
        None if !serve::stands(who.id)
            || ends != sealedoff_platform_macos::files::save_panel_ends() =>
        {
            Said::Nothing
        }
        None => Said::No,
        Some(_) => finger(who, &t.t("touch.assistants.yes", &[])),
    };
    if let Err(r) = answer(who, &x.about, said) {
        return refused(r);
    }
    let Some(place) = place else {
        return refused(no(Code::SaidNo));
    };
    if let Err(c) = with_engine(who.app, |m| still(who, m, a, x)) {
        return refused(no(c));
    }
    match crate::spacefile::save_settings_only(who.app, &id, &place, hide) {
        Ok(left_out) => {
            with_engine(who.app, |m| m.note_assistant(x.note, Some(&id)));
            wire::ok(
                json!({"done": [{"change": "save-space-file", "outcome": "done", "websites_left_out": left_out}]}),
            )
        }
        Err(e) => refused(crate::spacefile::as_told(&e).unwrap_or_else(|| no(code_of(&e)))),
    }
}
