// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Defines the messages that cross the socket between `sealedoff-ask` and the app. Each is JSON
//! inside one frame (`frame.rs`).
//!
//! How it works:
//! 1. The tool speaks first, with a [`Hello`].
//! 2. The app refuses it, or says that it is [`Waiting`] for Touch ID. After a no it sends a
//!    refusal.
//! 3. The tool sends a [`Request`], followed by an open file if a Space file is offered. The app
//!    may say again that it is waiting, and then answers with a document made by [`ok`] or
//!    [`refused`]. The next request can follow.
//!
//! Where it fits:
//! - The tool's end is `crates/ask/src/tool/link.rs`, the app's end
//!   `crates/host/src/control/serve.rs`.
//! - What a request may hold is checked by `parse.rs`.

use crate::code::Refusal;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// What an assistant wants with a request: to look at one thing (`Show`), to learn what changes
/// would do (`Plan`), to make changes that need no yes (`Do`), or to have the user asked and then
/// make them (`Ask`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Verb {
    Show,
    Plan,
    Do,
    Ask,
}

impl Verb {
    /// Every verb.
    pub const ALL: [Verb; 4] = [Verb::Show, Verb::Plan, Verb::Do, Verb::Ask];
    /// Returns the verb's name, as it is typed and sent.
    pub fn as_str(self) -> &'static str {
        match self {
            Verb::Show => "show",
            Verb::Plan => "plan",
            Verb::Do => "do",
            Verb::Ask => "ask",
        }
    }
    /// Finds the verb with the name `s`.
    pub fn parse(s: &str) -> Option<Verb> {
        Verb::ALL.into_iter().find(|v| v.as_str() == s)
    }
}

/// One request. A Space file that goes with it is sent as an open file, never as a path.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    /// What is wanted.
    pub verb: Verb,
    /// What to show, or the list of changes, as `parse.rs` reads it.
    pub with: Value,
}

/// The tool's first message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hello {
    /// The fingerprint of the table the tool was built with ([`crate::table::print`]). The app
    /// refuses a tool whose table differs from its own.
    pub table: String,
    /// Whether the connection ends after one request, as it does for a command in a shell.
    pub once: bool,
}

/// What the app is waiting for the user to do. It is sent before the answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Waiting {
    /// To touch the Touch ID sensor, so that the assistant may connect.
    Finger,
    /// To answer a question on the Mac's screen.
    Answer,
}

/// Returns the message that says the app is waiting for `w`.
pub fn waiting(w: Waiting) -> Value {
    json!({ "waiting": w })
}

/// Returns what the app is waiting for if `v` is such a message, and `None` if it is an answer.
pub fn is_waiting(v: &Value) -> Option<Waiting> {
    serde_json::from_value(v.get("waiting")?.clone()).ok()
}

/// Returns the document for a request that succeeded: `ok` as true, beside the fields of `v`.
pub fn ok(v: Value) -> Value {
    let mut all = serde_json::Map::new();
    all.insert("ok".into(), true.into());
    if let Value::Object(o) = v {
        all.extend(o);
    }
    Value::Object(all)
}

/// Returns the document for a request that was refused, with every reason.
pub fn refused(all: &[Refusal]) -> Value {
    json!({ "ok": false, "refused": all })
}

/// Returns the path in a request that offers a Space file, or `None` for any other request.
///
/// The tool replaces that path by [`HANDED_OVER`] and sends the file itself, open. Only the form of
/// the request counts here, whether or not the request is valid, because both ends must agree on
/// whether a file follows.
pub fn file_in(with: &Value) -> Option<&str> {
    match with.get("changes")?.as_array()?.as_slice() {
        [one] if one.get("change")?.as_str()? == "add-space-file" => one.get("file")?.as_str(),
        _ => None,
    }
}

/// The text that stands in the place of the path when the request is sent.
pub const HANDED_OVER: &str = "handed over";
