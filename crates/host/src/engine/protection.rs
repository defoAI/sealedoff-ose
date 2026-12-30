// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The commands for a Space's protection: what may leave it or come into it, and whether that is
//! asked about, allowed or blocked.
//!
//! Where it fits:
//! - Called by the page, from a Space's Protection tab and from the activity feed.
//! - The settings are applied in `crates/engine/src/protection.rs`, and what they mean is in
//!   `crates/policy`.

use super::engine;
use super::errors::{explain, Refused, Res};
use crate::shell::Shared;
use crate::spaces;
use crate::util::blocking;
use sealedoff_command::command;
use sealedoff_policy::Kind as Crossing;

/// Changes one of a Space's own settings (SP-4). `what` is `access` (any, list, none), `copyOut` or
/// `files` (allow, ask, block), `sound` (on, off), `devices` (none, keys, drives, both) or
/// `microphone` (ask, block).
///
/// A running Space changes at once, and the answer is `now`. Where a virtual device has to be added
/// or removed, the change waits for the next start, and the answer is `nextStart`, `soundNextStart`
/// or `devicesNextStart`.
#[command]
pub(super) async fn set_protection(
    app: Shared<'_>,
    id: String,
    what: String,
    value: String,
) -> Res<&'static str> {
    use sealedoff_engine::Protect;
    let change = match what.as_str() {
        "access" => Protect::Internet(spaces::parse_access(&value).ok_or("unknown answer")?),
        "copyOut" => Protect::CopyOut(spaces::parse_verdict(&value).ok_or("unknown answer")?),
        "files" => Protect::Files(spaces::parse_verdict(&value).ok_or("unknown answer")?),
        "sound" => Protect::Sound(match value.as_str() {
            "on" => true,
            "off" => false,
            _ => return Err("unknown answer".into()),
        }),
        // Which kinds of device the user may hand to the Space.
        "devices" => Protect::Devices(match value.as_str() {
            "none" => sealedoff_policy::Devices::NONE,
            "keys" => sealedoff_policy::Devices {
                keys: true,
                drives: false,
            },
            "drives" => sealedoff_policy::Devices {
                keys: false,
                drives: true,
            },
            "both" => sealedoff_policy::Devices {
                keys: true,
                drives: true,
            },
            _ => return Err("unknown answer".into()),
        }),
        // Whether the Space may ask to use the microphone. There is no setting that always allows
        // it.
        "microphone" => {
            let to = match value.as_str() {
                "ask" => sealedoff_engine::microphone::Microphone::Ask,
                "block" => sealedoff_engine::microphone::Microphone::Block,
                _ => return Err("unknown answer".into()),
            };
            let d = app.desktop.clone();
            return blocking(move || d.set_microphone(&id, to).map_err(|e| explain(e.into())))
                .await
                .map(|()| "now");
        }
        _ => return Err("unknown setting".into()),
    };
    let d = app.desktop.clone();
    let i = id.clone();
    let applied = engine(app, move |m| m.set_protection(&id, change)).await?;
    // The frames of the Space's open windows say whether it has internet.
    crate::shell::spawn_blocking(move || d.restyle(&i))
        .await
        .map_err(Refused::other)?;
    Ok(match applied {
        sealedoff_engine::Applied::Now => "now",
        sealedoff_engine::Applied::NetworkDeviceOnNextStart => "nextStart",
        sealedoff_engine::Applied::SoundOnNextStart => "soundNextStart",
        sealedoff_engine::Applied::DevicesOnNextStart => "devicesNextStart",
    })
}

/// Lets this kind of crossing from `from` to `to` through without asking from now on (PO-7). This
/// is *Always allow* in the activity feed. It can't lift a block.
///
/// `crossing` is a paste if it is not given.
#[command]
pub(super) async fn always_allow(
    app: Shared<'_>,
    from: String,
    to: String,
    crossing: Option<String>,
) -> Res<()> {
    let kind = match crossing.as_deref() {
        None => Crossing::Paste,
        Some(kind) => spaces::parse_crossing(kind).ok_or("unknown crossing")?,
    };
    let (from, to) = (spaces::endpoint(from), spaces::endpoint(to));
    let d = app.desktop.clone();
    blocking(move || {
        d.engine
            .lock()
            .unwrap()
            .always_allow(kind, from, to)
            .map_err(|e| explain(e.into()))
    })
    .await
}
