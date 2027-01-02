// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Asks the user before the app may protect a Space less, delete something, or end a question for
//! good.
//!
//! The app around the engine is another program, whose source is not public. So what it says the user
//! pressed is not enough for such a change: the engine asks as well, in a window the Mac draws, in
//! words of its own that the app can't choose.
//!
//! How it works:
//! 1. [`first`] is called for every command of the app, before it runs. [`RULES`] says which commands
//!    ask, and [`UNASKED`] names all others. A command in neither is refused, and a test fails.
//! 2. The rule compares what is asked for with how things are now. What is as strict as before, or
//!    stricter, is done without a question.
//! 3. After a yes the rule is asked again. If its question is another one by then, nothing is done.
//!
//! Where it fits:
//! - Called by `../door.rs`. The question's window is the one an assistant's request is shown in.
//! - What makes a Space less protected is decided by `would_loosen` in the engine.

use super::firewall::{self, own_plan};
use super::with_engine;
use super::words::{self, Val};
use crate::call::Args;
use crate::engine::{explain, keyed, App, Res};
use sealedoff_desktop_macos::projects::AgainView;
use sealedoff_desktop_macos::Strings;
use sealedoff_engine::appliances::{ApplianceKind, Internet};
use sealedoff_engine::assistants::{Said, Wanted};
use sealedoff_engine::firewall::{Plan, Wrong};
use sealedoff_engine::microphone::Microphone;
use sealedoff_engine::opening::Period;
use sealedoff_engine::{EngineError, SpaceManager, SpaceRecord};
use sealedoff_policy::{Endpoint, Unlock};
use serde::de::DeserializeOwned;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// A question to the user, in their language.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Question {
    title: String,
    body: String,
    yes: String,
    /// What a yes stands for, where the command has to know that there was one ([`agreed`]).
    stands: Option<String>,
}

/// What a rule looks at: the arguments of the command, and how things are now.
struct Now<'a> {
    app: &'a App,
    m: &'a SpaceManager,
    t: &'a Strings,
    args: &'a Args,
}

/// Returns the question for one command, or `None` if this change needs none. Fails if it can't tell,
/// and the command then does not run.
type Rule = fn(&Now) -> Res<Option<Question>>;

