// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Works out what a change that an assistant asks for would do, by comparing it with how things are
//! now.
//!
//! The result is an [`Act`]: the lines the user would read, whether they must say yes, what a no
//! would stand for, and what to run. Nothing is changed here, except the count of names an
//! assistant has tried.
//!
//! How it works:
//! 1. [`prepare`] finds the function for the change by its name in the table of `crates/control`.
//! 2. That function finds the Space, refuses what can't be done, and builds the lines from the
//!    current state.
//! 3. [`prepare`] then applies the rules that hold for every change: which changes always need a
//!    yes, and that a no about one Space an assistant made also stands for the next.
//!
//! Where it fits:
//! - Called by `mod.rs` for a plan or a question, and again by `doing.rs` as the change is made. If
//!   the two results differ, the change is not made.
//! - The lines are made with `../words.rs`. The limits of what an assistant may change are in
//!   `crates/engine/src/assistants/`.

use super::super::firewalls;
use super::super::state;
use super::super::views::{meant_firewall, meant_template, plain, rules_withheld};
use super::super::words::{self, line, Line, Val};
use super::{engine_said, no, Act, Run};
use crate::engine::{self, App};
use crate::util::unix_now;
use sealedoff_control::parse::Asked;
use sealedoff_control::table::Yes;
use sealedoff_control::{Code, Refusal};
use sealedoff_engine::appliances::{ApplianceKind, Internet};
use sealedoff_engine::assistants::{self as told, NewSpace, Wanted, Websites};
use sealedoff_engine::firewalls::{typed, Action, Firewall, Kept, Rule, Traffic, MAX_IN_PATH};
use sealedoff_engine::jobs::Task;
use sealedoff_engine::look::{Color, Symbol};
use sealedoff_engine::microphone::Microphone;
use sealedoff_engine::{SpaceManager, SpaceRecord};
use sealedoff_policy::{Network, Unlock, Verdict};

/// Returns the settings that change `a` asks for, in the engine's own types. A setting the
/// assistant didn't name stays `None`.
fn wanted(a: &Asked) -> Wanted {
    let verdict = |f: &str| match a.text(f) {
        Some("block") => Some(Verdict::Block),
        Some("ask") => Some(Verdict::Ask),
        _ => None,
    };
    let made = a.change.name == "make-space";
    Wanted {
        internet: match a.text("internet") {
            Some("none") => Some(Network::None),
            Some("listed") => Some(Network::Allowlist),
            Some("any") => Some(Network::Direct),
            _ => None,
        },
        websites: a.list("websites").map(<[String]>::to_vec),
        connection: match a.text("connection") {
            Some("normal") => Some(Internet::Normal),
            Some("tor") => Some(Internet::Through(vec![ApplianceKind::Tor])),
            Some("pihole") => Some(Internet::Through(vec![ApplianceKind::PiHole])),
            _ => None,
        },
        copying_out: verdict("copying_out"),
        files: verdict("files"),
        microphone: match a.text("microphone") {
            Some("ask") => Some(Microphone::Ask),
            Some("block") => Some(Microphone::Block),
            _ => None,
        },
        sound: a.yes("sound"),
        security_keys: a.yes("security_keys"),
        drives: a.yes("drives"),
        unlock: match a.text("unlock") {
            Some("touch-id-every-time") => Some(Unlock::TouchIdEveryOpen),
            Some("touch-id-once") => Some(Unlock::WithSealedOff),
            _ => None,
        },
        keep_running: a.yes("keep_running"),
        // The name of a Space that is being made is not a change of name.
        name: a.text("name").filter(|_| !made).map(Into::into),
        color: a.text("color").and_then(Color::parse),
        symbol: a.text("symbol").and_then(Symbol::parse),
    }
}

/// Returns the effect a setting has, as one word. A no is remembered by effect, so a no to one
/// setting also stands for the others with the same effect.
fn effect(field: &str) -> &'static str {
    match field {
        "internet" | "websites" | "connection" => "reach",
        "copying_out" | "files" | "microphone" | "sound" | "security_keys" | "drives" => "leaves",
        "unlock" | "keep_running" => "opens",
        "erase_each_time" => "erases",
        _ => "look",
    }
}

/// Returns what a no to these effects on `space` stands for, such as `work/erases`: each once, in a
/// fixed order.
fn about(space: &str, effects: impl IntoIterator<Item = &'static str>) -> Vec<String> {
    let mut v: Vec<String> = effects
        .into_iter()
        .map(|e| format!("{space}/{e}"))
        .collect();
    v.sort();
    v.dedup();
    v
}

/// Finds an app of template `t` or of the catalogue by its id or its package name, and returns
/// both.
fn app_named(m: &SpaceManager, t: &str, said: &str) -> Option<(String, String)> {
    let here = m
        .template(t)
        .ok()
        .and_then(|_| m.templates().into_iter().find(|x| x.id == t))
        .and_then(|x| x.apps)
        .unwrap_or_default()
        .into_iter()
        .map(|a| (a.id, a.package));
    here.chain(m.catalog().into_iter().map(|e| (e.id, e.package)))
        .find(|(id, package)| id == said || package == said)
}

/// One change an assistant asks for, with what it is compared to. Every change in the table of
/// `crates/control` has a function here that returns what it would do.
struct Case<'a> {
    app: &'a App,
    m: &'a SpaceManager,
    /// The number of the connection that asks.
    conn: u64,
    /// The change, as the assistant wrote it.
    a: &'a Asked,
    /// The app's own settings as the check began.
    settings: engine::Settings,
}

