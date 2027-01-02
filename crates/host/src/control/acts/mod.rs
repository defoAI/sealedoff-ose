// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Answers an assistant's request to change something: `plan`, `do` or `ask`.
//!
//! `plan` says what a list of changes would do and changes nothing. `do` makes the changes if none
//! needs a yes. `ask` puts the whole list to the user first. A list is checked as a whole: if one
//! change can't be made, none is.
//!
//! How it works:
//! 1. Every change is prepared from the current state of its Space ([`case`]).
//! 2. For `ask`, the user gets one question about the whole list, then Touch ID ([`asking`]).
//! 3. Each change is prepared again as it is made ([`doing`]), while nothing else can change that
//!    Space. If the result differs from the first, the change is not made.
//!
//! The files beside this one:
//! - `case.rs`: what a change would do, and whether it needs a yes.
//! - `asking.rs`: the question, Touch ID, and what a no stands for afterwards.
//! - `doing.rs`: making the changes.
//! - `files.rs`: the two changes about Space files, which have a sheet and a panel of their own.
//!
//! Where it fits:
//! - Called by `../serve.rs` with a list whose form `crates/control` has checked.
//! - Making a change uses the same functions as the app's own window, or the engine directly.

mod asking;
mod case;
mod doing;
mod files;

use super::with_engine;
use super::words::{self, Line};
use crate::engine::{self, App, Refused};
use crate::shell::Handle;
use asking::question;
use case::prepare;
use doing::make;
use files::{add_file, save_file};
use sealedoff_control::parse::Asked;
use sealedoff_control::wire::{self, Verb, Waiting};
use sealedoff_control::{Code, Refusal};
use sealedoff_engine::assistants::{
    self as told, ChangeError, Differs, NewSpace, Wanted, Websites,
};
use sealedoff_engine::firewall::Plan;
use sealedoff_engine::jobs::Task;
use sealedoff_engine::EngineError;
use serde_json::{json, Value};
use std::fs::File;
use std::sync::Arc;

/// The connection that a list of changes came on.
pub(super) struct Who<'a> {
    pub handle: &'a Handle,
    pub app: &'a App,
    /// The connection's number.
    pub id: u64,
    /// Tells the assistant that the user is being asked, before the answer comes.
    pub say: &'a dyn Fn(Waiting),
}

/// What to run for a change, once it may be made.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Run {
    Make(NewSpace),
    Set(Wanted, Vec<Differs>),
    Forgets(bool),
    Delete,
    Start,
    Stop,
    Restart,
    Open(String),
    Sites(Vec<String>, Websites),
    /// The stamp of the rules that were looked at, and what they are to be.
    Rules(String, Plan),
    TurnApp(String, bool),
    Snapshot,
    Restore(String),
    Build(String, Task),
    Kit(String),
    CheckUpdates,
    KeepUpdated(bool),
    Cancel(u64),
    Settings(Option<bool>, Option<bool>),
    AddFile,
    SaveFile,
    /// Things are already as the change asks.
    Nothing,
}

/// A change, prepared against how things are now. Two that are equal tell the user the same and do
/// the same.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Act {
    /// The engine's own id of the Space the change is about.
    space: Option<String>,
    /// Whether the user must say yes to it.
    needs_yes: bool,
    /// What a no to this change stands for: pairs of a Space and an effect, such as `work/erases`.
    about: Vec<String>,
    /// What the change does, a sentence each. The user and the assistant read the same.
    lines: Vec<Line>,
    /// Lines only the user sees, about things the assistant could not have chosen.
    ///
    /// Of these, only a loss is compared again before the change is made ([`Line::is_a_loss`]).
    /// Others, such as a size, change by themselves while a Space runs.
    facts: Vec<Line>,
    /// The key of the change's line in the Audit log.
    note: &'static str,
    run: Run,
}

/// Returns the refusal with code `c`.
fn no(c: Code) -> Refusal {
    c.into()
}

