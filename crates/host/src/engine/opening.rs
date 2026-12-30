// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The commands for how a Space opens: with SealedOff's session, with Touch ID each time, or with a
//! password of its own.
//!
//! A Space's own password is known to nobody else: neither the master password nor the recovery key
//! opens such a Space. Passwords are wiped from memory as soon as they were used.
//!
//! Where it fits:
//! - Called by the page, from a Space's Protection tab and from its password field.
//! - Opening a Space with its password is `unlock_own` in `lifecycle.rs`. The rules and the sealing
//!   are in `crates/engine/src/opening.rs`.

use super::engine;
use super::errors::{explain, Res};
use super::lifecycle::busy;
use crate::shell::Shared;
use sealedoff_command::command;
use sealedoff_engine::opening::{Opening, Period};
use sealedoff_policy::Unlock as Opens;

/// Returns how Space `id` opens, for its Protection tab and its password field.
#[command]
pub(super) async fn opening(app: Shared<'_>, id: String) -> Res<Opening> {
    how_it_opens(app, id).await
}

/// Does the work of [`opening`], also for the window that asks for the password.
pub(crate) async fn how_it_opens(app: Shared<'_>, id: String) -> Res<Opening> {
    engine(app, move |m| m.opening(&id)).await
}

/// Returns the hint for a Space's own password. The page asks for it only when the user does,
/// because anyone at the Mac could read it.
pub(crate) async fn own_hint(app: Shared<'_>, id: String) -> Res<Option<String>> {
    engine(app, move |m| m.own_hint(&id)).await
}

/// Sets that a Space opens with SealedOff, or with Touch ID every time. The choice stays when a
/// preset is applied later.
#[command]
pub(super) async fn set_opens(app: Shared<'_>, id: String, how: Opens) -> Res<()> {
    engine(app, move |m| m.set_opens(&id, how)).await
}

/// Gives the open Space `id` a password of its own. Sealing its key takes about half a second.
pub(crate) async fn set_own_password(
    app: Shared<'_>,
    id: String,
    password: zeroize::Zeroizing<String>,
    hint: Option<String>,
    period: Period,
) -> Res<()> {
    let i = id.clone();
    busy(app, &id, "busy.sealing", None, move |d| {
        d.engine
            .lock()
            .unwrap()
            .set_own_password(&i, &password, hint, period)
            .map_err(|e| explain(e.into()))?;
        d.restyle(&i);
        Ok(())
    })
    .await
}

/// Changes a Space's own password. The current one is needed: Touch ID is not enough.
pub(crate) async fn change_own_password(
    app: Shared<'_>,
    id: String,
    current: zeroize::Zeroizing<String>,
    password: zeroize::Zeroizing<String>,
    hint: Option<String>,
    period: Period,
) -> Res<()> {
    let i = id.clone();
    busy(app, &id, "busy.sealing", None, move |d| {
        d.engine
            .lock()
            .unwrap()
            .change_own_password(&i, &current, &password, hint, period)
            .map_err(|e| explain(e.into()))
    })
    .await
}

/// Takes a Space's own password off, after it was typed once more. From then on the Space opens as
/// `how` says.
pub(crate) async fn remove_own_password(
    app: Shared<'_>,
    id: String,
    password: zeroize::Zeroizing<String>,
    how: Opens,
) -> Res<()> {
    let i = id.clone();
    busy(app, &id, "busy.sealing", None, move |d| {
        d.engine
            .lock()
            .unwrap()
            .remove_own_password(&i, &password, how)
            .map_err(|e| explain(e.into()))?;
        d.restyle(&i);
        Ok(())
    })
    .await
}

/// Sets for how long Touch ID opens the Space after its password was typed.
#[command]
pub(super) async fn set_own_period(app: Shared<'_>, id: String, period: Period) -> Res<()> {
    engine(app, move |m| m.set_own_period(&id, period)).await
}

/// Ends that period, so that the password is needed at the next start. This is *Ask for the
/// password again now*.
#[command]
pub(super) async fn ask_own_again(app: Shared<'_>, id: String) -> Res<()> {
    engine(app, move |m| m.ask_own_again(&id)).await
}

/// Returns whether `password` is the Space's own. This is *Check I still know it*, and a wrong
/// password counts as a try.
pub(crate) async fn check_own_password(
    app: Shared<'_>,
    id: String,
    password: zeroize::Zeroizing<String>,
) -> Res<bool> {
    let i = id.clone();
    busy(app, &id, "busy.checkingPassword", None, move |d| {
        d.engine
            .lock()
            .unwrap()
            .check_own_password(&i, &password)
            .map_err(|e| explain(e.into()))
    })
    .await
}
