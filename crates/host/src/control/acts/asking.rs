// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Asks the user on the Mac's screen about an assistant's request: one question, then Touch ID.
//!
//! A yes counts only with a finger after it. Every answer is remembered by what it was about, so
//! that after a no the assistant can't ask the same again for a while.
//!
//! How it works:
//! 1. [`may_ask`] checks that the user may be asked now, and takes the screen for this connection.
//! 2. [`question`] shows the question, and [`finger`] asks for Touch ID after a yes.
//! 3. [`answer`] remembers the answer and turns it into going on or a refusal.
//!
//! Where it fits:
//! - Called by `mod.rs` for a list of changes, and by `files.rs`, which has a sheet of its own in
//!   place of the question.
//! - The words of the question are made in `../words.rs`. How long a no stands is decided by the
//!   engine.

use super::super::{keep_answer, serve, with_engine, words, FINGER};
use super::{no, Act, Who};
use crate::util::unix_now;
use sealedoff_control::parse::Asked;
use sealedoff_control::wire::Waiting;
use sealedoff_control::{Code, Refusal};
use sealedoff_engine::assistants::{NotAsked, Said};
use sealedoff_keys_apple::Finger;
use sealedoff_platform_macos::question::Answer;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Asks for Touch ID on behalf of the connection in `who`, and takes the dialog down when its time
/// runs out.
///
/// Returns `Said::Nothing` when nobody answered in time, or when the connection ended meanwhile.
pub(super) fn finger(who: &Who, reason: &str) -> Said {
    let f = Finger::default();
    if !serve::asking(who.id, Some(f.clone())) {
        return Said::Nothing;
    }
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let late = Arc::new(AtomicBool::new(false));
    let (dialog, ran_out) = (f.clone(), late.clone());
    // A second thread takes the dialog down when the time runs out.
    let timed = serve::thread("assistant finger", move || {
        if rx.recv_timeout(FINGER) == Err(std::sync::mpsc::RecvTimeoutError::Timeout) {
            ran_out.store(true, Ordering::SeqCst);
            dialog.take_down();
        }
    });
    if timed.is_err() {
        return Said::Nothing;
    }
    let said = super::super::finger(who.app, &f, reason);
    drop(tx);
    // If the time ran out or the connection ended, nobody answered. That is not a no.
    match serve::stands(who.id) && !late.load(Ordering::SeqCst) {
        true => said,
        false => Said::Nothing,
    }
}

/// Checks that the user may be asked about `about` now, and takes the screen for this connection's
/// question.
///
/// Fails while all questions rest, when the user recently said no to one of `about`, and while
/// another question is on the screen.
pub(super) fn may_ask(who: &Who, about: &[String]) -> Result<(), Refusal> {
    if super::super::rests(who.app) {
        return Err(no(Code::Resting));
    }
    match with_engine(who.app, |m| m.door().may_ask(about, unix_now())) {
        Err(NotAsked::Resting) => return Err(no(Code::Resting)),
        Err(NotAsked::SaidNo) => return Err(no(Code::SaidNoBefore)),
        Ok(()) => {}
    }
    match serve::asking(who.id, None) {
        true => Ok(()),
        false => Err(no(Code::OtherQuestion)),
    }
}

/// Gives the screen back, remembers the user's answer `said`, and returns `Ok` for a yes or the
/// refusal to send.
pub(super) fn answer(who: &Who, about: &[String], said: Said) -> Result<(), Refusal> {
    serve::asked(who.id);
    // A question that was taken down because the connection ended was answered by nobody.
    if said == Said::Nothing && !serve::stands(who.id) {
        return Err(no(Code::Ended));
    }
    keep_answer(who.app, about, said);
    let c = match said {
        Said::Yes => return Ok(()),
        Said::No => Code::SaidNo,
        Said::Nothing => Code::NoAnswer,
    };
    with_engine(who.app, |m| m.note_assistant("feed.assistant.no", None));
    Err(no(c))
}

/// Asks one question about the whole list of changes, then for a finger. Returns `Ok` after both.
pub(super) fn question(who: &Who, list: &[(&Asked, Act)]) -> Result<(), Refusal> {
    // What a no would stand for: everything the changes that need a yes would do.
    let mut about: Vec<String> = list
        .iter()
        .filter(|(_, x)| x.needs_yes)
        .flat_map(|(_, x)| x.about.clone())
        .collect();
    if about.is_empty() {
        // No change in the list needs a yes, but the assistant asked for one. The question is then
        // about all of them, and its answer counts like any other.
        about = list.iter().flat_map(|(_, x)| x.about.clone()).collect();
    }
    about.sort();
    about.dedup();
    // The count of questions taken down is read before the last check of the connection. If the
    // connection ends after that check, the question is not shown at all.
    let ends = sealedoff_platform_macos::question::ends();
    may_ask(who, &about)?;
    let t = sealedoff_desktop_macos::Strings::load();
    let body = words::body(
        &t,
        list.iter()
            .flat_map(|(_, x)| x.lines.iter().chain(&x.facts)),
    );
    let title = t.t("ask.title", &[]);
    (who.say)(Waiting::Answer);
    let said = match words::ask(
        &title,
        &body,
        &t.t("ask.yes", &[]),
        &t.t("ask.no", &[]),
        ends,
    ) {
        Answer::Busy => {
            serve::asked(who.id);
            return Err(no(Code::OtherQuestion));
        }
        Answer::TooMuch => {
            serve::asked(who.id);
            return Err(no(Code::TooMuch));
        }
        Answer::No | Answer::Covered => Said::No,
        Answer::None => Said::Nothing,
        Answer::Yes if !serve::stands(who.id) => Said::Nothing,
        Answer::Yes => finger(who, &t.t("touch.assistants.yes", &[])),
    };
    answer(who, &about, said)
}
