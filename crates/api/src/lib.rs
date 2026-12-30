// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: Apache-2.0

//! Defines what SealedOff's engine and the app around it say to each other.
//!
//! The engine holds every key and decides everything. The app shows a window and passes on what the
//! user presses there. They are two programs that speak over one local socket.
//!
//! **This interface changes with every release.** An app and an engine of different versions refuse
//! each other. What is meant to last is `sealedoff-ask` and the Space file.
//!
//! How it works:
//! 1. The app connects and sends [`ToEngine::Hello`]. The engine answers with [`ToApp::Welcome`], or
//!    with [`ToApp::OtherVersion`]. It gives no answer at all to a program that is not the app.
//! 2. The app sends a [`ToEngine::Call`] for each command, with a number of its own choosing. The
//!    answers carry that number and come in any order.
//! 3. The engine sends events and orders about the window whenever there are any.
//! 4. A file crosses open ([`files`]), never as a path. So the engine gets only what the app itself
//!    could open.
//!
//! The files in this crate:
//! - `frame.rs`: how one message is put into bytes.
//! - `files.rs`: open files on their way over the socket.
//!
//! Where it fits:
//! - The engine's end is `crates/host/src/door.rs`. The app's end is in the app's own source.
//! - No message has a field for a password or a key. The engine asks for those in windows of its own.
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

pub mod files;
pub mod frame;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::path::PathBuf;

/// The version of SealedOff that this interface belongs to.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The bundle id of the app.
pub const APP_ID: &str = "com.defoai.sealedoff";
/// The bundle id of the engine.
pub const ENGINE_ID: &str = "com.defoai.sealedoff.engine";

/// The most files that may cross in one go.
pub const MOST_FILES: usize = 1000;

/// What the app says to the engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "say", rename_all = "kebab-case", deny_unknown_fields)]
pub enum ToEngine {
    /// The first message: the version of the app, and the terms it is used under, if it has any.
    Hello {
        version: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        terms: Option<Terms>,
    },
    /// Run the command `name`.
    Call {
        id: u64,
        name: String,
        args: Map<String, Value>,
    },
    /// What the app's window is like now.
    Window {
        /// It is on the screen, and not in the Dock.
        visible: bool,
        /// It has the keyboard.
        focused: bool,
    },
    /// The user handed over files. They follow this message, open, as [`files::send`] sends them.
    Files { how: Handed, many: usize },
}

/// The terms that an app is used under. They are the app's own: the engine is under its licence and has
/// none. It lets the app do nothing until the user agreed to them, and keeps the record of that.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Terms {
    /// The date the texts were approved, as `YYYY-MM-DD`.
    pub version: String,
    /// The last version that changed something that matters. Whoever agreed to an earlier one is asked
    /// again.
    pub gate: String,
    /// The language of the texts, as a tag.
    pub language: String,
    /// The terms of use and the privacy notice, as the page shows them.
    pub terms: String,
    pub privacy: String,
}

/// How the user handed over files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Handed {
    /// Opened with SealedOff, or dropped on its window.
    Opened,
    /// Sent with *Send to a Space…* in Finder.
    Sent,
}

/// What the engine says to the app.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "say", rename_all = "kebab-case")]
pub enum ToApp {
    /// The answer to the first message. `words` is what the page finds as `window.SOLang`: the
    /// language and the engine's lines in it.
    Welcome { version: String, words: Value },
    /// The app has another version than the engine. Nothing more is said.
    OtherVersion { version: String },
    /// The answer to the call `id`. A picture comes in a frame of its own instead ([`frame`]).
    Answer { id: u64, ok: Value },
    /// The call `id` was refused. The page puts `why` into words.
    Refused { id: u64, why: String },
    /// Something happened that the page listens for.
    Event { name: String, payload: Value },
    /// The user should see the window.
    Show,
    /// The window goes out of sight, and the app stays.
    Hide,
    /// The app's icon in the Dock bounces: once, or until the user comes.
    Attention { until_seen: bool },
    /// The engine ends, and is to be started again.
    Restarting,
    /// SealedOff was quit, so the app ends too.
    Quit,
}

/// Returns the path of the engine's socket for this user of the Mac.
///
/// The folder belongs to the engine, which makes it and lets nobody else in. A development build
/// has a socket of its own, and only there can the environment name another.
pub fn socket() -> PathBuf {
    #[cfg(debug_assertions)]
    if let Some(p) = std::env::var_os("SEALEDOFF_APP_SOCK") {
        return PathBuf::from(p);
    }
    let name = if cfg!(debug_assertions) {
        "app-dev.sock"
    } else {
        "app.sock"
    };
    // SAFETY: this takes no argument and can't fail.
    let uid = unsafe { libc::getuid() };
    PathBuf::from(format!("/tmp/sealedoff-{uid}")).join(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The messages as another app would have to write them.
    #[test]
    fn a_message_is_what_its_name_says() {
        let call = ToEngine::Call {
            id: 7,
            name: "start".into(),
            args: json!({"id": "work"}).as_object().cloned().unwrap(),
        };
        let said = json!({"say": "call", "id": 7, "name": "start", "args": {"id": "work"}});
        assert_eq!(serde_json::to_value(&call).unwrap(), said);
        assert_eq!(serde_json::from_value::<ToEngine>(said).unwrap(), call);
        let other = json!({"say": "other-version", "version": "9"});
        assert_eq!(
            serde_json::from_value::<ToApp>(other).unwrap(),
            ToApp::OtherVersion {
                version: "9".into()
            }
        );
    }

    /// A message with something unknown in it is refused, so nothing is overlooked.
    #[test]
    fn a_message_with_more_in_it_than_there_should_be_is_refused() {
        let more = json!({"say": "files", "how": "opened", "many": 1, "path": "/etc"});
        assert!(serde_json::from_value::<ToEngine>(more).is_err());
        assert!(serde_json::from_value::<ToEngine>(json!({"say": "quit"})).is_err());
    }
}
