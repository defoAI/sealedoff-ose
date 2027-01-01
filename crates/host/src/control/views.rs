// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Answers an assistant's `show`: what it may look at, and nothing else.
//!
//! What an assistant reads may go to the company that makes it. So every answer is written out here
//! field by field, and a field that is not written here is never sent. The answers never say
//! whether personas or throwaways exist, and leave out a Space's websites if that Space hides where
//! it goes. Templates, jobs and updates that would give away such a Space are left out too.
//!
//! How it works:
//! - [`show`] has an arm for each thing in the table of `crates/control`.
//! - Spaces, templates and jobs are named by ids that are made up for assistants (`told_as`), never
//!   by the engine's own.
//! - Names from outside SealedOff are cut down by [`plain`], so that they can't be read as
//!   instructions.
//!
//! Where it fits:
//! - Called by `serve.rs`. `acts/` uses the same ids and settings in its own answers.
//! - Which Spaces an assistant may see is decided in `crates/engine/src/assistants/`.

use super::{state, with_engine};
use crate::engine::App;
use sealedoff_control::parse::Shown;
use sealedoff_control::{Code, Refusal};
use sealedoff_engine::assistants as told;
use sealedoff_engine::firewall::view::RuleView;
use sealedoff_engine::jobs::{Job, State as JobState, Task};
use sealedoff_engine::{SpaceManager, SpaceRecord};
use serde_json::{json, Value};

/// Sent with every list of Spaces, whether something was left out or not.
const SPACES_HELD_BACK: &str =
    "Personas and throwaways are never shown to assistants, whether there are any or not.";
/// Sent with a Space whose websites were left out.
const LIST_HELD_BACK: &str = "The websites on this Space's list are not shown to assistants.";
/// Sent with the rules when those for every Space were left out.
const RULES_HELD_BACK: &str = "The rules for every Space are not shown to assistants.";
/// The most apps a search returns. More would help nobody: the assistant should search for a longer
/// part of the name.
const MOST_APPS: usize = 30;

/// Returns text from outside SealedOff, cut down to the characters a name needs and to `most`
/// characters.
pub(super) fn plain(s: &str, most: usize) -> String {
    s.chars()
        .filter(|c| {
            let ours = c.is_alphanumeric() || " .,-+_&'()/".contains(*c);
            // Emoji, and the marks of scripts that need them, but no invisible characters.
            let theirs =
                !c.is_ascii() && !c.is_control() && !sealedoff_spacefile::words::sneaky(*c);
            ours || (theirs && !"“”„‟«»‹›「」『』‘‚‛❝❞".contains(*c))
        })
        .take(most)
        .collect()
}

/// Returns the id an assistant knows a thing of the sort `what` by, or null.
fn id_of(m: &SpaceManager, what: &str, id: &str) -> Value {
    m.told_as(what, id).map_or(Value::Null, Value::String)
}

/// Returns what an assistant calls template `id`: one of SealedOff's own by its id, any other by an
/// id made up for assistants.
pub(super) fn template_id(m: &SpaceManager, id: &str) -> Option<String> {
    match m.template(id).ok()?.stock {
        true => Some(id.into()),
        false => m.told_as("template", id),
    }
}

/// Returns the template an assistant means by `said`, if the assistant may see it.
pub(super) fn meant_template(m: &SpaceManager, said: &str) -> Option<String> {
    m.templates()
        .into_iter()
        .find(|t| m.seen_template(&t.id) && template_id(m, &t.id).as_deref() == Some(said))
        .map(|t| t.id)
}