/// Turns a refusal by the engine or the window into a code for the assistant. The refusal's own
/// words are not passed on.
fn code_of(said: &Refused) -> Code {
    if *said == Refused::Busy {
        return Code::Busy;
    }
    match said.key() {
        "error.gone" => Code::NoSuchSpace,
        "error.airgapped" | "error.airgappedLater" => Code::Fixed,
        "error.spaceName" | "error.spaceNameTaken" => Code::NameNotUsable,
        "error.diskFull" | "error.macFull" | "error.noMemory" | "error.noRoom" => Code::NoRoom,
        "error.running" | "error.notRunning" | "error.twoMacs" | "error.notShown"
        | "error.afterRestart" | "error.paused" | "error.macLocked" => Code::NotNow,
        "error.building" | "error.gettingReady" | "error.noFallback" | "error.macNotSetUp" => {
            Code::NotReady
        }
        "error.copying" | "error.opening" | "error.turning" => Code::Busy,
        "error.cancelled" | "error.notAsked" | "error.resting" => Code::SaidNo,
        "error.touchLockout" => Code::NoAnswer,
        "error.termsRequired" => Code::Terms,
        "error.appOff" => Code::NoSuchThing,
        "error.siteAddress" => Code::WrongValue,
        "error.fw.tooMany" => Code::TooMuch,
        "error.fw.changed" => Code::ChangedMeanwhile,
        k if k.starts_with("error.fw.") => Code::WrongValue,
        "error.asksEveryTime"
        | "error.noMicrophone"
        | "error.macNoAppliances"
        | "error.macOnly"
        | "error.legacy"
        | "error.throwaway"
        | "error.sizeNotHere"
        | "error.keep.asks"
        | "error.keep.forgets"
        | "error.keep.throwaway" => Code::NotForThis,
        k if k.starts_with("own.") || k == "error.ownGone" => Code::OwnPassword,
        _ => Code::Failed,
    }
}

/// Turns an engine error into a code for the assistant.
fn engine_said(e: EngineError) -> Code {
    match e {
        EngineError::Device(_) | EngineError::NotForThisSpace(_) => Code::NotForThis,
        EngineError::NoSuchTemplate(_) | EngineError::NotInstalled { .. } => Code::NoSuchThing,
        e => code_of(&engine::explain(Box::new(e))),
    }
}

/// Turns the engine's refusal of a change to a Space's settings into a code for the assistant.
fn change_said(e: ChangeError) -> Code {
    match e {
        ChangeError::Meanwhile => Code::ChangedMeanwhile,
        ChangeError::Look => Code::LookTaken,
        ChangeError::Engine(e) => engine_said(e),
    }
}

/// Answers `plan`, `do` or `ask` for the list `all`. `file` is the file that came with the request,
/// if there is one.
pub(super) fn changes(who: &Who, verb: Verb, all: &[Asked], file: Option<File>) -> Value {
    let mut bad = Vec::new();
    let mut acts = Vec::new();
    // Every change is prepared under one lock, so that all of them see the same state.
    with_engine(who.app, |m| {
        for (i, a) in all.iter().enumerate() {
            match prepare(who.app, m, who.id, a) {
                Ok(x) => acts.push(x),
                Err(r) => bad.push(r.at(i + 1)),
            }
        }
    });
    // Two names in one list must not be easy to mistake for each other.
    for (i, a) in all.iter().enumerate() {
        let name = |a: &Asked| {
            matches!(a.change.name, "make-space" | "set-space")
                .then(|| a.text("name").map(str::to_string))
                .flatten()
        };
        let Some(n) = name(a) else { continue };
        let twice = all
            .iter()
            .take(i)
            .filter_map(name)
            .any(|x| told::names_alike(&x, &n));
        if twice {
            bad.push(no(Code::NameNotUsable).field("name").at(i + 1));
        }
    }
    // A list may name a Space or a template only once, whether by its id or by its name.
    let mut seen = std::collections::BTreeSet::new();
    for (i, x) in acts.iter().enumerate() {
        let template = match &x.run {
            Run::Build(t, _) => Some(format!("template:{t}")),
            _ => None,
        };
        for one in x.space.clone().into_iter().chain(template) {
            if !seen.insert(one) {
                bad.push(no(Code::Twice).at(i + 1));
            }
        }
    }
    if !bad.is_empty() {
        return wire::refused(&bad);
    }
    let list: Vec<(&Asked, Act)> = all.iter().zip(acts).collect();
    match verb {
        Verb::Plan => plan(who, &list, file),
        Verb::Do => {
            let ask: Vec<Refusal> = list
                .iter()
                .enumerate()
                .filter(|(_, (_, x))| x.needs_yes)
                .map(|(i, _)| no(Code::NeedsAYes).at(i + 1))
                .collect();
            match ask.is_empty() {
                true => make(who, &list, false),
                false => wire::refused(&ask),
            }
        }
        _ => match list.as_slice() {
            [(a, x)] if x.run == Run::AddFile => add_file(who, a, x, file),
            [(a, x)] if x.run == Run::SaveFile => save_file(who, a, x),
            _ => match question(who, &list) {
                Ok(()) => make(who, &list, true),
                Err(r) => wire::refused(&[r]),
            },
        },
    }
}