/// Returns what change `a` would do now, or why it can't be done. `conn` is the number of the
/// connection that asks.
pub(super) fn prepare(app: &App, m: &SpaceManager, conn: u64, a: &Asked) -> Result<Act, Refusal> {
    no_ending(a)?;
    let case = Case {
        app,
        m,
        conn,
        a,
        settings: app.settings_now(),
    };
    // The change's name in the table decides which function looks at it.
    let mut out = match a.change.name {
        "make-space" => case.make_space(),
        "set-space" => case.set_space(),
        "delete-space" => case.delete_space(),
        "start-space" => case.start_space(),
        "stop-space" | "restart-space" => case.stop_space(),
        "open-app" => case.open_app(),
        "add-websites" | "remove-websites" | "block-websites" | "unblock-websites" => {
            case.websites()
        }
        "make-firewall" => case.make_firewall(),
        "set-firewall" | "add-rule" | "remove-rule" => case.change_firewall(),
        "delete-firewall" => case.delete_firewall(),
        "add-firewalls" | "remove-firewalls" => case.path(),
        "set-app" => case.set_app(),
        "take-snapshot" => case.take_snapshot(),
        "restore-snapshot" => case.restore_snapshot(),
        "add-apps" | "remove-apps" | "update-template" => case.template_apps(),
        "add-kit" => case.add_kit(),
        "check-updates" => case.check_updates(),
        "set-updates" => case.set_updates(),
        "cancel-job" => case.cancel_job(),
        "set-settings" => case.set_settings(),
        "add-space-file" => case.add_space_file(),
        "save-space-file" => case.save_space_file(),
        _ => Err(no(Code::NoSuchChange)),
    }?;
    // The guide tells assistants which changes always or never need a yes. That holds here whatever
    // the Space is like.
    match a.change.yes {
        Yes::Always => out.needs_yes = true,
        Yes::Never => debug_assert!(!out.needs_yes, "{}", a.change.name),
        Yes::When(_) => {}
    }
    // A no about one Space that an assistant made also stands for the next Space it makes, so that
    // a new Space is no way round it.
    if out
        .space
        .as_deref()
        .and_then(|s| m.space(s))
        .is_some_and(|r| r.by_assistant.is_some())
    {
        let more: Vec<String> = out
            .about
            .iter()
            .filter_map(|x| x.rsplit_once('/'))
            .map(|(_, e)| format!("new/{e}"))
            .collect();
        out.about.extend(more);
    }
    Ok(out)
}

/// Returns the refusal `c`, naming the field `f` it is about.
fn field(c: Code, f: &str) -> Refusal {
    Refusal::from(c).field(f)
}

/// Returns a line with the name of Space `r` filled in.
fn named(key: &'static str, r: &SpaceRecord) -> Line {
    line(key).is("name", &r.name)
}

/// Returns a change with one effect, about Space `r` or, without one, about the app itself.
pub(super) fn act(
    r: Option<&SpaceRecord>,
    needs_yes: bool,
    effect: &'static str,
    note: &'static str,
    lines: Vec<Line>,
    run: Run,
) -> Act {
    let id = r.map(|r| r.id.clone());
    Act {
        about: about(id.as_deref().unwrap_or("app"), [effect]),
        space: id,
        needs_yes,
        lines,
        facts: Vec::new(),
        note,
        run,
    }
}

/// Adds what else a stop does: the Space closes, and one that forgets loses its files.
fn stops(mut x: Act, r: &SpaceRecord) -> Act {
    x.about.extend(about(&r.id, ["closes"]));
    if r.disposable {
        x.lines.push(named("ask.stop.erases", r));
        x.about.extend(about(&r.id, ["erases"]));
    }
    x
}

/// Refuses a Space with a password of its own: only the user can type it.
fn own_password(r: &SpaceRecord) -> Result<(), Refusal> {
    match r.own {
        Some(_) => Err(no(Code::OwnPassword)),
        None => Ok(()),
    }
}

