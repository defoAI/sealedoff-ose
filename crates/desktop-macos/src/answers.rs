// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Reads the answers of a Space's agent, and names the ports and sessions used to talk to it.
//!
//! An answer to a request is text. On success it starts with a fixed word for what was done
//! ("opened") and then names what it was done to. Otherwise it is the reason in the agent's own
//! words, which is only for developers and never shown to the user.
//!
//! Where it fits:
//! - Used wherever this crate asks an agent for something: `launching.rs`, `elsewhere.rs` and
//!   `sends/`.
//! - `opening.rs` and `sends/going.rs` connect to the ports.

use crate::Error;

/// Something the agent was asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Did {
    /// It should start an app.
    Started,
    /// It should open a file, a link or a folder.
    Opened,
    /// It should keep a file that was sent to it.
    Saved,
}

impl Did {
    /// Returns whether `answer` says that the agent did it.
    pub(crate) fn is(self, answer: &str) -> bool {
        let word = match self {
            Did::Started => "started",
            Did::Opened => "opened",
            Did::Saved => "saved",
        };
        answer.starts_with(word)
    }

    /// Returns `Ok` when `answer` says that the agent did it, and otherwise the answer itself as
    /// the error.
    pub(crate) fn or_why(self, answer: String) -> Result<(), Error> {
        if self.is(&answer) {
            Ok(())
        } else {
            Err(answer.into())
        }
    }
}

/// The vsock ports that a Space's virtual machine listens on.
pub(crate) mod port {
    /// The agent. Each connection carries one session, or requests of one kind.
    pub const AGENT: u32 = 1024;
    /// The compositor: windows, keys and the clipboard.
    pub const COMPOSITOR: u32 = 1025;
}

/// The numbers by which sessions introduce themselves to the agent, one for each purpose, so that
/// the agent's log can tell them apart.
pub(crate) mod session {
    /// The main session, which lasts as long as the Space is open.
    pub const DESKTOP: u64 = 1;
    /// A session for one send of files into the Space.
    pub const SEND: u64 = 3;
    /// A session for one project that comes from the Mac.
    pub const PROJECT: u64 = 4;
    /// Deletes what a service kept.
    pub const SERVICE: u64 = 5;
    /// Hands over the start-up script, and follows it.
    pub const STARTUP: u64 = 6;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_that_says_something_else_is_the_reason() {
        assert!(Did::Opened.or_why("opened /home/user/a.pdf".into()).is_ok());
        let why = Did::Started.or_why("no such app: x".into()).unwrap_err();
        assert_eq!(why.to_string(), "no such app: x");
        assert!(!Did::Saved.is("opened a"));
    }
}