/// The commands that may need a yes.
const RULES: &[(&str, Rule)] = &[
    ("set_protection", |n| match n.protection()? {
        Some(w) => n.loosens(w),
        None => Ok(None),
    }),
    ("set_internet", |n| n.internet()),
    ("remove_vpn", |n| n.remove_vpn()),
    ("set_allowlist", |n| {
        let names = crate::engine::site_names(&n.arg::<Vec<String>>("names")?)?;
        let asks = n.loosens(Wanted {
            websites: Some(names.clone()),
            ..Wanted::default()
        })?;
        match asks {
            Some(q) => Ok(Some(q)),
            // A website that a Space allows can be an exception to what is blocked for every Space.
            None => n.rules_open(own_plan(n.space()?, |o| o.allow = names)),
        }
    }),
    ("unblock_site", |n| {
        // Only a website that is blocked can be let through again, and only such a name is shown.
        let name: String = n.arg("name")?;
        match n.space()?.blocked.contains(&name) {
            true => n.sites("ask.sites.unblock", vec![name]),
            false => Ok(None),
        }
    }),
    ("kit_sites", |n| n.kit_sites()),
    ("set_persona_sites", |n| n.persona_sites()),
    ("set_opens", |n| {
        n.loosens(Wanted {
            unlock: Some(n.arg::<Unlock>("how")?),
            ..Wanted::default()
        })
    }),
    ("set_keep_running", |n| {
        let r = n.space()?;
        Ok((n.on()? && !r.keep_running)
            .then(|| n.about(&r.name, "keep.askTitle", "keep.askBody", "keep.askOk")))
    }),
    ("change_rules", |n| n.change_rules()),
    ("set_wall", |n| {
        let r = n.space()?;
        let gone = r.wall && !n.on()?;
        Ok(gone.then(|| n.about(&r.name, "sure.wall", "sure.wall.body", "sure.settings.ok")))
    }),
    ("start_capture", |n| {
        let r = n.space()?;
        Ok(Some(n.about(
            &r.name,
            "sure.capture",
            "sure.capture.body",
            "netv.recordOk",
        )))
    }),
    ("save_capture", |n| {
        let r = n.space()?;
        let body = match n.arg::<bool>("headersOnly")? {
            true => "sure.capture.saveHeads",
            false => "sure.capture.saveAll",
        };
        Ok(Some(n.about(
            &r.name,
            "sure.capture.save",
            body,
            "template.save",
        )))
    }),
    ("set_forgets", |n| {
        let r = n.space()?;
        // Turning it on erases from now on; turning it off keeps what was to be erased.
        Ok(match (n.on()?, r.disposable) {
            (true, false) => {
                Some(n.about(&r.name, "forget.askTitle", "forget.askBody", "forget.askOk"))
            }
            (false, true) => {
                Some(n.about(&r.name, "sure.keep", "sure.keep.body", "sure.settings.ok"))
            }
            _ => None,
        })
    }),
    ("set_without_asking", |n| {
        let r = n.space()?;
        Ok(n.on()?
            .then(|| n.about(&r.name, "sure.alone", "sure.alone.body", "sure.settings.ok")))
    }),
    ("add_kit", |n| n.add_kit()),
    ("empty_service", |n| n.empty_service()),
    ("startup_allow", |n| {
        let r = n.space()?;
        let Some(kept) = &r.startup else {
            return Ok(None);
        };
        let mut q = n.about(
            &r.name,
            "sure.startup",
            "sure.startup.body",
            "sure.startup.ok",
        );
        q.stands = Some(starting_up(&r.id, &kept.sha256));
        Ok(Some(q))
    }),
    ("startup_remove", |n| {
        let r = n.space()?;
        Ok(r.startup.as_ref().map(|_| {
            n.about(
                &r.name,
                "sure.startupGone",
                "sure.startupGone.body",
                "sure.startupGone.ok",
            )
        }))
    }),
    ("always_allow", |n| {
        n.always(
            &crate::spaces::endpoint(n.arg("from")?),
            &crate::spaces::endpoint(n.arg("to")?),
            n.arg::<Option<String>>("crossing")?.as_deref() == Some("file"),
        )
    }),
    ("send_go", |n| {
        let (id, target) = (n.arg("id")?, n.arg("target")?);
        let always = n.arg::<bool>("always")?;
        // A send that does not exist yet must not get past the question by being named early.
        let s = n
            .app
            .desktop
            .send_asked(n.m, id, &target)
            .ok_or("no such send")?;
        // *Always allow* is asked even if the settings let this one through: they may change before
        // it goes.
        let lasting = always && s.to != Endpoint::Space(String::new());
        if !(s.asks || lasting && !s.blocked) {
            return Ok(None);
        }
        let mut q = match lasting {
            true => match n.always(&s.from, &s.to, true)? {
                Some(q) => q,
                None => return Ok(None),
            },
            false => {
                let from = n.called(&s.from)?;
                let to = match &s.to {
                    Endpoint::Space(id) if id.is_empty() => n.t.t("sure.send.throwaway", &[]),
                    e => n.called(e)?,
                };
                let (many, size) = (n.t.number(s.files.into()), n.t.size(s.bytes));
                let vars = [
                    ("from", from.as_str()),
                    ("to", &to),
                    ("n", &many),
                    ("size", &size),
                ];
                n.ask("sure.send", "sure.send.body", "sure.send.ok", &vars)
            }
        };
        // Two Spaces can have names that look alike, so the kind of each is said too.
        let kinds: Vec<_> = [&s.from, &s.to]
            .into_iter()
            .filter_map(|e| match e {
                Endpoint::Space(id) => n.m.space(id).map(words::kind_in),
                Endpoint::Mac => None,
            })
            .collect();
        q.body = format!("{}\n\n{}", q.body, words::body(n.t, kinds.iter()));
        q.stands = Some(sending(id, &target, always));
        Ok(Some(q))
    }),
    ("project_go", |n| n.project()),
    ("set_settings", |n| {
        let now = n.app.settings_now();
        let off = |name: &str| -> Res<bool> { Ok(n.arg::<Option<bool>>(name)? == Some(false)) };
        let touch = off("touchIdAfterLock")? && now.touch_id_after_lock;
        let hide = off("hideDetails")? && now.hide_details;
        let ask = |title, body| n.ask(title, body, "sure.settings.ok", &[]);
        Ok(match (touch, hide) {
            (false, false) => None,
            (true, false) => Some(ask("sure.touch", "sure.touch.body")),
            (false, true) => Some(ask("sure.hide", "ask.hide.off")),
            // The page changes one at a time. Both at once would need a question about both.
            (true, true) => return Err("one setting at a time".into()),
        })
    }),
    ("assistants_set", |n| {
        Ok((n.on()? && !n.m.door().on).then(|| {
            n.ask(
                "sure.assistants",
                "sure.assistants.body",
                "sure.settings.ok",
                &[],
            )
        }))
    }),
    ("set_remember", |n| {
        let r = n.space()?;
        Ok(
            (n.on()? && !n.app.settings_now().remember.contains(&r.id)).then(|| {
                n.about(
                    &r.name,
                    "sure.remember",
                    "sure.remember.body",
                    "sure.settings.ok",
                )
            }),
        )
    }),
    ("set_look", |n| {
        // The name is how the user knows a Space in every other question, so the app can't change it
        // by itself.
        let Some(name) = n.arg::<Option<String>>("name")? else {
            return Ok(None);
        };
        n.renames(name)
    }),
    ("rename_template", |n| {
        let (was, name) = (n.template()?, n.arg::<String>("name")?);
        let name = name.trim();
        let mut q = n.ask(
            "sure.rename",
            "sure.rename",
            "sure.settings.ok",
            &[("name", &was)],
        );
        q.body =
            n.t.t("sure.rename.to", &[("name", &was), ("to", &shown(name))]);
        Ok((name != was).then_some(q))
    }),
    ("set_retention", |n| {
        let r = n.space()?;
        let was = r.retention.unwrap_or_default().clamped();
        let to = sealedoff_engine::snapshots::Retention {
            hours: n.arg("hours")?,
            days: n.arg("days")?,
            weeks: n.arg("weeks")?,
        }
        .clamped();
        let fewer = to.hours < was.hours || to.days < was.days || to.weeks < was.weeks;
        Ok(fewer.then(|| {
            n.about(
                &r.name,
                "sure.snapshots",
                "sure.snapshots.body",
                "sure.settings.ok",
            )
        }))
    }),
    ("pin_snapshot", |n| {
        let r = n.space()?;
        Ok((!n.arg::<bool>("pinned")?).then(|| {
            n.about(
                &r.name,
                "sure.snapshots",
                "sure.snapshots.body",
                "sure.settings.ok",
            )
        }))
    }),
    ("set_audit_keep", |n| {
        // 0 keeps everything.
        let long = |days: u32| if days == 0 { u32::MAX } else { days };
        let days: u32 = n.arg("days")?;
        // Any other number is refused by the command, and has no line.
        if !sealedoff_engine::audit::KEEP_CHOICES.contains(&days) {
            return Err("not a choice".into());
        }
        Ok((long(days) < long(n.m.audit_keep())).then(|| {
            let mut q = n.ask("sure.audit", "sure.audit.body", "sure.settings.ok", &[]);
            q.body = format!(
                "{}\n\n{}",
                n.t.t(&format!("feed.audit.keep.{days}"), &[]),
                q.body
            );
            q
        }))
    }),
    ("restore_claim", |n| {
        let r = n.space()?;
        Ok(Some(n.about(
            &r.name,
            "sure.claim",
            "sure.claim.body",
            "sure.settings.ok",
        )))
    }),
    ("save_space_as_template", |n| {
        let r = n.space()?;
        Ok(Some(n.about(
            &r.name,
            "sure.copy",
            "sure.copy.body",
            "template.save",
        )))
    }),
    ("clone_space", |n| n.clones()),
    ("create_space", |n| {
        match n.arg::<Option<String>>("template")? {
            Some(t) => n.data_asks(&t, &n.arg::<String>("name")?),
            None => Ok(None),
        }
    }),
    ("start_from_template", |n| {
        n.data_asks(&n.arg::<String>("template")?, &n.arg::<String>("name")?)
    }),
    ("change_ready_template", |n| {
        n.data_asks(&n.arg::<String>("template")?, &n.template()?)
    }),
    ("throw_away_set_up", |n| {
        let name = n.template_named(&n.arg::<String>("draft")?)?;
        let mut q = n.ask("sure.draft", "sure.draft.body", "template.delete", &[]);
        q.body = format!("{name}\n\n{}", q.body);
        Ok(Some(q))
    }),
    ("set_own_period", |n| {
        let r = n.space()?;
        let to: Period = n.arg("period")?;
        let was = r.own.as_ref().ok_or("no password of its own")?.period;
        // No period at all is the strictest.
        Ok((to.secs().unwrap_or(0) > was.secs().unwrap_or(0)).then(|| {
            let mut q = n.about(
                &r.name,
                "sure.period",
                "sure.period.body",
                "sure.settings.ok",
            );
            let long = match to {
                Period::Day => "opens.period.day",
                Period::Week => "opens.period.week",
                Period::TwoWeeks => "opens.period.twoWeeks",
                Period::Always => "opens.period.always",
            };
            q.body = format!("{}\n\n{}", n.t.t(long, &[]), q.body);
            q
        }))
    }),
    ("vpn_use", |n| {
        let r = n.space()?;
        Ok(r.vpn.is_some().then(|| {
            let mut q = n.about(&r.name, "sure.vpn", "sure.vpn.body", "sure.settings.ok");
            // The servers in the file that takes its place, as they were read from it.
            let new = crate::secrets::vpn_servers().join("\n");
            q.body = format!("{}\n\n{new}", q.body);
            q
        }))
    }),
    ("send_mode", |n| {
        let mode: sealedoff_protocol::SendMode = n.arg("mode")?;
        Ok((mode == sealedoff_protocol::SendMode::Move)
            .then(|| n.ask("sure.move", "sure.move.body", "sure.settings.ok", &[])))
    }),
    ("job_again", |n| n.again()),
    ("space_file_add", |n| n.space_file_add()),
    ("space_file_save", |n| {
        let r = n.space()?;
        let open = n.arg::<bool>("withFiles")? && !n.arg::<bool>("lock")?;
        Ok(open.then(|| n.about(&r.name, "sure.export", "sure.export.body", "template.save")))
    }),
    ("start_record", |n| {
        let r = n.space()?;
        Ok(Some(n.about(
            &r.name,
            "netv.recordTitle",
            "netv.recordBody",
            "netv.recordOk",
        )))
    }),
    ("delete_space", |n| {
        let r = n.space()?;
        let body = match r.is_persona() {
            true => "social.delete.text",
            false => "own.deleteBody",
        };
        let mut q = n.about(&r.name, "own.deleteTitle", body, "own.deleteOk");
        // What the app can't change, beside the name that it can ask to change.
        let facts = [
            words::kind_of(r),
            words::line("ask.fact.size").with("size", Val::Size(n.m.volume_bytes(&r.id))),
        ];
        q.body = format!("{}\n\n{}", q.body, words::body(n.t, facts.iter()));
        Ok(Some(q))
    }),
    ("restore_snapshot", |n| n.restore(n.arg("name")?)),
    ("go_back_before_assistant", |n| {
        match n.m.before_assistant(&n.space()?.id) {
            Some(name) => n.restore(name),
            None => Ok(None),
        }
    }),
    ("change_template", |n| n.change_template()),
    ("reset_template", |n| {
        let t = n.template()?;
        Ok(Some(n.ask(
            "template.resetTitle",
            "template.resetBody",
            "template.reset",
            &[("template", &t)],
        )))
    }),
    ("delete_template", |n| n.delete_template()),
    ("start_fresh", |n| {
        Ok(Some(n.ask(
            "back.fresh.title",
            "back.fresh.body",
            "back.fresh.ok",
            &[],
        )))
    }),
];