/// Returns what every answer says of a Space: its id, name, kind and state.
fn space(m: &SpaceManager, r: &SpaceRecord) -> serde_json::Map<String, Value> {
    let mut o = serde_json::Map::new();
    o.insert("space".into(), id_of(m, "space", &r.id));
    o.insert("name".into(), plain(&r.name, 64).into());
    if r.origin.is_some() {
        o.insert("from_a_file".into(), true.into());
    }
    o.insert("kind".into(), crate::spaces::kind_key(r.kind).into());
    let running = m.is_running(&r.id) && !m.is_paused(&r.id);
    o.insert(
        "state".into(),
        match running {
            true => "running",
            false if m.paused(&r.id).is_some() => "paused",
            false => "stopped",
        }
        .into(),
    );
    if m.not_shown_yet(&r.id) {
        o.insert("not_opened_yet".into(), true.into());
    }
    o
}

/// Returns a Space's settings, as an assistant is told them. With `withheld`, its lists of websites
/// are left out.
pub(super) fn settings(r: &SpaceRecord, withheld: bool) -> Value {
    let s = r.settings();
    let mut v = json!({
        "internet": told::network_word(s.network),
        "connection": told::connection_word(&r.internet),
        "copying_out": told::verdict_word(s.paste_out),
        "files": told::verdict_word(s.files),
        "microphone": match sealedoff_engine::microphone::may_listen(r) {
            Some(sealedoff_engine::microphone::Microphone::Ask) => "ask",
            _ => "block",
        },
        "sound": r.protection.sound,
        "security_keys": r.protection.devices.keys,
        "drives": r.protection.devices.drives,
        "unlock": told::unlock_word(match r.own {
            Some(_) => sealedoff_policy::Unlock::OwnPassword,
            None => r.opens.unwrap_or(s.unlock),
        }),
        "keep_running": r.keep_running,
        "erase_each_time": r.disposable,
        "airgapped": r.airgapped(),
    });
    if let (false, Some(o)) = (withheld, v.as_object_mut()) {
        o.insert("websites".into(), json!(r.allowlist));
        o.insert("blocked_websites".into(), json!(r.blocked));
    }
    v
}

/// Returns what an assistant is told of the exact rules `rules`, in the order they are judged.
fn exact(rules: &[RuleView]) -> Vec<Value> {
    let told = |(i, r): (usize, &RuleView)| {
        json!({"rule": r.id.to_string(), "place": i + 1, "on": r.on, "action": r.action,
            "to": r.to, "ports": r.ports, "note": plain(&r.note, 80)})
    };
    rules.iter().enumerate().map(told).collect()
}

/// Returns what an assistant is told of all rules: those for every Space, and those of each Space
/// that it may know of and whose websites are not withheld.
fn firewall(m: &SpaceManager, hide: bool) -> Value {
    let mut not_shown = vec![SPACES_HELD_BACK];
    let every = match hide {
        true => {
            not_shown.push(RULES_HELD_BACK);
            Value::Null
        }
        false => {
            let e = m.firewall_view().every;
            json!({"websites": e.block, "traffic": e.off, "rules": exact(&e.rules), "lost": e.lost})
        }
    };
    let one = |r: &SpaceRecord| {
        if told::list_withheld(r, hide) {
            return json!({"space": id_of(m, "space", &r.id), "not_shown": [LIST_HELD_BACK]});
        }
        let v = m.space_rules_view(r);
        json!({"space": id_of(m, "space", &r.id), "reaches": v.reach, "websites": v.allow,
            "blocked_websites": v.block, "rules": exact(&v.rules), "follows_every_space": v.follow})
    };
    let spaces: Vec<Value> = m.seen_spaces().map(one).collect();
    json!({"every_space": every, "spaces": spaces, "not_shown": not_shown})
}

