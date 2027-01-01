// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The commands for the firewall: its rules, trying a connection, and capturing what a Space sends
//! and gets.
//!
//! The page sends what the rules would be, with the stamp of the state that it showed. So a change is
//! never made to rules that somebody else changed meanwhile. What a person typed is read here and not
//! in the page, so that every way in accepts and refuses the same.
//!
//! Where it fits:
//! - Called by the page. Before a change that lets anything out, before a capture and before saving
//!   one, the user is asked by `../control/sure.rs`.
//! - The rules are kept in `crates/engine/src/firewall`, captures in `crates/engine/src/capture`.

use super::engine;
use super::errors::{explain, Refused, Res};
use super::network::{downloads_file, file_name};
use crate::shell::Shared;
use sealedoff_command::command;
use sealedoff_engine::capture::{CaptureView, Line};
use sealedoff_engine::firewall::view::{FirewallView, TriedView};
use sealedoff_engine::firewall::{typed, Action, Place, Plan, Reach, Rule, Rules, To};
use sealedoff_engine::EngineError;
use serde::Serialize;

/// Turns a refusal about what was typed into the app's words.
fn wrong(e: typed::Wrong) -> Refused {
    explain(Box::new(EngineError::from(e)))
}

/// Returns all rules: those for every Space, and each Space's own.
#[command]
pub(super) async fn firewall(app: Shared<'_>) -> Res<FirewallView> {
    engine(app, |m| Ok(m.firewall_view())).await
}

/// Changes the rules, at once for every Space that runs. `stamp` is that of the rules that the page
/// showed. Returns the rules as they are now.
#[command]
pub(super) async fn change_rules(app: Shared<'_>, stamp: String, plan: Plan) -> Res<FirewallView> {
    engine(app, move |m| {
        m.change_rules(Some(&stamp), plan)?;
        Ok(m.firewall_view())
    })
    .await
}

/// Puts a small virtual machine in front of Space `id`, or takes it away.
#[command]
pub(super) async fn set_wall(app: Shared<'_>, id: String, on: bool) -> Res<()> {
    let i = id.clone();
    engine(app, move |m| m.set_wall(&id, on).map(|_| ())).await?;
    restyle(app, i).await
}

/// Starts what enforces Space `id`'s rules again, after it failed.
#[command]
pub(super) async fn firewall_again(app: Shared<'_>, id: String) -> Res<()> {
    engine(app, move |m| m.firewall_again(&id)).await
}

/// Updates the frame of a Space's windows.
async fn restyle(app: Shared<'_>, id: String) -> Res<()> {
    let d = app.desktop.clone();
    crate::shell::spawn_blocking(move || d.restyle(&id))
        .await
        .map_err(Refused::other)
}

/// A website that was typed, as a list keeps it.
#[derive(Serialize)]
pub(crate) struct Site {
    site: String,
    /// Whether it came with a path. A rule is for a whole website, so that part was left out.
    path: bool,
}

/// Reads a website for a list, as it is then kept.
#[command]
pub(super) async fn read_site(typed: String) -> Res<Site> {
    Ok(Site {
        site: typed::site(&typed).map_err(wrong)?,
        path: typed::has_path(&typed),
    })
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
    // A rule that can't be kept is refused while the user still looks at what they typed.
    let mut r = Rules::new(Reach::Any);
    r.rules.push(rule.clone());
    r.check().map_err(|e| wrong(e.into()))?;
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

/// Says what would become of a connection of Space `space`. The port is 443 if none is given. Nothing
/// is sent.
#[command]
pub(super) async fn try_connection(
    app: Shared<'_>,
    space: String,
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
        let tried = m.try_connection(&space, to)?;
        Ok(Answered {
            to: shown,
            port,
            tried: m.tried_view(&space, &tried)?,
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