/// The commands that never need a yes: they only look, make a Space stricter, do what the user can
/// take back, or ask in a window of the engine themselves.
const UNASKED: &[&str] = &[
    // Looking.
    "all_snapshots",
    "captures",
    "firewall",
    // It only starts again what failed.
    "firewall_again",
    "read_rule",
    "read_site",
    "stopped_last",
    "try_connection",
    "assistants",
    "audit",
    "claims",
    "clone_about",
    "engine_report",
    "files_menu",
    "icon",
    "job_next",
    "kits",
    "find_tools",
    "library",
    "memory_read",
    "network",
    "onboarding",
    "opening",
    "overview",
    "projects",
    "startup_about",
    "recovery",
    "rules_view",
    "running",
    "send_targets",
    "sends",
    "settings",
    "snapshots",
    "space_file_plan",
    "space_file_waiting",
    "space_now",
    "startup_notes",
    "terms",
    "terms_text",
    // Whether this build runs the journeys, which no release does.
    "test_mode",
    "updates",
    "window_picture",
    "fetch_catalog",
    "updates_check",
    // Opening, starting and stopping. What asks for Touch ID or a password does so in the engine.
    "ask_again",
    "ask_own_again",
    "forget_now",
    "fresh_read",
    "get_ready",
    "give_more_memory",
    "new_throwaway",
    "new_tor_path",
    "open_app",
    "open_files",
    "open_site",
    "open_when_ready",
    "pause",
    "pause_all",
    "quit_asked",
    "quit_now",
    "recheck_network",
    "restart",
    "restart_for_apps",
    "show_state_folder",
    "show_window",
    "space_file_open",
    "start",
    "stop",
    "stop_all",
    "stop_everything",
    "stop_now",
    "stop_waiting",
    "switch_to",
    "window_closing",
    // Stricter, or an end to something.
    "assistants_disconnect",
    "block_site",
    "close_connection",
    "device_rule_stop",
    "remove_always_allow",
    "terms_not_now",
    // The Pi-hole takes out ads. It hides nothing, and neither does going round it.
    "allow_site",
    "pause_pihole",
    // Making something new. A new Space holds nothing yet that could be lost. A copy of a Space's files
    // was asked about when it was saved as a template.
    "create_mac",
    "create_persona",
    "duplicate_template",
    "new_template",
    "save_space_apps",
    "add_tools",
    "remove_tool",
    "set_up_mac",
    "take_snapshot",
    // Windows of the engine that ask themselves, the Mac's own panels, and lists saved to Downloads.
    "back_window",
    "files_from_menu",
    "first_password_window",
    "master_window",
    "own_window",
    "project_choose",
    "startup_choose",
    "save_audit_copy",
    "save_connection_log",
    "save_set_up",
    "space_file_choose",
    "space_file_unlock",
    "stop_record",
    // A capture is in memory only: stopping it keeps it, and clearing it takes nothing else away.
    "clear_capture",
    "stop_capture",
    "unlock_window",
    "vpn_choose",
    "vpn_forget",
    // Files that go where the user points, one send at a time.
    "project_all",
    "project_stop",
    // It only makes the Space stricter: nothing in it is root from its next start.
    "startup_stop",
    "send_cancel",
    "send_clean",
    "send_decline",
    "send_show",
    // How things look and are kept, and what is taken back as easily.
    "cancel_copy",
    "forget_claims",
    "job_cancel",
    "job_put_away",
    "put_app_back",
    "remove_kit",
    "restart_set_up",
    "set_advanced",
    "set_app",
    "set_links_to_throwaway",
    "set_mac_size",
    "set_space_language",
    "set_space_size",
    "set_space_template",
    "space_file_forget",
    "space_file_offer_ended",
    "tell",
    "undo_template",
    "update_template",
    "updates_copy",
    "newer_check",
    "newer_restart",
    "question_show",
    "updates_finish",
    "updates_not_tonight",
    "updates_pause",
    "updates_row",
    "updates_set",
    "updates_undo",
    // The first run and the terms.
    "agree_to_terms",
    "onboarding_build",
    "onboarding_hide",
    "onboarding_set_up",
    "onboarding_step",
    "onboarding_touch_id",
    // Only in a build with the development log.
    "dev_log",
];