/// Returns what would become of a connection of Space `r`, and what decides it.
fn tried(m: &SpaceManager, r: &SpaceRecord, w: &Shown, hide: bool) -> Result<Value, Refusal> {
    use sealedoff_engine::firewall::{typed, Place, To};
    let wrong = |f: &str| Refusal::from(Code::WrongValue).field(f);
    let (place, _) = typed::place(w.to.as_deref().unwrap_or_default()).map_err(|_| wrong("to"))?;
    let port = typed::one_port(w.port.as_deref().unwrap_or_default()).map_err(|_| wrong("port"))?;
    let (name, ip) = match &place {
        Place::Name(n) => (Some(n.as_str()), None),
        Place::Net { first, bits: 32 } => (None, Some(*first)),
        _ => return Err(wrong("to")),
    };
    // Each answer would tell a part of what is withheld.
    if told::list_withheld(r, hide) {
        return Ok(json!({"to": place, "port": port, "would_go_out": null, "why": "not-shown"}));
    }
    let to = To { name, ip, port };
    let t = m
        .try_connection(&r.id, to)
        .map_err(|_| Refusal::from(Code::NoSuchThing).field("space"))?;
    let t = m
        .tried_view(&r.id, &t)
        .map_err(|_| Refusal::from(Code::NoSuchThing).field("space"))?;
    Ok(json!({
        "to": place,
        "port": port,
        "would_go_out": t.allowed,
        "is_local": t.local,
        "by": t.by,
        "unless_it_leads_to": t.unless,
        "pihole_comes_after": t.pihole,
    }))
}

/// Returns whether Space `r` can reach the website `name` by its settings and its firewalls, and
/// which of them decides that.
fn reach(m: &SpaceManager, r: &SpaceRecord, name: &str, hide: bool) -> Value {
    use sealedoff_engine::firewall::{By, To};
    let say = |can: Value, why: &str| json!({"website": name, "can_reach": can, "why": why});
    if told::list_withheld(r, hide) {
        return say(Value::Null, "not-shown");
    }
    if r.settings().network == sealedoff_policy::Network::None {
        return say(false.into(), "no-internet");
    }
    let to = To {
        name: Some(name),
        ip: None,
        port: 443,
    };
    let Ok(t) = m.try_connection(&r.id, to) else {
        return say(false.into(), "no-internet");
    };
    let why = match (&t.by, t.allowed) {
        _ if t.local => "local-network",
        (By::Rule(_), _) => "rule",
        (By::Blocked(_), _) => "blocked",
        (By::Allowed(_), _) => "on-its-list",
        (By::EverySite(_) | By::EveryKind(_) | By::EveryRule(_), _) => "blocked-for-every-space",
        (By::Setting, true) => "any-website",
        (By::Setting, false) => "not-on-its-list",
    };
    say(t.allowed.into(), why)
}

/// Returns what an assistant is told of job `j`. `yours` says that its own connection began the
/// job.
fn job(m: &SpaceManager, j: &Job, yours: bool) -> Value {
    json!({
        "job": id_of(m, "job", &j.id.to_string()),
        "does": j.task.kind(),
        "template": template_id(m, &j.template),
        "state": match j.state {
            JobState::Waiting => "waiting",
            JobState::Working => "working",
            JobState::Offline => "waiting-for-the-internet",
            JobState::Disk => "waiting-for-room-on-the-disk",
        },
        "yours": yours,
    })
}

/// Returns the jobs an assistant may see: those running and waiting, and those that failed.
fn jobs(app: &App, id: u64) -> Value {
    let now = app.jobs.snapshot();
    let mine = state(|s| s.conns.get(&id).map(|c| c.jobs.clone()).unwrap_or_default());
    with_engine(app, |m| {
        let going: Vec<Value> = now
            .running
            .iter()
            .chain(&now.waiting)
            .filter(|j| m.job_in_sight(&j.template, &j.spaces))
            .map(|j| job(m, j, mine.contains(&j.id)))
            .collect();
        let failed: Vec<Value> = now
            .failed
            .iter()
            .filter(|f| m.job_in_sight(&f.template, &f.spaces))
            .map(|f| {
                json!({
                    "job": id_of(m, "job", &f.id.to_string()),
                    "does": f.task.kind(),
                    "template": template_id(m, &f.template),
                    "at": f.at,
                    "item": f.task.item().map(|i| plain(i, 100)),
                    "why": if f.stuck { "no-progress" } else { "failed" },
                    "next": "Tell the person: Activity in SealedOff says what went wrong. Or hand the same change in again.",
                })
            })
            .collect();
        json!({"jobs": going, "failed": failed})
    })
}

