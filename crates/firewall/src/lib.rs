// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Defines what a firewall is, and decides what it lets out.
//!
//! A firewall is a named list of rules that one or more Spaces go through. The first rule that fits
//! a connection decides; if none fits, the starting point does. A Space can go through several, and
//! then every one of them has to allow a connection, so their order makes no difference.
//!
//! The same code decides everywhere: in the appliance that stands in front of a Space, in the
//! engine when the user tries a connection or captures traffic, and in the command line. So what a
//! screen says about a connection is what happens to it.
//!
//! A firewall only narrows. The addresses of the local network and of the Mac are refused by the
//! network broker for every Space, before a firewall is asked, and no rule here can allow them.
//!
//! The files in this crate:
//! - `place.rs`: where a rule applies: a name, addresses, anywhere ([`Place`]), and [`Ports`].
//! - `judge.rs`: the list as it is judged ([`List`]), and the decision about a connection.
//! - `compare.rs`: whether a change lets out what was stopped before.
//! - `firewall.rs`: a firewall as the user sets it up ([`Firewall`]): the starting point, kinds of
//!   traffic, websites, and rules of their own.
//!
//! Where it fits:
//! - `crates/netbroker` judges every connection and every name lookup with a [`List`].
//! - `crates/engine/src/firewalls` keeps the firewalls and reads what a person typed;
//!   `crates/protocol` carries the lists to the appliance.
#![forbid(unsafe_code)]

mod compare;
mod firewall;
mod judge;
mod place;

pub use compare::loosens;
pub use firewall::{Around, Basic, By, Firewall, Refused, Rule, Traffic, MAX_RULES, MAX_SITES};
pub use judge::{lets_out, print, Action, Line, List, To};
pub use place::{BadPlace, BadPorts, Place, Ports, MAX_SPANS};

/// The most firewalls one Space goes through.
pub const MAX_IN_PATH: usize = 8;
