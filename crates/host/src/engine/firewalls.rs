// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The commands for firewalls: making and changing them, choosing which Spaces go through them,
//! trying a connection, and capturing what a Space sends and gets.
//!
//! The page sends a whole firewall for each change, with the version that it showed. So a change is
//! never made to a firewall that somebody else changed meanwhile. What a person typed is read here
//! and not in the page, so that every way in accepts and refuses the same.
//!
//! Where it fits:
//! - Called by the page. Before a change that lets anything out, before a capture and before saving
//!   one, the user is asked by `../control/sure.rs`.
//! - The rules are kept in `crates/engine/src/firewalls`, captures in `crates/engine/src/capture`.

use super::engine;
use super::errors::{explain, Refused, Res};
use super::network::{downloads_file, file_name};
use crate::shell::Shared;
use sealedoff_command::command;
use sealedoff_engine::capture::{CaptureView, Line};
use sealedoff_engine::firewalls::view::{FirewallView, TriedView};
use sealedoff_engine::firewalls::{typed, Action, Firewall, Place, Rule, To};
use sealedoff_engine::EngineError;
use serde::Serialize;

/// A firewall as the page works on it: what it shows, and the whole firewall to change and send
/// back.
#[derive(Serialize)]
pub(crate) struct Editable {
    #[serde(flatten)]
    view: FirewallView,
    whole: Firewall,
}

/// Turns a refusal about what was typed into the app's words.
fn wrong(e: typed::Wrong) -> Refused {
    explain(Box::new(EngineError::from(e)))
}

/// Returns every firewall, by its name.
#[command]
pub(super) async fn firewalls(app: Shared<'_>) -> Res<Vec<Editable>> {
    engine(app, |m| {
        m.firewall_views()
            .into_iter()
            .map(|view| {
                let whole = m.firewall(&view.id)?.firewall.clone();
                Ok(Editable { view, whole })
            })
            .collect()
    })
    .await
}

/// Makes a firewall, and returns its id. No Space goes through it yet.
#[command]
pub(super) async fn make_firewall(app: Shared<'_>, firewall: Firewall) -> Res<String> {
    engine(app, move |m| m.make_firewall(firewall)).await
}

/// Replaces firewall `id`, for every Space that goes through it, at once. `version` is the one that
/// the page showed. Returns the version it has now.
#[command]
pub(super) async fn change_firewall(
    app: Shared<'_>,
    id: String,
    version: u64,
    firewall: Firewall,
) -> Res<u64> {
    engine(app, move |m| {
        m.change_firewall(&id, Some(version), firewall)
    })
    .await
}

/// Deletes a firewall, and takes it out of every Space's path.
#[command]
pub(super) async fn delete_firewall(app: Shared<'_>, id: String) -> Res<()> {
    let users = engine(app, move |m| {
        let users: Vec<String> = m.uses_firewall(&id).iter().map(|r| r.id.clone()).collect();
        m.delete_firewall(&id, false)?;
        Ok(users)
    })
    .await?;
    for id in users {
        restyle(app, id).await?;
    }
    Ok(())
}

/// Sets which firewalls Space `id` goes through. A running Space changes at once.
#[command]
pub(super) async fn set_firewalls(app: Shared<'_>, id: String, firewalls: Vec<String>) -> Res<()> {
    let i = id.clone();
    engine(app, move |m| m.set_firewalls(&id, firewalls).map(|_| ())).await?;
    restyle(app, i).await
}

/// Updates the frame of a Space's windows.
async fn restyle(app: Shared<'_>, id: String) -> Res<()> {
    let d = app.desktop.clone();
    crate::shell::spawn_blocking(move || d.restyle(&id))
        .await
        .map_err(Refused::other)
}

/// Reads a website or an address for the lists of a firewall, as it is then kept.
#[command]
pub(super) async fn read_site(typed: String) -> Res<Place> {
    typed::site(&typed).map_err(wrong)
}

/// Reads a rule that was typed in, as it is then kept. It has no id yet.
#[command]
pub(super) async fn read_rule(
    action: Action,
    to: String,
    ports: String,
    note: String,
) -> Res<Rule> {
    let (to, ports) = typed::rule(&to, &ports).map_err(wrong)?;
    let rule = Rule {
        id: 0,
        action,
        to,
        ports,
        note: note.trim().into(),
        on: true,
    };
    // A rule that no firewall takes is refused while the user still looks at what they typed.
    let mut f = Firewall::new("", Action::Block);
    f.rules.push(rule.clone());
    f.check().map_err(|e| wrong(e.into()))?;
    Ok(rule)
}