/// Returns the answer to connection `id`'s request to look at the thing `w`.
pub(super) fn show(app: &App, id: u64, w: &Shown) -> Result<Value, Refusal> {
    let set = app.settings_now();
    let hide = set.hide_details;
    let the = |m: &SpaceManager| -> Result<SpaceRecord, Refusal> {
        m.meant_space(w.space.as_deref().unwrap_or_default())
            .cloned()
            .ok_or_else(|| Refusal::from(Code::NoSuchSpace).field("space"))
    };
    match w.what {
        "spaces" => Ok(with_engine(app, |m| {
            let all: Vec<Value> = m.seen_spaces().map(|r| space(m, r).into()).collect();
            json!({"spaces": all, "not_shown": [SPACES_HELD_BACK]})
        })),
        "space" => with_engine(app, |m| {
            let r = the(m)?;
            let withheld = told::list_withheld(&r, hide);
            let mut o = space(m, &r);
            o.insert("settings".into(), settings(&r, withheld));
            // An app's id comes from its package, so it is cut down like other outside text. A
            // kit's id is SealedOff's own.
            let apps: Vec<String> = r.apps.iter().map(|a| plain(a, 100)).collect();
            o.insert("apps".into(), json!(apps));
            o.insert("kits".into(), json!(r.kits));
            o.insert(
                "template".into(),
                json!(r.template.as_deref().and_then(|t| template_id(m, t))),
            );
            // A Space that never goes online has no list that could be held back.
            if withheld && !r.airgapped() {
                o.insert("not_shown".into(), json!([LIST_HELD_BACK]));
            }
            Ok(o.into())
        }),
        "reach" => with_engine(app, |m| {
            let r = the(m)?;
            let website = w.website.as_deref().unwrap_or_default();
            Ok(reach(m, &r, website, hide))
        }),
        "try" => with_engine(app, |m| tried(m, &the(m)?, w, hide)),
        "firewall" => Ok(with_engine(app, |m| firewall(m, hide))),
        "snapshots" => with_engine(app, |m| {
            let r = the(m)?;
            let all: Vec<Value> = m
                .snapshots(&r.id)
                .into_iter()
                .map(|s| {
                    // A snapshot's name is the time it was taken, written by the engine.
                    json!({"snapshot": s.snapshot.name, "at": s.snapshot.at, "bytes": s.snapshot.bytes, "pinned": s.snapshot.pinned})
                })
                .collect();
            Ok(json!({"space": id_of(m, "space", &r.id), "snapshots": all}))
        }),
        "templates" => Ok(with_engine(app, |m| {
            let all: Vec<Value> = m
                .templates()
                .into_iter()
                .filter(|t| m.seen_template(&t.id))
                .map(|t| {
                    // If no Space the assistant may see uses this template, its apps and updates
                    // stay out: they would give away a hidden Space.
                    let used = m.template_used_in_sight(&t.id);
                    let apps: Option<Vec<Value>> = t.apps.filter(|_| used).map(|l| {
                        l.into_iter()
                            .map(|a| json!({"app": plain(&a.id, 100), "name": plain(&a.name, 40), "package": plain(&a.package, 100)}))
                            .collect()
                    });
                    json!({
                        "template": template_id(m, &t.id),
                        "name": t.name.as_deref().map(|n| plain(n, 64)).unwrap_or_else(|| super::words::english().t(&format!("template.{}", t.id), &[])),
                        "stock": t.stock,
                        "apps": apps,
                        "holds_data": t.has_data,
                        "being_changed": used.then_some(t.building),
                        "updated_at": t.updated_at.filter(|_| used),
                    })
                })
                .collect();
            json!({"templates": all, "not_shown": "a template of the person's own that no Space you may see uses"})
        })),
        "apps" => {
            let find = w.find.as_deref().unwrap_or_default().to_lowercase();
            let all = with_engine(app, |m| m.catalog());
            let hit: Vec<_> = all
                .iter()
                .filter(|e| {
                    [&e.id, &e.name, &e.package]
                        .iter()
                        .any(|s| s.to_lowercase().contains(&find))
                })
                .collect();
            let apps: Vec<Value> = hit
                .iter()
                .take(MOST_APPS)
                .map(|e| json!({"package": plain(&e.package, 100), "app": plain(&e.id, 100), "name": plain(&e.name, 40)}))
                .collect();
            Ok(json!({"apps": apps, "more": hit.len().saturating_sub(MOST_APPS)}))
        }
        "kits" => Ok(with_engine(app, |m| {
            let seen: std::collections::BTreeSet<String> =
                m.seen_spaces().map(|r| r.id.clone()).collect();
            let all: Vec<Value> = m
                .kits()
                .into_iter()
                .map(|k| {
                    let on: Vec<Value> = k
                        .spaces
                        .iter()
                        .filter(|s| seen.contains(*s))
                        .map(|s| id_of(m, "space", s))
                        .collect();
                    json!({"kit": k.id, "packages": k.packages, "websites": k.sites, "needs_internet": k.internet, "spaces": on})
                })
                .collect();
            json!({"kits": all})
        })),
        "updates" => {
            let line = app.jobs.snapshot();
            Ok(with_engine(app, |m| {
                use sealedoff_engine::updates::Standing;
                let v = m.updates_view(&|_| false);
                // These come only from jobs and templates of Spaces the assistant may see, so that
                // nothing gives away a hidden Space.
                let working = line
                    .running
                    .iter()
                    .chain(&line.waiting)
                    .any(|j| j.task == Task::Update && m.job_in_sight(&j.template, &j.spaces));
                let looked = m
                    .templates()
                    .into_iter()
                    .filter(|t| m.template_used_in_sight(&t.id))
                    .filter_map(|t| t.updated_at)
                    .max();
                json!({
                    "by_itself": match v.standing {
                        Standing::On => "on",
                        Standing::Paused(_) => "paused",
                        Standing::Off | Standing::Untrusted => "off",
                    },
                    "looked_at": looked,
                    "now": v.now,
                    "updating": working,
                })
            }))
        }
        "jobs" => Ok(jobs(app, id)),
        "settings" => Ok(json!({
            "touch_id_after_lock": set.touch_id_after_lock,
            "hide_details": set.hide_details,
        })),
        "checks" => Ok(with_engine(app, |m| {
            let c = m.audit().check;
            json!({
                "audit_log": c.state,
                "records": match m.records_whole() {
                    None => "unsealed",
                    Some(true) => "whole",
                    Some(false) => "broken",
                },
            })
        })),
        _ => Err(Code::NothingToShow.into()),
    }
}