/// Asks the user about the command `name` of the app, if it needs a yes. Fails with
/// `error.cancelled` unless they said yes, or with `error.resting` if they can't be asked just now,
/// and the command must then not run.
///
/// Must not be called on the main thread, which draws the question.
pub(crate) fn first(app: &App, name: &str, args: &Args) -> Res<()> {
    let Some((_, rule)) = RULES.iter().find(|(n, _)| *n == name) else {
        // The journeys' own commands are in no release.
        let known =
            UNASKED.contains(&name) || (cfg!(feature = "ui-test") && name.starts_with("test_"));
        return match known {
            true => Ok(()),
            false => Err(format!("nothing says whether {name} needs a yes").into()),
        };
    };
    let t = Strings::load();
    let now = || {
        with_engine(app, |m| {
            rule(&Now {
                app,
                m,
                t: &t,
                args,
            })
        })
    };
    let Some(q) = now()? else { return Ok(()) };
    may_ask()?;
    let said = match crate::journeys::sure(&q.title, &q.body) {
        Some(true) => Said::Yes,
        Some(false) => Said::No,
        None => words::shown(&q.title, &q.body, &q.yes, &t.t("cancel", &[])),
    };
    // A question that was not shown, or that nobody answered, says nothing about the user.
    if said != Said::Nothing {
        answered(said == Said::Yes);
    }
    let yes = said == Said::Yes;
    // What the user agreed to has to be what would happen now.
    let stands = q.stands.clone();
    if !yes || now()? != Some(q) {
        return Err(keyed("error.cancelled", "", ""));
    }
    if let Some(what) = stands {
        let mut all = AGREED.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|(_, at)| at.elapsed() < AGREED_FOR);
        all.push((what, Instant::now()));
    }
    Ok(())
}

/// What the user said yes to and no command has used yet. Between the question and the command other
/// commands of the app can change what the rule looked at. So a command that finds something the user
/// has to be asked about looks here for the yes, under the lock with which it goes on.
static AGREED: Mutex<Vec<(String, Instant)>> = Mutex::new(Vec::new());
/// How long after the yes the command has to begin. It begins at once.
const AGREED_FOR: Duration = Duration::from_secs(60);

/// Returns whether the user said yes to `what`, and uses that yes up.
pub(crate) fn agreed(what: &str) -> bool {
    let mut all = AGREED.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|(_, at)| at.elapsed() < AGREED_FOR);
    match all.iter().position(|(w, _)| w == what) {
        Some(i) => {
            all.remove(i);
            true
        }
        None => false,
    }
}

/// What a yes to a Space with the data of template `t` stands for.
pub(crate) fn data_of(t: &str) -> String {
    format!("data of {t}")
}

/// What a yes to a clone of Space `id` called `name` stands for: `files`, or none of them.
pub(crate) fn clone_of(
    id: &str,
    name: &str,
    files: &Option<sealedoff_engine::ready::Files>,
) -> String {
    format!("clone of {id} called {:?} with {files:?}", name.trim())
}

/// What a yes to the Space file with this hash stands for, if it brings Docker.
pub(crate) fn docker_in(planned: &str) -> String {
    format!("docker from the file {planned}")
}

/// What a yes to deleting all that `service` kept in Space `id` stands for.
pub(crate) fn emptying(id: &str, service: sealedoff_protocol::Service) -> String {
    format!("empty {service:?} in {id}")
}

/// What a yes to the start-up script of Space `id` stands for: the folder with this hash.
pub(crate) fn starting_up(id: &str, sha256: &str) -> String {
    format!("start-up script {sha256} in {id}")
}

/// What a yes to send `id` stands for.
pub(crate) fn sending(
    id: u64,
    to: &sealedoff_desktop_macos::sends::Target,
    always: bool,
) -> String {
    format!("send {id} to {to:?}, always {always}")
}

/// What a yes to copy the project `v` stands for: this one, as it was counted.
pub(crate) fn bringing(v: &sealedoff_desktop_macos::projects::View) -> String {
    format!(
        "project {} into {}: {} entries, {} bytes, {} secrets, all {}",
        v.id, v.space, v.entries, v.bytes, v.secrets.count, v.all
    )
}

/// How many times in a row the user may say no before the app's questions rest, and for how long after
/// the last of them.
const NOES: usize = 3;
const REST: Duration = Duration::from_secs(60);
/// A no counts for this long.
const REMEMBERED: Duration = Duration::from_secs(600);
/// When the user said no, since the last yes.
static SAID_NO: Mutex<Vec<Instant>> = Mutex::new(Vec::new());

/// Returns whether the user said no so often just now that nothing is asked for a while. An app that
/// asks again and again must not get a yes by wearing them out.
fn resting() -> bool {
    let mut all = SAID_NO.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|t| t.elapsed() < REMEMBERED);
    all.len() >= NOES && all.last().is_some_and(|t| t.elapsed() < REST)
}

/// Fails with `error.resting` while nothing is asked. That is said to the user, or the button that
/// they pressed would seem broken.
pub(crate) fn may_ask() -> Res<()> {
    match resting() {
        true => Err(keyed("error.resting", "", "")),
        false => Ok(()),
    }
}

/// Remembers an answer for [`resting`].
pub(crate) fn answered(yes: bool) {
    let mut all = SAID_NO.lock().unwrap_or_else(|e| e.into_inner());
    match yes {
        true => all.clear(),
        false => all.push(Instant::now()),
    }
}

/// Joins the parts of a question's text that are not empty.
fn joined(parts: [String; 2]) -> String {
    let full: Vec<String> = parts.into_iter().filter(|p| !p.is_empty()).collect();
    full.join("\n\n")
}

/// Returns a name that the app sent as one short line, so that it can't add lines to a question.
fn shown(name: &str) -> String {
    let one: String = name
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(80)
        .collect();
    sealedoff_words::plain(&one)
}

