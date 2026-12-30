// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Defines what an assistant on this Mac may show, plan, do and ask of SealedOff.
//!
//! The app and the tool `sealedoff-ask` are two programs that must agree on every name, value and
//! code. Both use this crate, so there is one table. It knows no engine, no key and nothing of a
//! platform. No field takes a password or a key, so an assistant is never invited to send one.
//!
//! In a release a panic ends the app and every running Space with it. So nothing in this crate may
//! panic, whatever it is given.
//!
//! How it works:
//! 1. `sealedoff-ask` checks a request against the table, so that a mistake is answered without
//!    asking the user for anything.
//! 2. The request crosses the app's socket as JSON in a frame.
//! 3. The app checks it again with the same functions, acts on it, and answers with a document or a
//!    refusal.
//!
//! The files in this crate:
//! - `table.rs`: the table of what can be shown and changed, with the fields each takes.
//! - `parse.rs`: a request checked against the table.
//! - `code.rs`: the code of every refusal, with what it means and what to do next.
//! - `say.rs`: the help, the guide's tables and the JSON schemas, made from the table.
//! - `wire.rs`: the messages that cross the socket.
//! - `frame.rs`: how one message is put into bytes.
//!
//! Where it fits:
//! - Used by the tool in `crates/ask` and by the app in `crates/host/src/control/`.
//! - Whether a change needs a yes, and what it does to a Space, is decided by the app and
//!   `crates/engine/src/assistants/`.
#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing,
        clippy::unreachable
    )
)]
// A refusal is large because it carries its sentences. At most a few are made for a request, so its
// size costs nothing.
#![allow(clippy::result_large_err)]

pub mod code;
pub mod frame;
pub mod parse;
pub mod say;
pub mod table;
pub mod wire;

pub use code::{Code, Refusal};
pub use parse::{changes, show, Asked, Given, Shown};