/// Returns what each change of the list would do, in English, without making any.
fn plan(who: &Who, list: &[(&Asked, Act)], file: Option<File>) -> Value {
    let t = words::english();
    let mut out = Vec::new();
    for (a, x) in list {
        let mut would: Vec<String> = x.lines.iter().map(|l| l.say(&t)).collect();
        if would.is_empty() {
            would.push("Nothing would change: it is so already.".into());
        }
        let mut v = json!({"change": a.change.name, "needs_a_yes": x.needs_yes, "would": would});
        if let Some(o) = v.as_object_mut() {
            let id = x
                .space
                .as_deref()
                .and_then(|s| with_engine(who.app, |m| m.told_as("space", s)));
            if let Some(id) = id {
                o.insert("space".into(), id.into());
            }
            if let Run::Make(new) = &x.run {
                let made = with_engine(who.app, |m| m.as_made(new));
                o.insert("settings".into(), super::views::settings(&made, false));
            }
            if x.run == Run::AddFile {
                let Some(f) = file.as_ref().and_then(|f| f.try_clone().ok()) else {
                    return wire::refused(&[no(Code::NoFile).at(1)]);
                };
                match crate::spacefile::said_of(who.app, &Arc::new(f)) {
                    Ok(said) => o.insert("space_file".into(), said),
                    Err(r) => return wire::refused(&[r.at(1)]),
                };
            }
        }
        out.push(v);
    }
    wire::ok(json!({ "plan": out }))
}

// Tests may panic: that is how a test fails.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
#[cfg(test)]
mod tests {
    use super::*;

    /// Every refusal the app can make must be given a code for assistants on purpose. A new one
    /// either gets a code of its own, or is listed here as something an assistant can do nothing
    /// about.
    #[test]
    fn every_refusal_of_the_apps_has_a_code_on_purpose() {
        const FAILED: &[&str] = &[
            "error.other",
            "error.wrongSecret",
            "error.recoveryTypo",
            "error.recoveryLetters",
            "error.passphraseShort",
            "error.recoveryExists",
            "error.away",
            "error.keyringHeld",
            "error.noRecovery",
            "error.guessable",
            "error.stock",
            // These come from actions that no change in the table performs.
            "error.betweenPersonas",
            "error.cannotClone",
            "error.cloneLeftClosed",
            "error.dataChanged",
            "error.recording",
            "error.noNetwork",
            "error.keyNotThisSpace",
            "error.noMacs",
            "error.noRoomToPause",
            "error.notAProject",
            "error.ownFirst",
            "error.ownForgets",
            "error.ownOnly",
            // An assistant can't give a Space a start-up script, nor let one run.
            "error.startup.changed",
            "error.startup.file",
            "error.startup.inUse",
            "error.startup.name",
            "error.startup.names",
            "error.startup.noRun",
            "error.startup.none",
            "error.startup.notHere",
            "error.startup.tooLarge",
            "error.templateName",
            "error.templateNameTaken",
            "error.tooManyThrowaways",
            // This is for the user to look at in SealedOff.
            "error.macChanged",
        ];
        let source = include_str!("../../engine/errors.rs");
        let (said, _) = source.split_once("#[cfg(test)]").unwrap();
        let mut keys: Vec<&str> = said
            .split('"')
            .filter(|w| w.starts_with("error.") || w.starts_with("own."))
            .collect();
        keys.sort_unstable();
        keys.dedup();
        assert!(keys.len() > 40, "{} keys", keys.len());
        let vague: Vec<&str> = keys
            .into_iter()
            .filter(|k| code_of(&engine::keyed(k, "", "")) == Code::Failed)
            .filter(|k| !FAILED.contains(k))
            .collect();
        assert!(vague.is_empty(), "{vague:?}");
        assert_eq!(code_of(&Refused::Busy), Code::Busy);
        assert_eq!(code_of(&"disk 3 is on fire".into()), Code::Failed);
    }
}
