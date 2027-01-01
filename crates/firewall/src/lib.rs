// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Decides what a Space may connect to.
//!
//! There is one set of rules. Each belongs to one Space or to every Space, and those for every Space
//! only block. The same code decides everywhere: in the engine, in the process that carries a
//! Space's network, in the appliance in front of a Space, when the user tries a connection, and in
//! the command line. So what a screen says about a connection is what happens to it.
//!
//! Rules only narrow. The addresses of the local network and of the Mac are refused for every Space
//! before a rule is asked, and no rule here can allow them.
//!
//! The files in this crate:
//! - `place.rs`: where an exact rule applies: a name, addresses, anywhere ([`Place`]), and [`Ports`].
//! - `rules.rs`: what holds for one Space ([`Rules`]) and for all ([`Every`]), and the decision.
//! - `compare.rs`: what a change lets out that was stopped before.
//!
//! Where it fits:
//! - `crates/netbroker` judges every connection and every name lookup with [`Rules`].
//! - `crates/engine/src/firewall` makes them from what is kept, and reads what a person typed;
//!   `crates/protocol` carries them to an appliance.
#![forbid(unsafe_code)]

mod compare;
mod place;
mod rules;

pub use compare::{opened, Opened};
pub use place::{BadPlace, BadPorts, Place, Ports, MAX_SPANS};
pub use rules::{
    is_under, lets_out, number, Action, By, Every, Reach, Refused, Rule, Rules, To, Traffic,
    MAX_RULES, MAX_SITES,
};