/// What a try was about, as it was read, and its outcome.
#[derive(Serialize)]
pub(crate) struct Answered {
    to: String,
    port: u16,
    #[serde(flatten)]
    tried: TriedView,
}

/// Says what would become of a connection: of Space `space`, or by firewall `firewall` alone. The
/// port is 443 if none is given. Nothing is sent.
#[command]
pub(super) async fn try_connection(
    app: Shared<'_>,
    space: Option<String>,
    firewall: Option<String>,
    to: String,
    port: String,
) -> Res<Answered> {
    let (place, with) = typed::place(&to).map_err(wrong)?;
    // A port in the address was written there on purpose, or belongs to the kind of address.
    let port = match (with, port.trim()) {
        (Some(p), _) => p,
        (None, "") => 443,
        (None, p) => typed::one_port(p).map_err(wrong)?,
    };
    let (name, ip) = match &place {
        Place::Name(n) => (Some(n.clone()), None),
        Place::Net { first, bits: 32 } => (None, Some(*first)),
        _ => {
            return Err(wrong(typed::Wrong::Place(
                to.trim().chars().take(60).collect(),
            )))
        }
    };
    let shown = place.to_string();
    engine(app, move |m| {
        let to = To {
            name: name.as_deref(),
            ip,
            port,
        };
        let tried = match (&space, &firewall) {
            (Some(s), _) => m.try_connection(s, to)?,
            (None, Some(f)) => m.try_firewall(f, to)?,
            (None, None) => return Err(EngineError::NoSuchSpace(String::new())),
        };
        Ok(Answered {
            to: shown,
            port,
            tried: m.tried_view(tried),
        })
    })
    .await
}

/// Returns what these Spaces were refused last. It is in memory only.
#[command]
pub(super) async fn stopped_last(app: Shared<'_>, spaces: Vec<String>) -> Res<Vec<(String, Line)>> {
    engine(app, move |m| {
        let of = |id: &String| {
            let id = id.clone();
            m.stopped_last(&id)
                .into_iter()
                .map(move |l| (id.clone(), l))
        };
        let mut all: Vec<(String, Line)> = spaces.iter().flat_map(of).collect();
        all.sort_by_key(|(_, l)| std::cmp::Reverse(l.at));
        Ok(all)
    })
    .await
}

/// How many lines of a capture the page gets.
const LINES: usize = 500;

/// Starts to capture what Space `id` sends and gets, for `secs` seconds.
#[command]
pub(super) async fn start_capture(
    app: Shared<'_>,
    id: String,
    secs: u32,
    stopped_only: bool,
) -> Res<()> {
    let i = id.clone();
    engine(app, move |m| m.start_capture(&id, secs, stopped_only)).await?;
    restyle(app, i).await
}

/// Stops a capture. What it holds stays until it is cleared.
#[command]
pub(super) async fn stop_capture(app: Shared<'_>, id: String) -> Res<()> {
    let i = id.clone();
    engine(app, move |m| {
        m.stop_capture(&id);
        Ok(())
    })
    .await?;
    restyle(app, i).await
}

/// Returns the captures of these Spaces, running or ended.
#[command]
pub(super) async fn captures(app: Shared<'_>, spaces: Vec<String>) -> Res<Vec<CaptureView>> {
    engine(app, move |m| {
        Ok(spaces.iter().filter_map(|s| m.capture(s, LINES)).collect())
    })
    .await
}

/// Throws a capture away.
#[command]
pub(super) async fn clear_capture(app: Shared<'_>, id: String) -> Res<()> {
    let i = id.clone();
    engine(app, move |m| {
        m.clear_capture(&id);
        Ok(())
    })
    .await?;
    restyle(app, i).await
}

/// Saves a capture to a new file in Downloads, and returns the file's name.
#[command]
pub(super) async fn save_capture(app: Shared<'_>, id: String, headers_only: bool) -> Res<String> {
    let i = id.clone();
    let name = engine(app, move |m| match m.space(&i) {
        Some(r) => Ok(r.name.clone()),
        None => Err(EngineError::NoSuchSpace(i)),
    })
    .await?;
    let path = crate::shell::spawn_blocking(move || downloads_file(&name, "pcapng"))
        .await
        .map_err(Refused::other)?;
    let to = path.clone();
    engine(app, move |m| m.save_capture(&id, &to, headers_only)).await?;
    Ok(file_name(&path))
}