impl Case<'_> {
    /// Finds the Space the change names.
    fn space(&self) -> Result<SpaceRecord, Refusal> {
        self.m
            .meant_space(self.a.text("space").unwrap_or_default())
            .cloned()
            .ok_or_else(|| field(Code::NoSuchSpace, "space"))
    }

    /// Checks that `name` may be used, and names the field in the refusal. `but` is the Space that
    /// has the name already.
    fn name_ok(&self, name: &str, but: Option<&str>) -> Result<(), Refusal> {
        name_ok(self.m, name, but).map_err(|r| r.field("name"))
    }

    /// Refuses a start that would have to wait for something to be made. It is not kept for later,
    /// because a yes is for now.
    fn ready(&self, r: &SpaceRecord) -> Result<(), Refusal> {
        let o = crate::spaces::overview_now(self.app, self.m);
        match o.spaces.iter().find(|s| s.id == r.id) {
            Some(s) if crate::spaces::not_ready(&o, s) => {
                // `NotReady` tells the assistant that waiting will help, so it is only for
                // something that is being made now.
                let made = r
                    .template
                    .as_deref()
                    .is_some_and(|t| self.app.jobs.has_job_for(t));
                Err(no(if made { Code::NotReady } else { Code::NotMade }))
            }
            _ => Ok(()),
        }
    }

    /// Returns what a Space made by an assistant is, for the question that starts it for the first
    /// time. Empty if the user has seen it already.
    fn unseen(&self, r: &SpaceRecord) -> Vec<Line> {
        if !self.m.not_shown_yet(&r.id) {
            return Vec::new();
        }
        let what = words::what_it_is(self.m, &r.id).map(|(_, l)| l);
        std::iter::once(line("ask.made.body"))
            .chain(what.unwrap_or_default())
            .collect()
    }

    /// Returns whether the Space runs and the user can use it. A Space that is paused behind a lock
    /// is up, but not running.
    fn running(&self, r: &SpaceRecord) -> bool {
        self.up(r) && !self.m.is_paused(&r.id)
    }

    /// Returns whether the Space's VM is up, also while it is paused.
    fn up(&self, r: &SpaceRecord) -> bool {
        self.m.is_running(&r.id)
    }

    /// Makes a new Space. The lines name every setting that differs from what its kind starts with.
    fn make_space(&self) -> Result<Act, Refusal> {
        let m = self.m;
        let a = self.a;
        let kind = a
            .text("kind")
            .and_then(crate::spaces::parse_kind)
            .ok_or_else(|| field(Code::WrongValue, "kind"))?;
        let template = match a.text("template") {
            Some(t) => meant_template(m, t).ok_or_else(|| field(Code::NoSuchThing, "template"))?,
            None => SpaceManager::default_template(kind).to_string(),
        };
        let new = NewSpace {
            name: a.text("name").unwrap_or_default().into(),
            kind,
            template,
            airgapped: a.yes("airgapped").unwrap_or(false),
            erase_each_time: a.yes("erase_each_time"),
            wanted: wanted(a),
        };
        self.name_ok(&new.name, None)?;
        let from = m.template(&new.template).map_err(|e| no(engine_said(e)))?;
        let holds = from.current.data.is_some();
        // A Space that keeps its files would get a copy of the data in this template. Only the
        // app's own window offers that.
        if holds && !kind.defaults().disposable {
            return Err(field(Code::NotForThis, "template"));
        }
        if let Some(c) = new.wanted.color {
            let s = new.wanted.symbol.unwrap_or(kind.defaults().symbol);
            if !m.look_is_free(c, s, None) {
                return Err(field(Code::LookTaken, "symbol"));
            }
        }
        let differs = m.making(&new).map_err(|e| no(engine_said(e)))?;
        let needs_yes = m.making_needs_yes(&new).map_err(|e| no(engine_said(e)))?;
        let mut lines = vec![line(if new.airgapped {
            "ask.make.offline"
        } else {
            "ask.make"
        })
        .is("name", &new.name)
        .with(
            "kind",
            Val::Word(format!("kind.{}", crate::spaces::kind_key(kind))),
        )];
        if new.template != SpaceManager::default_template(kind) {
            lines.push(
                line("ask.make.template").with("template", words::template_shown(m, &new.template)),
            );
        }
        if holds {
            lines.push(line("ask.make.holds"));
        }
        lines.extend(words::differs(&new.name, &differs));
        let unseen = m.unseen_by_assistants();
        let mut facts = Vec::new();
        if unseen >= SpaceManager::UNSEEN {
            facts.push(line("ask.make.many").with("n", Val::Count(unseen as u64)));
        }
        let mut effects: Vec<&'static str> = differs
            .iter()
            .filter(|d| d.needs_yes)
            .map(|d| effect(d.field))
            .collect();
        effects.push("makes");
        Ok(Act {
            space: None,
            needs_yes,
            about: about("new", effects),
            lines,
            facts,
            note: "feed.assistant.made",
            run: Run::Make(new),
        })
    }

    /// Changes a Space's own settings.
    fn set_space(&self) -> Result<Act, Refusal> {
        let m = self.m;
        let a = self.a;
        let hide = self.settings.hide_details;
        let r = self.space()?;
        let w = wanted(a);
        if let Some(on) = a.yes("erase_each_time") {
            if w != Wanted::default() {
                return Err(field(Code::Alone, "erase_each_time"));
            }
            if r.disposable == on {
                return Ok(act(
                    Some(&r),
                    false,
                    "erases",
                    "feed.assistant.set",
                    vec![],
                    Run::Nothing,
                ));
            }
            let key = if on { "ask.erase.on" } else { "ask.erase.off" };
            let mut lines = vec![named(key, &r)];
            if on && r.keep_running {
                lines.push(words::ended(told::Ends::KeepRunning, &r.name));
            }
            return Ok(act(
                Some(&r),
                true,
                "erases",
                "feed.assistant.set",
                lines,
                Run::Forgets(on),
            ));
        }
        if let Some(s) = &w.name {
            self.name_ok(s, Some(&r.id))?;
        }
        if w.color.is_some() || w.symbol.is_some() {
            let c = w.color.unwrap_or(r.color);
            let s = w.symbol.or(r.symbol).unwrap_or(r.kind.defaults().symbol);
            if !m.look_is_free(c, s, Some(&r.id)) {
                return Err(field(Code::LookTaken, "symbol"));
            }
        }
        let differs = m
            .would_change(&r.id, &w, hide)
            .map_err(|e| alone_in(a, no(engine_said(e))))?;
        let mut lines = words::differs(&r.name, &differs);
        lines.extend(words::goes(m, &r.id, &differs));
        let empty = differs
            .iter()
            .any(|d| d.field == "internet" && d.to == "listed")
            && match &w.websites {
                Some(l) => l.is_empty(),
                // If the list of websites is hidden from the assistant, the answer must not give
                // away whether the list is empty.
                None => !told::list_withheld(&r, hide) && r.allowlist.is_empty(),
            };
        if empty {
            lines.push(named("ask.sites.none", &r));
        }
        Ok(Act {
            needs_yes: differs.iter().any(|d| d.needs_yes),
            about: about(
                &r.id,
                differs
                    .iter()
                    .filter(|d| d.needs_yes)
                    .map(|d| effect(d.field)),
            ),
            space: Some(r.id),
            lines,
            facts: Vec::new(),
            note: "feed.assistant.set",
            run: match differs.is_empty() {
                true => Run::Nothing,
                false => Run::Set(w, differs),
            },
        })
    }

    /// Deletes a Space, with everything in it.
    fn delete_space(&self) -> Result<Act, Refusal> {
        let m = self.m;
        let r = self.space()?;
        // Only the user may delete the Vault.
        if r.kind == sealedoff_engine::kinds::Kind::Vault {
            return Err(no(Code::NotForThis));
        }
        let mut out = act(
            Some(&r),
            true,
            "erases",
            "feed.assistant.deleted",
            vec![named("ask.delete", &r)],
            Run::Delete,
        );
        let kept = m.snapshots(&r.id);
        out.facts
            .push(line("ask.fact.size").with("size", Val::Size(m.volume_bytes(&r.id))));
        if !kept.is_empty() {
            let n = Val::Count(kept.len() as u64);
            out.facts.push(line("ask.fact.snapshots").with("n", n));
        }
        if let Some(last) = kept.iter().map(|s| s.snapshot.at).max() {
            out.facts
                .push(line("ask.fact.last").is("when", words::when(last)));
        }
        if r.by_assistant.as_ref().is_some_and(|b| b.named) {
            out.facts.push(line("ask.fact.named"));
        }
        Ok(out)
    }

    /// Starts a Space.
    fn start_space(&self) -> Result<Act, Refusal> {
        let r = self.space()?;
        if self.up(&r) {
            return Err(no(Code::NotNow));
        }
        own_password(&r)?;
        self.ready(&r)?;
        let mut out = act(
            Some(&r),
            true,
            "starts",
            "feed.assistant.started",
            vec![named("ask.start", &r)],
            Run::Start,
        );
        out.facts = self.unseen(&r);
        Ok(out)
    }

    /// Stops a Space, or restarts it.
    fn stop_space(&self) -> Result<Act, Refusal> {
        let a = self.a;
        let r = self.space()?;
        if !self.up(&r) {
            return Err(no(Code::NotNow));
        }
        let (key, note, run) = match a.change.name {
            "stop-space" => ("ask.stop", "feed.assistant.stopped", Run::Stop),
            _ => ("ask.restart", "feed.assistant.restarted", Run::Restart),
        };
        Ok(stops(
            act(Some(&r), true, "closes", note, vec![named(key, &r)], run),
            &r,
        ))
    }

    /// Opens an app, and starts its Space first if it isn't running.
    fn open_app(&self) -> Result<Act, Refusal> {
        let a = self.a;
        let r = self.space()?;
        let said = a.text("app").unwrap_or_default();
        if r.is_mac() || !r.apps.iter().any(|x| x == said) {
            return Err(
                field(Code::NoSuchThing, "app").choose(r.apps.iter().map(|a| plain(a, 100)))
            );
        }
        // The Space is paused behind a lock: only the user can open it, in the app's window.
        if self.up(&r) && !self.running(&r) {
            return Err(no(Code::NotNow));
        }
        let up = self.running(&r);
        if !up {
            own_password(&r)?;
            self.ready(&r)?;
        }
        let key = if up { "ask.open" } else { "ask.open.start" };
        let mut out = act(
            Some(&r),
            !up,
            "starts",
            "feed.assistant.opened",
            vec![named(key, &r).is("app", said)],
            Run::Open(said.into()),
        );
        out.facts = self.unseen(&r);
        Ok(out)
    }

    /// Changes which websites a Space may reach, by name.
    fn websites(&self) -> Result<Act, Refusal> {
        let m = self.m;
        let a = self.a;
        let r = self.space()?;
        if r.airgapped() {
            return Err(no(Code::Fixed));
        }
        let names = a.list("websites").unwrap_or_default().to_vec();
        // While the Space's network doesn't follow its list of websites, added names are kept but
        // open nothing yet.
        let in_force = r.settings().network == Network::Allowlist;
        let (key, yes, to) = match a.change.name {
            "add-websites" if !in_force => ("ask.sites.later", true, Websites::Add),
            "add-websites" => ("ask.sites.add", true, Websites::Add),
            "remove-websites" => ("ask.sites.remove", false, Websites::Remove),
            "block-websites" => ("ask.sites.block", false, Websites::Block),
            _ => ("ask.sites.unblock", true, Websites::Unblock),
        };
        if to == Websites::Block && !m.door().blocks(&r.id, &names) {
            return Err(field(Code::TooMuch, "websites"));
        }
        let mut lines = vec![words::sites(key, &r.name, &names)];
        if yes {
            lines.push(
                line("ask.stays")
                    .is("name", &r.name)
                    .with("what", Val::Word("ask.field.connection".into()))
                    .with(
                        "to",
                        Val::Word(format!("ask.value.{}", told::connection_word(&r.internet))),
                    ),
            );
        }
        Ok(act(
            Some(&r),
            yes,
            "reach",
            "feed.assistant.websites",
            lines,
            Run::Sites(names, to),
        ))
    }

    /// Finds the firewall that the change names, and returns its id and what it is now.
    fn firewall(&self) -> Result<(String, Kept), Refusal> {
        let said = self.a.text("firewall").unwrap_or_default();
        meant_firewall(self.m, said)
            .and_then(|id| Some((id.clone(), self.m.firewall(&id).ok()?.clone())))
            .ok_or_else(|| field(Code::NoSuchThing, "firewall"))
    }

    /// Changes `f` as the fields of the change say that are about a firewall as a whole.
    fn as_asked(&self, f: &mut Firewall) -> Result<(), Refusal> {
        let a = self.a;
        if let Some(whole) = a.firewall("rules") {
            let name = f.name.clone();
            *f = serde_json::from_value(whole.clone())
                .map_err(|_| field(Code::WrongValue, "rules"))?;
            // Its name is a field of its own, so that a new one is always said.
            f.name = name;
        }
        if let Some(n) = a.text("name") {
            f.name = n.into();
        }
        if let Some(s) = a.text("start").and_then(Action::parse) {
            f.start = s;
        }
        if let Some(on) = a.list("traffic") {
            if let Some(bad) = on.iter().position(|t| Traffic::parse(t).is_none()) {
                let mut r = field(Code::WrongValue, "traffic")
                    .choose(sealedoff_control::table::TRAFFIC.iter().copied());
                r.item = Some(bad + 1);
                return Err(r);
            }
            for t in Traffic::ALL {
                f.set_traffic(t, on.iter().any(|x| x == t.key()));
            }
        }
        for (name, action) in [("block", Action::Block), ("allow", Action::Allow)] {
            let Some(sites) = a.list(name) else { continue };
            match action {
                Action::Allow => f.allow.clear(),
                Action::Block => f.block.clear(),
            }
            for s in sites {
                let p = typed::site(s).map_err(|_| field(Code::NotAWebsite, name))?;
                f.set_site(p, Some(action));
            }
        }
        Ok(())
    }

    /// Makes a firewall, which no Space goes through yet.
    fn make_firewall(&self) -> Result<Act, Refusal> {
        let name = self.a.text("name").unwrap_or_default();
        let mut f = Firewall::new(name, Action::Block);
        self.as_asked(&mut f)?;
        self.m
            .may_be_firewall(None, &f)
            .map_err(|e| no(engine_said(e)))?;
        let mut lines = vec![line("ask.fw.make").is("name", name)];
        lines.extend(firewalls::differs(name, None, &f));
        let run = Run::MakeFirewall(f);
        Ok(act(
            None,
            false,
            "makes",
            "feed.assistant.firewall",
            lines,
            run,
        ))
    }

    /// Changes a firewall for every Space that goes through it.
    fn change_firewall(&self) -> Result<Act, Refusal> {
        let (m, a) = (self.m, self.a);
        let (id, kept) = self.firewall()?;
        let mut new = kept.firewall.clone();
        match a.change.name {
            "add-rule" => {
                let to = a.text("to").unwrap_or_default();
                let (place, ports) =
                    typed::rule(to, a.text("ports").unwrap_or_default()).map_err(|e| match e {
                        typed::Wrong::Ports(_) => field(Code::WrongValue, "ports"),
                        _ => field(Code::WrongValue, "to"),
                    })?;
                let at = match a.text("place").map(str::parse::<usize>) {
                    None => 1,
                    Some(Ok(n)) if n > 0 => n,
                    _ => return Err(field(Code::WrongValue, "place")),
                };
                let action = a.text("action").and_then(Action::parse);
                let rule = Rule {
                    id: 0,
                    action: action.ok_or_else(|| field(Code::WrongValue, "action"))?,
                    to: place,
                    ports,
                    note: a.text("note").unwrap_or_default().into(),
                    on: true,
                };
                new.rules.insert((at - 1).min(new.rules.len()), rule);
            }
            "remove-rule" => {
                let said = a.text("rule").and_then(|r| r.parse::<u32>().ok());
                let at = new.rules.iter().position(|r| Some(r.id) == said);
                let at = at.ok_or_else(|| field(Code::NoSuchThing, "rule"))?;
                new.rules.remove(at);
            }
            _ => self.as_asked(&mut new)?,
        }
        m.may_be_firewall(Some(&id), &new)
            .map_err(|e| no(engine_said(e)))?;
        // What an assistant may not see of the rules, it must not learn from whether a yes is needed.
        let hidden = rules_withheld(m, &id, self.settings.hide_details);
        let same = new == kept.firewall;
        let needs_yes = hidden || firewalls::needs_yes(m, &id, &new);
        let name = &kept.firewall.name;
        let lines = match hidden {
            // The difference would tell what the rules are now.
            true => vec![line("ask.fw.changes").is("name", name)],
            false => firewalls::differs(name, Some(&kept.firewall), &new),
        };
        let mut out = act(
            None,
            needs_yes,
            "reach",
            "feed.assistant.firewall",
            lines,
            match same {
                true => Run::Nothing,
                false => Run::ChangeFirewall(id.clone(), kept.version, new.clone()),
            },
        );
        if hidden {
            out.facts = firewalls::differs(name, Some(&kept.firewall), &new);
        }
        out.facts.extend(firewalls::users(m, &id));
        out.about = about(&format!("firewall:{id}"), ["reach"]);
        Ok(out)
    }

    /// Deletes a firewall, and takes it out of every Space's path.
    fn delete_firewall(&self) -> Result<Act, Refusal> {
        let (id, kept) = self.firewall()?;
        let mut out = act(
            None,
            true,
            "erases",
            "feed.assistant.firewall",
            vec![line("ask.fw.delete").is("name", &kept.firewall.name)],
            Run::DeleteFirewall(id.clone()),
        );
        out.facts.extend(firewalls::users(self.m, &id));
        out.about = about(&format!("firewall:{id}"), ["erases"]);
        Ok(out)
    }

    /// Puts a Space behind more firewalls, or takes some out of its path.
    fn path(&self) -> Result<Act, Refusal> {
        let m = self.m;
        let r = self.space()?;
        if r.airgapped() {
            return Err(no(Code::Fixed));
        }
        if r.is_mac() {
            return Err(no(Code::NotForThis));
        }
        let mut meant = Vec::new();
        for (i, said) in self
            .a
            .list("firewalls")
            .unwrap_or_default()
            .iter()
            .enumerate()
        {
            meant.push(meant_firewall(m, said).ok_or_else(|| {
                let mut r = field(Code::NoSuchThing, "firewalls");
                r.item = Some(i + 1);
                r
            })?);
        }
        let adds = self.a.change.name == "add-firewalls";
        let mut path = r.firewalls.clone();
        path.retain(|f| adds || !meant.contains(f));
        if adds {
            path.extend(meant.iter().filter(|f| !r.firewalls.contains(f)).cloned());
        }
        if path.len() > MAX_IN_PATH {
            return Err(field(Code::TooMuch, "firewalls"));
        }
        let key = match adds {
            true => "ask.fw.joins",
            false => "ask.fw.leaves",
        };
        let lines = vec![named(key, &r).with("firewalls", firewalls::names(m, &meant))];
        let same = path == r.firewalls;
        Ok(act(
            Some(&r),
            !same && (!adds || self.up(&r)),
            "reach",
            "feed.assistant.firewall",
            lines,
            match same {
                true => Run::Nothing,
                false => Run::Path(path),
            },
        ))
    }

    /// Turns an app that the Space's template has on or off in this one Space.
    fn set_app(&self) -> Result<Act, Refusal> {
        let m = self.m;
        let a = self.a;
        let r = self.space()?;
        let said = a.text("app").unwrap_or_default().to_string();
        let on = a.yes("on").unwrap_or(false);
        let has = r.apps.contains(&said);
        let there = has || r.template.as_deref().is_some_and(|t| m.installed(t, &said));
        if r.is_mac() || !there {
            return Err(field(Code::NoSuchThing, "app"));
        }
        let key = if on { "ask.app.on" } else { "ask.app.off" };
        let same = has == on;
        Ok(act(
            Some(&r),
            on && !same,
            "installs",
            "feed.assistant.apps",
            vec![named(key, &r).is("app", &said)],
            if same {
                Run::Nothing
            } else {
                Run::TurnApp(said, on)
            },
        ))
    }

    /// Keeps a Space's files as they are now, as a snapshot.
    fn take_snapshot(&self) -> Result<Act, Refusal> {
        let r = self.space()?;
        if r.disposable || r.is_mac() {
            return Err(no(Code::NotForThis));
        }
        let key = if self.up(&r) {
            "ask.snapshot.stop"
        } else {
            "ask.snapshot"
        };
        let out = act(
            Some(&r),
            true,
            "keeps",
            "feed.assistant.snapshot",
            vec![named(key, &r)],
            Run::Snapshot,
        );
        Ok(if self.up(&r) { stops(out, &r) } else { out })
    }

    /// Puts a Space's files back as they were in a snapshot.
    fn restore_snapshot(&self) -> Result<Act, Refusal> {
        let m = self.m;
        let a = self.a;
        let r = self.space()?;
        let said = a.text("snapshot").unwrap_or_default();
        let all = m.snapshots(&r.id);
        let s = all
            .iter()
            .find(|s| s.snapshot.name == said)
            .ok_or_else(|| field(Code::NoSuchThing, "snapshot"))?;
        let key = if self.up(&r) {
            "ask.restore.stop"
        } else {
            "ask.restore"
        };
        let out = act(
            Some(&r),
            true,
            "erases",
            "feed.assistant.restored",
            vec![named(key, &r).is("when", words::when(s.snapshot.at))],
            Run::Restore(s.snapshot.name.clone()),
        );
        Ok(if self.up(&r) { stops(out, &r) } else { out })
    }

    /// Changes the apps in a template for every Space that uses it, or updates the template.
    fn template_apps(&self) -> Result<Act, Refusal> {
        let m = self.m;
        let a = self.a;
        let t = meant_template(m, a.text("template").unwrap_or_default())
            .ok_or_else(|| field(Code::NoSuchThing, "template"))?;
        m.template(&t).map_err(|e| no(engine_said(e)))?;
        let shown = words::template_shown(m, &t);
        if a.change.name == "update-template" {
            let mut out = act(
                None,
                true,
                "installs",
                "feed.assistant.apps",
                vec![line("ask.template.update").with("template", shown)],
                Run::Build(t.clone(), Task::Update),
            );
            // Updating one template has the same effects as looking for updates.
            out.about = about(&format!("template:{t}"), ["installs"]);
            out.about.extend(about("app", ["updates"]));
            return Ok(out);
        }
        let mut apps = Vec::new();
        for said in a.list("apps").unwrap_or_default() {
            apps.push(app_named(m, &t, said).ok_or_else(|| field(Code::NoSuchThing, "apps"))?);
        }
        let packages: Vec<String> = apps.iter().map(|(_, p)| p.clone()).collect();
        let ids: Vec<String> = apps.into_iter().map(|(i, _)| i).collect();
        let into = match a.text("space") {
            None => None,
            Some(_) => {
                let r = self.space()?;
                if r.template.as_deref() != Some(t.as_str()) {
                    return Err(field(Code::NotForThis, "space"));
                }
                Some(r)
            }
        };
        let add = a.change.name == "add-apps";
        let mut lines = vec![line(if add {
            "ask.apps.add"
        } else {
            "ask.apps.remove"
        })
        .with("apps", Val::List(packages))
        .with("template", shown)];
        if let Some(r) = &into {
            lines.push(named("ask.apps.in", r));
        }
        let task = Task::Change {
            add: if add { ids.clone() } else { Vec::new() },
            remove: if add { Vec::new() } else { ids },
            enable_in: into.as_ref().map(|r| r.id.clone()),
        };
        let mut out = act(
            into.as_ref(),
            true,
            "installs",
            "feed.assistant.apps",
            lines,
            Run::Build(t.clone(), task),
        );
        out.about = about(&format!("template:{t}"), ["installs"]);
        Ok(out)
    }

    /// Puts a kit into a Space.
    fn add_kit(&self) -> Result<Act, Refusal> {
        let m = self.m;
        let a = self.a;
        let r = self.space()?;
        let kit = a.text("kit").unwrap_or_default().to_string();
        match m.kit_refusal(&r.id, &kit) {
            Err(_) => {
                let all: Vec<&str> = m.kits().into_iter().map(|k| k.id).collect();
                let mut r = field(Code::NoSuchThing, "kit");
                r.meant =
                    sealedoff_control::parse::nearest(&kit, all.iter().copied()).map(Into::into);
                return Err(r.choose(all));
            }
            Ok(Some(_)) => return Err(field(Code::NotForThis, "kit")),
            Ok(None) => {}
        }
        let mut lines =
            vec![named("ask.kit", &r).with("kit", Val::Word(format!("kits.{kit}.name")))];
        // The question also says what goes beyond this one Space: the sites a kit downloads from,
        // or, for a kit from the usual packages, the template it is added to, which other Spaces
        // may share.
        lines.push(match (m.kit_from(&kit), &r.template) {
            (Some(from), _) => named("ask.kit.own", &r).with(
                "sites",
                Val::List(from.into_iter().map(Into::into).collect()),
            ),
            (None, t) => line("ask.kit.shared").with(
                "template",
                words::template_shown(m, t.as_deref().unwrap_or_default()),
            ),
        });
        // Docker lets the Space's programs do more than an app does.
        if kit == "docker" {
            lines.push(named("ask.kit.docker", &r));
        }
        let mut out = act(
            Some(&r),
            true,
            "installs",
            "feed.assistant.apps",
            lines,
            Run::Kit(kit),
        );
        if let Some(t) = &r.template {
            out.about
                .extend(about(&format!("template:{t}"), ["installs"]));
        }
        Ok(out)
    }

    /// Looks for updates to every template now.
    fn check_updates(&self) -> Result<Act, Refusal> {
        Ok(act(
            None,
            true,
            "updates",
            "feed.assistant.updates",
            vec![line("ask.updates.check")],
            Run::CheckUpdates,
        ))
    }

    /// Turns updates on or off.
    fn set_updates(&self) -> Result<Act, Refusal> {
        let m = self.m;
        let a = self.a;
        let on = a.yes("on").unwrap_or(false);
        let key = if on {
            "ask.updates.on"
        } else {
            "ask.updates.off"
        };
        let mut lines = vec![line(key)];
        let paused = matches!(
            m.updates_standing(),
            sealedoff_engine::updates::Standing::Paused(_)
        );
        if on && paused {
            lines.push(line("ask.updates.resumes"));
        }
        Ok(act(
            None,
            true,
            "updates",
            "feed.assistant.updates",
            lines,
            Run::KeepUpdated(on),
        ))
    }

    /// Cancels a job that this same connection began.
    fn cancel_job(&self) -> Result<Act, Refusal> {
        let m = self.m;
        let a = self.a;
        let said = a.text("job").unwrap_or_default();
        let mine = state(|s| s.conns.get(&self.conn).map(|c| c.jobs.clone())).unwrap_or_default();
        let n = mine
            .into_iter()
            .find(|n| m.told_as("job", &n.to_string()).as_deref() == Some(said))
            .filter(|n| self.app.jobs.get(*n).is_some())
            .ok_or_else(|| field(Code::NoSuchThing, "job"))?;
        Ok(act(
            None,
            false,
            "installs",
            "feed.assistant.apps",
            vec![line("ask.job.cancel").is("n", said)],
            Run::Cancel(n),
        ))
    }

    /// Changes those of SealedOff's own settings that an assistant may change.
    fn set_settings(&self) -> Result<Act, Refusal> {
        let a = self.a;
        let (touch, details) = (a.yes("touch_id_after_lock"), a.yes("hide_details"));
        let mut lines = Vec::new();
        let mut off = false;
        for (want, is, on_key, off_key) in [
            (
                touch,
                self.settings.touch_id_after_lock,
                "ask.touch.on",
                "ask.touch.off",
            ),
            (
                details,
                self.settings.hide_details,
                "ask.hide.on",
                "ask.hide.off",
            ),
        ] {
            if let Some(on) = want.filter(|w| *w != is) {
                off |= !on;
                lines.push(line(if on { on_key } else { off_key }));
            }
        }
        Ok(act(
            None,
            off,
            "settings",
            "feed.assistant.settings",
            lines,
            Run::Settings(touch, details),
        ))
    }

    /// Adds a Space from the file that comes with the request.
    fn add_space_file(&self) -> Result<Act, Refusal> {
        let a = self.a;
        if let Some(n) = a.text("name") {
            self.name_ok(n, None)?;
        }
        let mut out = act(
            None,
            true,
            "file",
            "feed.assistant.file",
            vec![line("ask.file.add")],
            Run::AddFile,
        );
        out.about = about("new", ["file"]);
        Ok(out)
    }

    /// Saves a Space's settings as a Space file.
    fn save_space_file(&self) -> Result<Act, Refusal> {
        let m = self.m;
        let r = self.space()?;
        if m.file_card_of(&r.id).is_err() {
            return Err(no(Code::NotForThis));
        }
        Ok(act(
            Some(&r),
            true,
            "file",
            "feed.assistant.saved",
            vec![named("ask.file.save", &r)],
            Run::SaveFile,
        ))
    }
}

