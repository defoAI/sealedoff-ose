// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! The commands for kits, which are ready sets of apps and tools that are added to one Space in one
//! step.
//!
//! Adding or removing a kit changes the Space's template, so it ends in a job that builds the
//! template again. Some kits bring an AI agent that works inside the Space. The user can let such
//! an agent work without asking, and go back to the files from before it did.
//!
//! Where it fits:
//! - Called by the page. `control/acts/doing.rs` adds a kit for an assistant on the Mac.
//! - The kits themselves and their rules are in `crates/engine/src/kits.rs`.

use super::engine;
use super::errors::Res;
use super::lifecycle::busy;
use crate::shell::Shared;
use sealedoff_command::command;
use sealedoff_engine::jobs::Task;
use sealedoff_engine::SpaceChoices;

/// A kit as the Kits page shows it: what it is, which Spaces have it, and what it could do in each
/// Space.
#[derive(serde::Serialize)]
pub(super) struct KitView {
    #[serde(flatten)]
    pub(super) info: sealedoff_engine::kits::KitInfo,
    /// What the kit could do in each Space.
    pub(super) offers: Vec<KitOffer>,
}

/// What the Kits page needs to know about one kit in one Space.
#[derive(serde::Serialize)]
pub(super) struct KitOffer {
    pub(super) space: String,
    /// Why the Space can't take the kit. `None` if it can.
    pub(super) refusal: Option<sealedoff_engine::kits::Refusal>,
    /// Whether there is a snapshot from before the kit's agent worked without asking.
    pub(super) can_go_back: bool,
}

/// Returns every kit, with what it could do in each Space.
#[command]
pub(super) async fn kits(app: Shared<'_>) -> Res<Vec<KitView>> {
    engine(app, |m| {
        let spaces: Vec<String> = m
            .spaces()
            .filter(|r| !r.throwaway)
            .map(|r| r.id.clone())
            .collect();
        Ok(m.kits()
            .into_iter()
            .map(|info| {
                let offers = spaces
                    .iter()
                    .map(|s| KitOffer {
                        space: s.clone(),
                        refusal: m.kit_refusal(s, info.id).ok().flatten(),
                        can_go_back: info.assistant && m.before_assistant(s).is_some(),
                    })
                    .collect();
                KitView { info, offers }
            })
            .collect())
    })
    .await
}

/// Adds `kit` to Space `space`, or to a new Space called `new_name` (of the kind Coding, on the
/// template Developer).
///
/// `sites`, `github` and `packages` add the kit's websites, GitHub's, and those of npm and pip to the list
/// of a Locked down Space.
/// `without_asking` sets whether the kit's agent may work without asking. Returns the Space's id as
/// soon as the kit's job is in line; the activity shows how it goes on.
#[command]
#[allow(clippy::too_many_arguments)] // one for each choice on the kit's page, by its name
pub(super) async fn add_kit(
    app: Shared<'_>,
    kit: String,
    space: Option<String>,
    new_name: Option<String>,
    sites: bool,
    github: bool,
    packages: Option<bool>,
    without_asking: Option<bool>,
) -> Res<String> {
    let space = match space {
        Some(s) => s,
        None => {
            let name = new_name.unwrap_or_default();
            engine(app, move |m| {
                let name = name.trim();
                m.create_space(SpaceChoices {
                    name: (!name.is_empty()).then_some(name),
                    template: "developer",
                    ..SpaceChoices::of(sealedoff_engine::kinds::Kind::Coding)
                })
                .map(|r| r.id)
            })
            .await?
        }
    };
    let (s, k) = (space.clone(), kit.clone());
    let packages = packages == Some(true);
    let ((template, _), [sites, github, packages]) = engine(app, move |m| {
        // Websites were asked about only if the Space has a list now that lacks some of them. If it gets
        // a list later, or loses one of them, the job must not put them there.
        let r = m
            .space(&s)
            .filter(|r| r.settings().network == sealedoff_policy::Network::Allowlist);
        let lacks = |set: &str| {
            let sites = sealedoff_engine::kits::sites_called(set).unwrap_or_default();
            r.is_some_and(|r| sites.iter().any(|s| !r.allowlist.iter().any(|x| x == s)))
        };
        let wanted = [
            sites && lacks(&k),
            github && lacks("github"),
            packages && lacks("packages"),
        ];
        m.prepare_kit(&s, &k).map(|p| (p, wanted))
    })
    .await?;
    let task = Task::Kit {
        kit,
        space: space.clone(),
        sites,
        github,
        packages,
        without_asking,
    };
    crate::jobs::queue(app, template, task, true).await?;
    Ok(space)
}

/// Takes `kit` out of Space `space`, and out of its template too if no other Space on that template
/// has it on. With `sites`, its websites also leave the Space's list.
#[command]
pub(super) async fn remove_kit(
    app: Shared<'_>,
    kit: String,
    space: String,
    sites: bool,
) -> Res<()> {
    let (s, k) = (space.clone(), kit.clone());
    let build = engine(app, move |m| {
        let out = m.remove_kit(&s, &k)?;
        if sites {
            m.remove_kit_sites(&s, &k)?;
        }
        Ok(out)
    })
    .await?;
    if let Some((template, _)) = build {
        crate::jobs::run(app, template, Task::KitOut { kit, space }, true).await?;
    }
    Ok(())
}

/// Sets whether the agent in Space `id` may work without asking.
#[command]
pub(super) async fn set_without_asking(app: Shared<'_>, id: String, on: bool) -> Res<()> {
    engine(app, move |m| m.set_without_asking(&id, on)).await
}

/// Puts the websites called `kit` on the list of a Locked down Space, or takes them off: those of a kit,
/// `github`, or `packages` for npm and pip.
#[command]
pub(super) async fn kit_sites(app: Shared<'_>, id: String, kit: String, on: bool) -> Res<()> {
    engine(app, move |m| match on {
        true => m.add_kit_sites(&id, &kit),
        false => m.remove_kit_sites(&id, &kit),
    })
    .await
}

/// Stops the Space, and puts its files back to the snapshot taken when the Space started with its
/// agent allowed to work without asking. This is *Go back to before Claude started*.
///
/// The files as they are now are kept as a snapshot first.
#[command]
pub(super) async fn go_back_before_assistant(app: Shared<'_>, id: String) -> Res<()> {
    let i = id.clone();
    busy(app, &id, "busy.restoring", None, move |d| {
        let name = d
            .engine
            .lock()
            .unwrap()
            .before_assistant(&i)
            .ok_or("no snapshot to go back to")?;
        super::restore_now(&d, &i, &name)
    })
    .await
}
