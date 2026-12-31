// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Defines what the messages about services carry: the programs that run in a Space in the
//! background, such as Docker, for as long as it is open.
//!
//! The Mac names a service from this fixed list, never a command. What a Space says about its
//! services is its own word: it may hold up a restart, and is shown, and nothing else rests on it.
//!
//! Where it fits:
//! - `crates/guest-agent/src/services.rs` runs them, and reports on the watch connection.
//! - `crates/engine/src/services.rs` decides which a Space runs, and keeps what it last said.

use serde::{Deserialize, Serialize};

/// The ability to run services (`Services`, `ServiceEmpty`).
pub const ABILITY_SERVICES: &str = "services";

/// A program that runs in the background.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Service {
    Docker,
    Postgres,
}

impl Service {
    /// Every service there is.
    pub const ALL: [Service; 2] = [Service::Docker, Service::Postgres];
}

/// How a service is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ServiceState {
    Starting,
    Running,
    /// Its data was made by another major version of the program, which this one can't open.
    OtherVersion,
    /// The Space has no room left for it.
    NoRoom,
    /// It did not start, or ended again and again.
    Failed,
}

/// What a Space says about one of its services.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceInfo {
    pub service: Service,
    pub state: ServiceState,
    /// How many containers run, or how many programs are connected to the database.
    pub in_use: u32,
}

/// The most containers or connections that a Space may report.
pub const MAX_IN_USE: u32 = 100_000;

/// Returns whether `list` names no service twice, and every number is one that can be.
pub fn services_ok(list: &[ServiceInfo]) -> bool {
    list.len() <= Service::ALL.len()
        && list.iter().enumerate().all(|(i, s)| {
            s.in_use <= MAX_IN_USE && !list[..i].iter().any(|o| o.service == s.service)
        })
}