/// Checks that an assistant may use `name` for a Space. `but` is the Space that has the name
/// already.
///
/// A refusal can give away that a hidden Space has that name, so only a limited number of names is
/// answered for in an hour.
fn name_ok(m: &SpaceManager, name: &str, but: Option<&str>) -> Result<(), Refusal> {
    let was = m.door();
    let mut d = was.clone();
    if !d.try_name(name, unix_now()) {
        return Err(no(Code::TooManyNames));
    }
    if d != was {
        if let Err(e) = m.keep_door(&d) {
            eprintln!("SealedOff: a name that was tried was not counted: {e}");
            return Err(no(Code::TooManyNames));
        }
    }
    let throwaway = [sealedoff_desktop_macos::Strings::load(), words::english()]
        .iter()
        .any(|t| told::numbered_like(name, &t.t("name.throwaway", &[("n", "1")])));
    match !throwaway && m.name_for_assistant(name, but) {
        true => Ok(()),
        false => Err(no(Code::NameNotUsable)),
    }
}

/// Returns refusal `r`, naming the field it is about if the change gave only one.
fn alone_in(a: &Asked, r: Refusal) -> Refusal {
    let mut given = a.names().filter(|n| *n != "space");
    match (given.next(), given.next()) {
        (Some(f), None) => r.field(f),
        _ => r,
    }
}