// Tests may panic: that is how a test fails.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_from_outside_are_cut_down_to_a_name() {
        assert_eq!(plain("Büro 仕事 👩 (2)", 64), "Büro 仕事 👩 (2)");
        // What could end one of our sentences, begin a new line, or not be seen is left out.
        assert_eq!(plain("a\n\"b\"“c”`d`{e}\u{202E}\u{200B}f", 64), "abcdef");
        assert_eq!(plain("abcdef", 3), "abc");
        assert_eq!(plain("org.example_app-2+x", 100), "org.example_app-2+x");
    }

    #[test]
    fn a_reach_is_told_with_what_decides_it() {
        use sealedoff_engine::Protect;
        use sealedoff_policy::Network;
        let d = tempfile::tempdir().unwrap();
        let mut m = sealedoff_engine::testkit::manager(d.path());
        m.create(sealedoff_engine::kinds::Kind::Work, Some("Work"))
            .unwrap();
        let say = |m: &SpaceManager, name: &str, hide| {
            let v = reach(m, m.space("work").unwrap(), name, hide);
            let why = v["why"].as_str().unwrap().to_string();
            (v["can_reach"].as_bool(), why)
        };
        let is = |can, why: &str| (can, why.to_string());
        let set = |m: &mut SpaceManager, n| {
            m.set_protection("work", Protect::Internet(n)).unwrap();
        };
        m.block_site("work", "ads.example").unwrap();
        m.set_allowlist("work", vec!["acme.example".into()])
            .unwrap();
        set(&mut m, Network::Direct);
        assert_eq!(say(&m, "z.example", false), is(Some(true), "any-website"));
        assert_eq!(say(&m, "x.ads.example", false), is(Some(false), "blocked"));
        // `bads.example` only ends in the same letters as `ads.example`.
        assert_eq!(say(&m, "bads.example", false).0, Some(true));
        set(&mut m, Network::Allowlist);
        assert_eq!(
            say(&m, "a.acme.example", false),
            is(Some(true), "on-its-list")
        );
        assert_eq!(
            say(&m, "other.example", false),
            is(Some(false), "not-on-its-list")
        );
        // Where the list is not shown, the answer must not give away what is on it.
        assert_eq!(say(&m, "acme.example", true), is(None, "not-shown"));
        set(&mut m, Network::None);
        assert_eq!(
            say(&m, "acme.example", false),
            is(Some(false), "no-internet")
        );
    }

    /// The rules are told, unless the Space hides where it goes. Then neither its rules nor what a try
    /// would give away of them is told.
    #[test]
    fn a_space_s_rules_are_withheld_with_its_websites() {
        use sealedoff_engine::appliances::{ApplianceKind, Internet};
        use sealedoff_engine::firewall::{Every, Plan};
        let d = tempfile::tempdir().unwrap();
        let mut m = sealedoff_engine::testkit::manager(d.path());
        m.create(sealedoff_engine::kinds::Kind::Work, Some("Work"))
            .unwrap();
        let every = Every {
            block: vec!["ads.example.net".into()],
            ..Every::default()
        };
        let plan = Plan {
            every: Some(every),
            ..Plan::default()
        };
        m.change_rules(None, plan).unwrap();
        m.block_site("work", "news.example.org").unwrap();
        let v = firewall(&m, false);
        assert_eq!(v["every_space"]["websites"], json!(["ads.example.net"]));
        assert_eq!(
            v["spaces"][0]["blocked_websites"],
            json!(["news.example.org"])
        );
        assert!(!firewall(&m, true).to_string().contains("example"));

        let ask = |m: &SpaceManager, to: &str, port: &str, hide| {
            let w = Shown {
                what: "try",
                space: None,
                website: None,
                find: None,
                to: Some(to.into()),
                port: Some(port.into()),
            };
            tried(m, m.space("work").unwrap(), &w, hide)
        };
        let out = |to| ask(&m, to, "443", false).unwrap()["would_go_out"].clone();
        assert_eq!(
            (out("example.com"), out("ads.example.net")),
            (true.into(), false.into())
        );
        assert!(ask(&m, "example.com", "70000", false).is_err());
        assert!(ask(&m, "203.0.113.0/24", "443", false).is_err());
        let r = m.space("work").unwrap();
        assert_eq!(
            reach(&m, r, "ads.example.net", false)["why"],
            "blocked-for-every-space"
        );
        m.set_internet("work", Internet::Through(vec![ApplianceKind::Tor]))
            .unwrap();
        let v = ask(&m, "news.example.org", "443", false).unwrap();
        assert_eq!(v["why"], "not-shown", "a Space that hides the user");
        assert!(!firewall(&m, false)["spaces"]
            .to_string()
            .contains("example"));
    }
}