impl Now<'_> {
    /// Returns the argument `name`. Fails if it is missing or no `T`: what the rule can't read must not
    /// get past it.
    fn arg<T: DeserializeOwned>(&self, name: &str) -> Res<T> {
        let v = self.args.get(name).cloned().unwrap_or_default();
        serde_json::from_value(v).map_err(|e| format!("the argument {name}: {e}").into())
    }

    /// Whether the command turns something on.
    fn on(&self) -> Res<bool> {
        self.arg("on")
    }

    /// Returns the Space the command is about.
    fn space(&self) -> Res<&SpaceRecord> {
        let id: String = self.arg("id")?;
        self.m
            .space(&id)
            .ok_or_else(|| format!("no Space {id}").into())
    }

    /// Returns a question in the lines with these keys.
    fn ask(&self, title: &str, body: &str, yes: &str, vars: &[(&str, &str)]) -> Question {
        let say = |k: &str| self.t.t(k, vars);
        Question {
            title: say(title),
            body: say(body),
            yes: say(yes),
            stands: None,
        }
    }

    /// Returns a question about the Space called `name`.
    fn about(&self, name: &str, title: &str, body: &str, yes: &str) -> Question {
        self.ask(title, body, yes, &[("name", name)])
    }

    /// Returns the question about settings that protect the Space less, with a line for each.
    fn loosens(&self, w: Wanted) -> Res<Option<Question>> {
        let r = self.space()?;
        let all = self
            .m
            .would_loosen(&r.id, &w)
            .map_err(|e| explain(e.into()))?;
        if all.is_empty() {
            return Ok(None);
        }
        let mut q = self.about(
            &r.name,
            "sure.settings",
            "sure.settings",
            "sure.settings.ok",
        );
        q.body = words::body(self.t, words::differs(&r.name, &all).iter());
        Ok(Some(q))
    }

    /// Returns the question about a new name for the Space.
    fn renames(&self, name: String) -> Res<Option<Question>> {
        let r = self.space()?;
        if name.trim() == r.name {
            return Ok(None);
        }
        let mut q = self.about(&r.name, "sure.rename", "sure.rename", "sure.settings.ok");
        q.body = self.t.t(
            "sure.rename.to",
            &[("name", &r.name), ("to", &shown(&name))],
        );
        Ok(Some(q))
    }

    /// Reads the arguments of `set_protection` as the settings they are.
    fn protection(&self) -> Res<Option<Wanted>> {
        use crate::spaces::{parse_access, parse_verdict};
        let value: String = self.arg("value")?;
        let mut w = Wanted::default();
        match self.arg::<String>("what")?.as_str() {
            "access" => w.internet = Some(parse_access(&value).ok_or("unknown answer")?),
            "copyOut" => w.copying_out = Some(parse_verdict(&value).ok_or("unknown answer")?),
            "files" => w.files = Some(parse_verdict(&value).ok_or("unknown answer")?),
            "sound" => w.sound = Some(value == "on"),
            "devices" => {
                w.security_keys = Some(matches!(value.as_str(), "keys" | "both"));
                w.drives = Some(matches!(value.as_str(), "drives" | "both"));
            }
            "microphone" if value == "ask" => w.microphone = Some(Microphone::Ask),
            "microphone" => return Ok(None),
            _ => return Err("unknown setting".into()),
        }
        Ok(Some(w))
    }

    /// Asks before a Space loses Tor or its VPN, or comes online.
    fn internet(&self) -> Res<Option<Question>> {
        let how: String = self.arg("how")?;
        let to = match how.as_str() {
            "normal" => Internet::Normal,
            "off" => return Ok(None),
            list => Internet::Through(
                list.split(',')
                    .map(ApplianceKind::parse)
                    .collect::<Option<_>>()
                    .ok_or("no such appliance")?,
            ),
        };
        self.leaves(to)
    }

    /// Asks about the way `to` for the command's Space, in the words for what it loses.
    fn leaves(&self, to: Internet) -> Res<Option<Question>> {
        let r = self.space()?;
        let w = Wanted {
            connection: Some(to.clone()),
            ..Wanted::default()
        };
        // Also `None` when it loses nothing.
        let Some(general) = self.loosens(w)? else {
            return Ok(None);
        };
        let through = |i: &Internet, k| matches!(i, Internet::Through(all) if all.contains(&k));
        let lost = |k| through(&r.internet, k) && !through(&to, k);
        let hidden = through(&to, ApplianceKind::Tor) || through(&to, ApplianceKind::Vpn);
        let (tor, vpn) = (lost(ApplianceKind::Tor), lost(ApplianceKind::Vpn));
        let [title, body, yes] = match (tor, vpn, hidden) {
            (true, _, false) => ["net.normalTitle", "net.normalBody", "net.normalOk"],
            (false, true, false) => ["net.normalTitleVpn", "net.normalBodyVpn", "net.normalOk"],
            (true, _, true) => ["path.leave.tor", "path.leave.torBody", "path.leave.ok"],
            (false, true, true) => ["path.leave.vpn", "path.leave.vpnBody", "path.leave.ok"],
            // It was offline and comes online.
            (false, false, _) => return Ok(Some(general)),
        };
        Ok(Some(self.about(&r.name, title, body, yes)))
    }

    /// Asks before a change of the rules lets out something that was stopped.
    fn change_rules(&self) -> Res<Option<Question>> {
        // The command is refused if the rules are other ones by then. So what is compared here is
        // what will be changed.
        if self.arg::<String>("stamp")? != self.m.rules_stamp() {
            return Err(explain(EngineError::from(Wrong::Changed).into()));
        }
        self.rules_open(self.arg("plan")?)
    }

    /// Returns the question for a change of the rules, or `None` if nothing opens.
    fn rules_open(&self, mut plan: Plan) -> Res<Option<Question>> {
        // Rules that can't be kept are refused by the engine, with the reason, and have no question.
        if self.m.check_plan(&mut plan).is_err() {
            return Ok(None);
        }
        let opens = self.m.would_open(&plan);
        if opens.is_empty() {
            return Ok(None);
        }
        let of_one = plan.every.is_none() && opens.len() == 1;
        let name = opens.first().and_then(|o| self.m.space(&o.space));
        let mut q = match name.filter(|_| of_one) {
            Some(r) => self.about(
                &r.name,
                "sure.fw.space",
                "sure.fw.space",
                "sure.settings.ok",
            ),
            None => self.about("", "sure.fw.every", "sure.fw.every", "sure.settings.ok"),
        };
        let what = firewall::differs(self.m, &plan);
        let then = firewall::effect(self.m, &plan, &opens);
        q.body = joined([
            words::body(self.t, what.iter()),
            words::body(self.t, then.iter()),
        ]);
        Ok(Some(q))
    }

    /// Asks before the VPN's file is erased.
    fn remove_vpn(&self) -> Res<Option<Question>> {
        let r = self.space()?;
        Ok(Some(self.about(
            &r.name,
            "path.leave.vpn",
            "path.forgetBody",
            "sure.settings.ok",
        )))
    }

    /// Asks about `sites`, with the line `key`.
    fn sites(&self, key: &'static str, sites: Vec<String>) -> Res<Option<Question>> {
        let r = self.space()?;
        let mut q = self.about(
            &r.name,
            "sure.settings",
            "sure.settings",
            "sure.settings.ok",
        );
        q.body = words::body(self.t, std::iter::once(&words::sites(key, &r.name, &sites)));
        Ok(Some(q))
    }

    /// Asks before the websites of a kit go on a Space's list.
    fn kit_sites(&self) -> Res<Option<Question>> {
        let kit: String = self.arg("kit")?;
        let r = self.space()?;
        let mut all = r.allowlist.clone();
        all.extend(self.kit(&kit)?);
        if !self.on()? {
            return Ok(None);
        }
        let asks = self.loosens(Wanted {
            websites: Some(all.clone()),
            ..Wanted::default()
        })?;
        match asks {
            Some(q) => Ok(Some(q)),
            None => self.rules_open(own_plan(r, |o| o.allow = all)),
        }
    }

    /// Asks before a persona may reach a website that it could not reach before.
    fn persona_sites(&self) -> Res<Option<Question>> {
        let has = &self.space()?.persona.as_ref().ok_or("not a persona")?.sites;
        let asked: Vec<String> = self.arg("sites")?;
        let mut new =
            sealedoff_engine::personas::clean_sites(&asked).map_err(|e| explain(e.into()))?;
        new.retain(|s| !has.contains(s));
        if new.is_empty() {
            return Ok(None);
        }
        self.sites("ask.sites.add", new)
    }

    /// Asks before a project is copied into a Space, with what the engine counted in its folder.
    fn project(&self) -> Res<Option<Question>> {
        /// How many names a line may have.
        const FEW: usize = 6;
        let id: u64 = self.arg("project")?;
        let v = self
            .app
            .desktop
            .project_asked(id)
            .ok_or("no such project")?;
        let r = self.m.space(&v.space).ok_or("no such Space")?;
        let project = shown(&v.name);
        let vars = [("project", project.as_str()), ("name", &r.name)];
        let mut q = self.ask(
            "sure.project",
            "sure.project.body",
            "sure.project.ok",
            &vars,
        );
        // Names from the folder, each on one short line, and how many more there are.
        let few = |names: Vec<String>, count: u64| {
            let mut few: Vec<String> = names.into_iter().take(FEW).collect();
            let more = count.saturating_sub(few.len() as u64);
            if more > 0 {
                few.push(
                    self.t
                        .t("sure.project.more", &[("n", &self.t.number(more))]),
                );
            }
            self.listed(&few)
        };
        let (n, size) = (self.t.number(v.files), self.t.size(v.bytes));
        let mut lines = vec![self.t.t("sure.send.body", &[("n", &n), ("size", &size)])];
        for (key, names) in [
            ("sure.project.hidden", &v.hidden),
            ("sure.project.secrets", &v.secrets),
            ("sure.project.left", &v.left_out),
        ] {
            if names.count > 0 {
                let said = few(names.first.iter().map(|h| shown(h)).collect(), names.count);
                lines.push(self.t.t(key, &[("names", &said)]));
            }
        }
        if v.address {
            lines.push(self.t.t("sure.project.address", &[]));
        }
        // The number of files above has those in it that the user wanted too.
        for (key, comes) in [("sure.project.again", false), ("sure.project.all", true)] {
            let these = |a: &&AgainView| (v.all && a.useful) == comes;
            let said = |a: &AgainView| format!("{} ({})", shown(&a.path), self.t.number(a.files));
            let names: Vec<String> = v.again.iter().filter(these).map(said).collect();
            if names.is_empty() {
                continue;
            }
            // Beyond the first names it isn't known which kind the others are, and they are counted
            // with those that are left out.
            let beyond = match comes {
                true => 0,
                false => v.again_count - v.again.len() as u64,
            };
            let count = names.len() as u64 + beyond;
            lines.push(self.t.t(key, &[("names", &few(names, count))]));
        }
        if r.disposable {
            lines.push(
                self.t
                    .t("sure.project.forgets", &[("name", r.name.as_str())]),
            );
        }
        // Two Spaces can have names that look alike, so its kind is said too.
        let kind = words::body(self.t, std::iter::once(&words::kind_in(r)));
        q.body = format!("{}\n\n{}\n\n{kind}", lines.join("\n"), q.body);
        q.stands = Some(bringing(&v));
        Ok(Some(q))
    }

    /// Asks before a kit opens websites in a Space that has a list, or lets its assistant work alone.
    fn add_kit(&self) -> Res<Option<Question>> {
        let space = self.arg::<Option<String>>("space")?;
        let r = match &space {
            Some(id) => Some(self.m.space(id).ok_or("no such Space")?),
            None => None,
        };
        self.kit_asks(
            r,
            &shown(&self.arg::<Option<String>>("newName")?.unwrap_or_default()),
            &self.arg::<String>("kit")?,
            [
                self.arg("sites")?,
                self.arg("github")?,
                self.arg::<Option<bool>>("packages")? == Some(true),
            ],
            self.arg::<Option<bool>>("withoutAsking")? == Some(true),
        )
    }

    /// Asks before a Space file brings Docker. Any other makes a new Space that holds nothing yet, and what
    /// it asks for is on the sheet.
    fn space_file_add(&self) -> Res<Option<Question>> {
        let planned: String = self.arg("planned")?;
        let Some(name) = self.app.space_files.brings_docker(&planned) else {
            return Ok(None);
        };
        let given = self.arg::<Option<String>>("name")?;
        let name = given.filter(|n| !n.trim().is_empty()).unwrap_or(name);
        let name = shown(&name);
        let mut q = self.about(&name, "sure.docker", "sure.docker.body", "sure.docker.ok");
        q.stands = Some(docker_in(&planned));
        Ok(Some(q))
    }

    /// Asks before everything a service kept is deleted.
    fn empty_service(&self) -> Res<Option<Question>> {
        use sealedoff_protocol::Service;
        let r = self.space()?;
        let service: Service = self.arg("service")?;
        let (title, body) = match service {
            Service::Docker => ("sure.emptyDocker", "sure.emptyDocker.body"),
            Service::Postgres => ("sure.emptyPostgres", "sure.emptyPostgres.body"),
        };
        let mut q = self.about(&r.name, title, body, "sure.empty.ok");
        q.stands = Some(emptying(&r.id, service));
        Ok(Some(q))
    }

    /// Returns the question about a kit for Space `r`, or for a new one called `new`.
    fn kit_asks(
        &self,
        r: Option<&SpaceRecord>,
        new: &str,
        kit: &str,
        [with_sites, github, packages]: [bool; 3],
        alone: bool,
    ) -> Res<Option<Question>> {
        // The websites are asked about only where there is a list that they would go on.
        let mut sites = Vec::new();
        if let Some(r) = r.filter(|r| r.settings().network == sealedoff_policy::Network::Allowlist)
        {
            for (set, wanted) in [
                (kit, with_sites),
                ("github", github),
                ("packages", packages),
            ] {
                if wanted {
                    sites.extend(self.kit(set)?);
                }
            }
            sites.retain(|s| !r.allowlist.contains(s));
        }
        let name = r.map_or(new, |r| r.name.as_str());
        let opens = (!sites.is_empty()).then(|| {
            words::body(
                self.t,
                std::iter::once(&words::sites("ask.sites.add", name, &sites)),
            )
        });
        // Working alone is asked for a new Space too: the user will put files in it later. One question
        // says both.
        // Docker changes what the programs of a Space can do, and what they leave behind.
        if kit == "docker" {
            let mut q = self.about(name, "sure.docker", "sure.docker.body", "sure.docker.ok");
            if let Some(o) = opens {
                q.body = format!(
                    "{}\n\n{o}\n\n{}",
                    q.body,
                    self.t.t("sure.docker.sites", &[("name", name)])
                );
            }
            return Ok(Some(q));
        }
        let mut q = match (alone, &opens) {
            (false, None) => return Ok(None),
            (true, _) => self.about(name, "sure.alone", "sure.alone.body", "sure.settings.ok"),
            (false, Some(_)) => {
                self.about(name, "sure.settings", "sure.settings", "sure.settings.ok")
            }
        };
        q.body = match (alone, opens) {
            (true, Some(o)) => format!("{}\n\n{o}", q.body),
            (false, Some(o)) => o,
            _ => q.body,
        };
        Ok(Some(q))
    }

    /// Asks again before a job that failed is tried again, if it does what is asked about. The user may
    /// have thought better of it since.
    fn again(&self) -> Res<Option<Question>> {
        use sealedoff_engine::jobs::Task;
        let id: u64 = self.arg("id")?;
        let all = self.app.jobs.snapshot();
        let Some(f) = all.failed.iter().find(|f| f.id == id) else {
            // One that runs starts over, with the yes it had.
            return Ok(None);
        };
        match &f.task {
            Task::Kit {
                kit,
                space,
                sites,
                github,
                packages,
                without_asking,
            } => self.kit_asks(
                Some(self.m.space(space).ok_or("no such Space")?),
                "",
                kit,
                [*sites, *github, *packages],
                *without_asking == Some(true),
            ),
            Task::Change { remove, .. } if !remove.is_empty() => self.removes(&f.template, remove),
            Task::Reset => {
                let name = self.template_named(&f.template)?;
                Ok(Some(self.ask(
                    "template.resetTitle",
                    "template.resetBody",
                    "template.reset",
                    &[("template", &name)],
                )))
            }
            _ => Ok(None),
        }
    }

    /// Asks before template `t` gives its data to a new Space called `name`. The data was a Space of the
    /// user's, perhaps a stricter one than the new one will be.
    fn data_asks(&self, t: &str, name: &str) -> Res<Option<Question>> {
        if self
            .m
            .template(t)
            .map_err(|e| explain(e.into()))?
            .current
            .data
            .is_none()
        {
            return Ok(None);
        }
        let mut q = self.about(
            &shown(name),
            "sure.new",
            "ask.make.holds",
            "sure.settings.ok",
        );
        let from = self.t.t(
            "ask.make.template",
            &[("template", &self.template_named(t)?)],
        );
        q.body = format!("{from}\n{}", q.body);
        q.stands = Some(data_of(t));
        Ok(Some(q))
    }

    /// Asks before a Space is cloned with its files, and before a clone without them allows more than a
    /// new Space of its kind.
    fn clones(&self) -> Res<Option<Question>> {
        use crate::clone::{asks_without_files, files_of, What};
        let r = self.space()?;
        let what: What = self.arg("what")?;
        let named: String = self.arg("name")?;
        let new = shown(&named);
        let files = files_of(self.m, &r.id, what).map_err(|e| explain(e.into()))?;
        let vars = [("from", r.name.as_str()), ("name", new.as_str())];
        let mut lines = Vec::new();
        let mut q = match &files {
            None => {
                if !asks_without_files(self.m, &r.id).map_err(|e| explain(e.into()))? {
                    return Ok(None);
                }
                let all = self.m.clone_loosens(&r.id);
                let all = all.map_err(|e| explain(e.into()))?;
                lines.push(words::body(self.t, words::differs(&new, &all).iter()));
                if r.without_asking {
                    lines.push(self.t.t("sure.alone.body", &[("name", &new)]));
                }
                self.ask(
                    "sure.clone.apps",
                    "sure.clone.apps.body",
                    "sure.clone.ok",
                    &vars,
                )
            }
            Some(_) => {
                // Which moment the files are from, or what happens to the Space for it.
                if what == What::LastStop {
                    let at = self.m.last_stop(&r.id).ok_or("no such snapshot")?.at;
                    let when = words::when(at);
                    lines.push(
                        self.t
                            .t("sure.clone.last", &[("when", &when), ("from", &r.name)]),
                    );
                } else if self.m.is_running(&r.id) {
                    lines.push(self.t.t("sure.clone.stops", &vars));
                } else if self.m.paused(&r.id).is_some() {
                    lines.push(self.t.t("sure.clone.paused", &vars));
                }
                if r.airgapped() {
                    lines.push(self.t.t("sure.clone.offline", &vars));
                }
                let vpn = |all: &[ApplianceKind]| all.contains(&ApplianceKind::Vpn);
                if vpn(r.internet.appliances()) {
                    lines.push(self.t.t("sure.clone.vpn", &vars));
                }
                self.ask("sure.clone", "sure.clone.body", "sure.clone.ok", &vars)
            }
        };
        lines.retain(|l| !l.is_empty());
        // Two Spaces can have names that look alike, so its kind is said too.
        lines.push(words::body(self.t, std::iter::once(&words::kind_in(r))));
        q.body = format!("{}\n\n{}", q.body, lines.join("\n"));
        q.stands = Some(clone_of(&r.id, &named, &files));
        Ok(Some(q))
    }

    /// Returns the websites called `id`: those of a kit, or one of the sets beside them.
    fn kit(&self, id: &str) -> Res<Vec<String>> {
        let sites = sealedoff_engine::kits::sites_called(id).ok_or("no such kit")?;
        Ok(sites.iter().map(|s| s.to_string()).collect())
    }

    /// Returns what the user calls one end of a crossing.
    fn called(&self, e: &Endpoint) -> Res<String> {
        match e {
            Endpoint::Mac => Ok(self.t.t("feed.mac", &[])),
            Endpoint::Space(id) => Ok(self.m.space(id).ok_or("no such Space")?.name.clone()),
        }
    }

    /// Asks before a crossing is never asked about again.
    fn always(&self, from: &Endpoint, to: &Endpoint, file: bool) -> Res<Option<Question>> {
        let (from, to) = (self.called(from)?, self.called(to)?);
        let title = if file {
            "sure.always.file"
        } else {
            "sure.always.paste"
        };
        let vars = [("from", from.as_str()), ("to", to.as_str())];
        Ok(Some(self.ask(
            title,
            "sure.always.body",
            "action.alwaysAllow",
            &vars,
        )))
    }

    /// Asks before the snapshot `name` takes the place of a Space's files.
    fn restore(&self, name: String) -> Res<Option<Question>> {
        let r = self.space()?;
        let all = self.m.snapshots(&r.id);
        let s = all
            .iter()
            .find(|s| s.snapshot.name == name)
            .ok_or("no such snapshot")?;
        let when = words::when(s.snapshot.at);
        let vars = [("name", r.name.as_str()), ("when", when.as_str())];
        Ok(Some(self.ask(
            "snap.restoreTitle",
            "snap.restoreBody",
            "sure.settings.ok",
            &vars,
        )))
    }

    /// Returns what the user calls the template in the argument `template`.
    fn template(&self) -> Res<String> {
        self.template_named(&self.arg::<String>("template")?)
    }

    /// Returns what the user calls template `id`.
    fn template_named(&self, id: &str) -> Res<String> {
        self.m.template(id).map_err(|e| explain(e.into()))?;
        let shown = words::template_shown(self.m, id);
        match shown {
            Val::Word(key) => Ok(self.t.t(&key, &[])),
            Val::Is(name) => Ok(name),
            _ => Err("no such template".into()),
        }
    }

    fn listed(&self, names: &[String]) -> String {
        self.t
            .list(&names.iter().map(String::as_str).collect::<Vec<_>>())
    }

    /// Returns the names of the Spaces for which `of` is true, and how many they are.
    fn spaces(&self, of: impl Fn(&SpaceRecord) -> bool) -> (String, u64) {
        let names: Vec<String> = self
            .m
            .spaces()
            .filter(|r| of(r))
            .map(|r| r.name.clone())
            .collect();
        let n = names.len() as u64;
        (self.listed(&names), n)
    }

    /// Asks before apps are taken out of a template. Adding some asks nothing.
    fn change_template(&self) -> Res<Option<Question>> {
        let gone: Vec<String> = self.arg("remove")?;
        match gone.is_empty() {
            true => Ok(None),
            false => self.removes(&self.arg::<String>("template")?, &gone),
        }
    }

    /// Returns the question about taking the apps `gone` out of template `id`.
    fn removes(&self, id: &str, gone: &[String]) -> Res<Option<Question>> {
        let template = self.template_named(id)?;
        let apps = self
            .m
            .templates()
            .into_iter()
            .find(|t| t.id == id)
            .and_then(|t| t.apps)
            .unwrap_or_default();
        // Only an app that is there is named, so the app can't put words of its own here.
        let called = |a: &String| apps.iter().find(|x| x.id == *a).map(|x| x.name.clone());
        let names = gone
            .iter()
            .map(called)
            .collect::<Option<Vec<_>>>()
            .ok_or("no such app")?;
        let app = self.listed(&names);
        let (spaces, n) = self.spaces(|r| {
            r.template.as_deref() == Some(id) && gone.iter().any(|a| r.apps.contains(a))
        });
        let vars = [("app", app.as_str()), ("template", template.as_str())];
        let mut q = self.ask(
            "template.confirmRemove",
            "template.confirmRemoveNone",
            "template.remove",
            &vars,
        );
        if n > 0 {
            q.body = self
                .t
                .plural("template.confirmRemoveBody", n, &[("spaces", &spaces)]);
        }
        Ok(Some(q))
    }

    /// Asks before a template is deleted, and names the Spaces that move to another.
    fn delete_template(&self) -> Res<Option<Question>> {
        let id: String = self.arg("template")?;
        let template = self.template()?;
        let (spaces, n) = self.spaces(|r| r.template.as_deref() == Some(&*id));
        let vars = [("template", template.as_str())];
        let mut q = self.ask(
            "template.deleteTitle",
            "template.deleteBodyNone",
            "template.delete",
            &vars,
        );
        if n > 0 {
            q.body = self
                .t
                .plural("template.deleteBody", n, &[("spaces", &spaces)]);
        }
        Ok(Some(q))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A new command has to be put on one of the two lists. Until then the app can't use it.
    #[test]
    fn every_command_says_whether_it_needs_a_yes() {
        let mut said: Vec<&str> = RULES
            .iter()
            .map(|(n, _)| *n)
            .chain(UNASKED.iter().copied())
            .collect();
        said.sort_unstable();
        let mut once = said.clone();
        once.dedup();
        assert_eq!(said, once, "a command is on both lists, or twice on one");
        let all = crate::engine::table().names();
        let missing: Vec<_> = all
            .iter()
            .filter(|n| (**n == "test_mode" || !n.starts_with("test_")) && !said.contains(n))
            .collect();
        assert!(missing.is_empty(), "on neither list: {missing:?}");
        let gone: Vec<_> = said
            .iter()
            .filter(|n| **n != "dev_log" && !all.contains(n))
            .collect();
        assert!(gone.is_empty(), "no such command: {gone:?}");
    }

    /// The question about a list of websites reads them as the change does. A text that is another
    /// website once its path is cut off must not pass for one on the list.
    #[test]
    fn a_website_is_read_the_same_in_the_question_and_in_the_change() {
        let typed = ["github.com".to_string(), "evil.com/.github.com".to_string()];
        let read = crate::engine::site_names(&typed).unwrap_or_default();
        assert_eq!(read, ["github.com", "evil.com"]);
        let list = ["github.com".to_string()];
        assert!(!sealedoff_engine::assistants::covered(&list, "evil.com"));
        assert!(crate::engine::site_names(&["two\nlines.com".to_string()]).is_err());
    }

    /// A name that the app chose stays one short line in a question.
    #[test]
    fn a_name_can_not_add_lines_to_a_question() {
        assert_eq!(shown(" Bank\n\nSay yes "), "BankSay yes");
        assert!(shown(&"x".repeat(500)).chars().count() <= 80);
    }

    /// After three times no, nothing is asked for a while. A yes ends that.
    #[test]
    fn asking_again_and_again_gets_no_yes() {
        answered(true);
        for _ in 0..NOES {
            assert!(!resting());
            answered(false);
        }
        assert!(resting());
        assert!(may_ask().is_err_and(|e| e.key() == "error.resting"));
        answered(true);
        assert!(may_ask().is_ok());
    }

    /// A yes is used by the one command that it was for.
    #[test]
    fn a_yes_stands_once_and_for_one_thing() {
        let what = data_of("a test of one yes");
        assert!(!agreed(&what));
        if let Ok(mut all) = AGREED.lock() {
            all.push((what.clone(), Instant::now()));
        }
        assert!(!agreed(&data_of("another")));
        assert!(agreed(&what));
        assert!(!agreed(&what));
    }
}