/// Refuses to let through every website under a public ending such as `co.uk`.
fn no_ending(a: &Asked) -> Result<(), Refusal> {
    if matches!(a.change.name, "remove-websites" | "block-websites") {
        return Ok(());
    }
    let all = a.list("websites").unwrap_or_default();
    match all
        .iter()
        .position(|w| sealedoff_spacefile::words::is_ending(w))
    {
        None => Ok(()),
        Some(i) => {
            let mut r = Refusal::from(Code::NotAWebsite).field("websites");
            r.item = Some(i + 1);
            Err(r)
        }
    }
}

// Tests may panic: that is how a test fails.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// Returns a change parsed from JSON, as if an assistant had sent it.
    fn asked(change: Value) -> Asked {
        let all = sealedoff_control::parse::changes(&json!({ "changes": [change] }));
        let all = all.expect("right in its form");
        all.into_iter().next().expect("one")
    }

    #[test]
    fn a_change_that_opens_a_whole_ending_is_refused_and_one_that_closes_it_is_not() {
        let sites = |change: &str| {
            asked(json!({"change": change, "space": "x", "websites": ["acme.example", "co.uk"]}))
        };
        let r = no_ending(&sites("add-websites")).unwrap_err();
        assert!(r.is(Code::NotAWebsite));
        assert_eq!((r.field.as_deref(), r.item), (Some("websites"), Some(2)));
        assert!(no_ending(&sites("remove-websites")).is_ok());
        assert!(no_ending(&sites("block-websites")).is_ok());
    }

    /// A no is remembered by the Space and the effect, whichever setting asked for it.
    #[test]
    fn a_no_is_kept_by_what_it_was_to() {
        for (field, stands_for) in [
            ("internet", "reach"),
            ("websites", "reach"),
            ("connection", "reach"),
            ("copying_out", "leaves"),
            ("files", "leaves"),
            ("microphone", "leaves"),
            ("security_keys", "leaves"),
            ("unlock", "opens"),
            ("erase_each_time", "erases"),
            ("name", "look"),
        ] {
            assert_eq!(effect(field), stands_for, "{field}");
        }
        // Every effect is listed once and in a fixed order, so that two lists that are equal are
        // the same no.
        assert_eq!(
            about("work", ["reach", "leaves", "reach"]),
            ["work/leaves", "work/reach"]
        );
    }

    /// A setting the assistant didn't name is not changed.
    #[test]
    fn what_was_not_asked_for_stays_as_it_is() {
        let w = wanted(&asked(
            json!({"change": "set-space", "space": "x", "internet": "listed", "files": "block"}),
        ));
        assert_eq!(w.internet, Some(Network::Allowlist));
        assert_eq!(w.files, Some(Verdict::Block));
        assert_eq!(
            w,
            Wanted {
                internet: Some(Network::Allowlist),
                files: Some(Verdict::Block),
                ..Default::default()
            }
        );
    }
}
