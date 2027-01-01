// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Keeps a Space's network code in a process of its own, and decides in the engine what it gets.
//!
//! A Space chooses every byte that its network code reads. So that code is not in the engine, which
//! holds the keys: each Space has a process for it that can open no file, no connection and no other
//! program. For a name or a connection the process asks the engine, and the engine decides by the
//! Space's rules. Somebody who took the process over could do to this Space's traffic what the Space
//! can do itself, and nothing to another Space.
//!
//! How it works: three sockets join the two.
//! - **Frames**: the Space's Ethernet frames, as they are.
//! - **Asks**: the process asks for a name, a connection or Git; the engine answers, with an open
//!   connection if it is allowed. A descriptor goes only from the engine to the process.
//! - **Line**: the engine's orders (the rules, a connection to close), and the process's report for
//!   the screen. No decision is made from the report.
//!
//! The files in this crate:
//! - `message.rs`: what goes over *asks* and *line*.
//! - `rights.rs`: sends and receives a message with a descriptor.
//! - `keeper.rs`: the engine's side: [`Keeper`] decides, connects, and cuts.
//! - `apart.rs`: starts the process and holds it: [`Apart`].
//! - `serve.rs`: the process's side.
//!
//! Where it fits:
//! - `crates/net-macos` is the program, which shuts itself in and then calls [`serve`].
//! - `crates/engine/src/net.rs` starts one for each Space without appliances.

mod apart;
mod keeper;
pub mod message;
mod rights;
mod serve;

#[cfg(any(test, feature = "test-hooks"))]
pub use apart::InThread;
pub use apart::{Apart, Ends, Host, Process, Program};
pub use keeper::{Keeper, Names, Reaches, NAME_LASTS};
pub use rights::{receive, send};
pub use serve::{serve, Asks};
