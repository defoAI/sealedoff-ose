// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Shows and changes the firewall's rules, tries connections and captures traffic.
//!
//! Everything that the app's screens can do with the firewall is a command here, so it can be tested
//! and scripted without a screen. A rule is named by its id, which stays the same when it moves.
//!
//! How it works:
//! - A change is for one Space, or with `--every` for every Space.
//! - `--json` prints the same values that the app and an assistant get.
//! - `--if-stamp S` refuses a change if the rules are not as `firewall --json` showed them any more.
//! - `--check` changes nothing and prints which Spaces could reach more. It ends with 1 if there are
//!   any.
//! - A try ends with 0 when the connection would go out, with 1 when it would be stopped, and with 2
//!   when it can't be read.
//!
//! Where it fits:
//! - `main.rs` calls [`firewall`], [`try_space`], [`capture`] and [`verify`].
//! - The engine's side is in `crates/engine/src/firewall` and `crates/engine/src/capture`.

use crate::file::Ended;
use crate::guest::{session, try_probe};
use crate::network::follow_checks;
use crate::{Args, Done, Error};
use sealedoff_engine::appliances::NetState;
use sealedoff_engine::capture::{Line, Outcome, What};
use sealedoff_engine::firewall::view::{ByView, RuleView, TriedView};
use sealedoff_engine::firewall::{
    typed, Action, Every, Own, Place, Plan, Ports, Rule, To, Traffic,
};
use sealedoff_engine::SpaceManager;
use sealedoff_protocol::Probe;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

/// The words of a command after its options were taken out, and the options.
struct Words<'a> {
    words: Vec<&'a str>,
    json: bool,
    check: bool,
    every: bool,
    if_stamp: Option<String>,
    at: Option<usize>,
    note: Option<String>,
}

impl<'a> Words<'a> {
    /// Takes the options out of `all`, wherever they stand.
    fn of(all: &'a [String]) -> Result<Self, Error> {
        let mut out = Words {
            words: Vec::new(),
            json: false,
            check: false,
            every: false,
            if_stamp: None,
            at: None,
            note: None,
        };
        let mut it = all.iter();
        while let Some(w) = it.next() {
            let mut value = || it.next().ok_or(format!("{w} needs a value"));
            match w.as_str() {
                "--json" => out.json = true,
                "--check" => out.check = true,
                "--every" => out.every = true,
                "--if-stamp" => out.if_stamp = Some(value()?.clone()),
                "--at" => out.at = Some(value()?.parse()?),
                "--note" => out.note = Some(value()?.clone()),
                o if o.starts_with("--") => return Err(format!("no option {o}").into()),
                word => out.words.push(word),
            }
        }
        Ok(out)
    }

    /// Returns the word at `i`, or says what is missing.
    fn need(&self, i: usize, what: &str) -> Result<&'a str, Error> {
        Ok(*self.words.get(i).ok_or(format!("which {what}?"))?)
    }
}

/// Returns what the last word says about on and off.
fn on_off(w: &str) -> Result<bool, Error> {
    match w {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err(format!("on or off, not {w}").into()),
    }
}

fn action(w: &str) -> Result<Action, Error> {
    Action::parse(w).ok_or(format!("allow or block, not {w}").into())
}

/// Prints `v` as JSON.
fn json(v: &impl serde::Serialize) -> Done {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}

/// Ends with 1, without a word.
fn no() -> Done {
    Err(Box::new(Ended {
        code: 1,
        says: String::new(),
    }))
}

/// Makes the change `plan`, or with `--check` only says for which Spaces it opens something.
fn change(m: &mut SpaceManager, w: &Words<'_>, mut plan: Plan) -> Done {
    m.check_plan(&mut plan)?;
    let opens = m.would_open(&plan);
    for o in &opens {
        println!("opens: {}", o.space);
    }
    if w.check {
        return if opens.is_empty() { Ok(()) } else { no() };
    }
    m.change_rules(w.if_stamp.as_deref(), plan)?;
    println!("stamp {}", m.rules_stamp());
    Ok(())
}

/// Changes Space `id`'s own rules with `f`.
fn change_own(
    m: &mut SpaceManager,
    w: &Words<'_>,
    id: &str,
    f: impl FnOnce(&mut Own) -> Done,
) -> Done {
    let mut own = m.own_rules(id)?;
    f(&mut own)?;
    let plan = Plan {
        every: None,
        spaces: BTreeMap::from([(id.to_string(), own)]),
    };
    change(m, w, plan)
}

/// Changes the rules for every Space with `f`.
fn change_every(m: &mut SpaceManager, w: &Words<'_>, f: impl FnOnce(&mut Every) -> Done) -> Done {
    let mut every = m.every().every.clone();
    f(&mut every)?;
    let plan = Plan {
        every: Some(every),
        ..Plan::default()
    };
    change(m, w, plan)
}

/// Prints exact rules in the order they are judged.
fn show_rules(rules: &[RuleView]) {
    for (i, r) in rules.iter().enumerate() {
        let off = if r.on { "" } else { " · off" };
        let note = match r.note.as_str() {
            "" => String::new(),
            n => format!(" · {n}"),
        };
        println!(
            "  {:>3} {:<6} {:<32} {:<14} #{}{off}{note}",
            i + 1,
            r.action,
            r.to,
            r.ports,
            r.id
        );
    }
}

/// Prints all rules, or those of one Space.
fn show(m: &SpaceManager, w: &Words<'_>, only: Option<&str>) -> Done {
    let mut v = m.firewall_view();
    if let Some(id) = only {
        v.spaces.retain(|s| s.id == id);
        if v.spaces.is_empty() {
            return Err(format!("no Space {id}").into());
        }
    }
    if w.json {
        return json(&v);
    }
    let list = |what: &str, l: &[String]| {
        if !l.is_empty() {
            println!("  {what}: {}", l.join(", "));
        }
    };
    if only.is_none() {
        println!("every Space");
        if v.every.lost {
            println!("  what was blocked could not be read: set it again");
        }
        list("blocks", &v.every.block);
        if !v.every.off.is_empty() {
            println!("  blocks traffic: {}", v.every.off.join(", "));
        }
        show_rules(&v.every.rules);
    }
    for s in &v.spaces {
        println!("{} ({}): reaches {}", s.name, s.id, s.reach);
        list("allows", &s.allow);
        list("blocks", &s.block);
        show_rules(&s.rules);
        if !s.follow {
            println!("  leaves out what is blocked for every Space");
        }
        list("although blocked for every Space", &s.exceptions);
        if let Some(state) = s.state {
            println!("  enforced by a {}: {state}", s.enforced);
        }
    }
    println!("stamp {}", v.stamp);
    Ok(())
}

/// Shows or changes the rules: `firewall [what] …`.
pub fn firewall(m: &mut SpaceManager, args: Args) -> Done {
    let w = Words::of(args.rest(1))?;
    let Some(what) = w.words.first().copied() else {
        return show(m, &w, None);
    };
    match what {
        "show" => show(m, &w, w.words.get(1).copied()),
        "rule" => rule(m, &w),
        "allow" | "block" | "forget" => {
            let at = if w.every { 1 } else { 2 };
            let site = typed::site(w.need(at, "website")?)?;
            if w.every {
                return match what {
                    "allow" => Err("every Space can only have blocks".into()),
                    _ => change_every(m, &w, |e| {
                        e.block.retain(|b| *b != site);
                        if what == "block" {
                            e.block.push(site);
                        }
                        Ok(())
                    }),
                };
            }
            change_own(m, &w, w.need(1, "Space")?, |o| {
                o.allow.retain(|a| *a != site);
                o.block.retain(|b| *b != site);
                match what {
                    "allow" => o.allow.push(site),
                    "block" => o.block.push(site),
                    _ => {}
                }
                Ok(())
            })
        }
        "traffic" => {
            let kinds: Vec<Traffic> = w
                .need(1, "kinds of traffic")?
                .split(',')
                .map(|k| Traffic::parse(k).ok_or(format!("no kind of traffic {k}")))
                .collect::<Result<_, _>>()?;
            let on = on_off(w.need(2, "of on and off")?)?;
            change_every(m, &w, |e| {
                for k in kinds {
                    match on {
                        true => e.off.remove(&k),
                        false => e.off.insert(k),
                    };
                }
                Ok(())
            })
        }
        "follow" => {
            let on = on_off(w.need(2, "of on and off")?)?;
            change_own(m, &w, w.need(1, "Space")?, |o| {
                o.follow = on;
                Ok(())
            })
        }
        "wall" => {
            let on = on_off(w.need(2, "of on and off")?)?;
            let applied = m.set_wall(w.need(1, "Space")?, on)?;
            println!("{applied:?}");
            Ok(())
        }
        "export" => {
            let mut plan = Plan {
                every: Some(m.every().every.clone()),
                ..Plan::default()
            };
            let ids: Vec<String> = m.firewall_view().spaces.into_iter().map(|s| s.id).collect();
            for id in ids {
                plan.spaces.insert(id.clone(), m.own_rules(&id)?);
            }
            let text = serde_json::to_string_pretty(&plan)? + "\n";
            match w.words.get(1) {
                Some(file) => std::fs::write(file, text)?,
                None => print!("{text}"),
            }
            Ok(())
        }
        "apply" => {
            let path = Path::new(w.need(1, "file")?);
            let text = std::fs::read_to_string(path)?;
            let plan =
                serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            change(m, &w, plan)
        }
        other => Err(format!("no command firewall {other}: `help` lists them").into()),
    }
}

/// Finds the place of the rule that is called `word`.
fn find(rules: &[Rule], word: &str) -> Result<usize, Error> {
    let id: u32 = word
        .parse()
        .map_err(|_| "a rule is named by its number after #")?;
    let at = rules.iter().position(|r| r.id == id);
    at.ok_or_else(|| typed::Wrong::NoRule(id).to_string().into())
}

/// Works on one exact rule: `firewall rule add|set|move|on|off|delete <space>|--every …`.
fn rule(m: &mut SpaceManager, w: &Words<'_>) -> Done {
    let what = w.need(1, "of add, set, move, on, off and delete")?;
    // The words after the Space, or after the command if it is for every Space.
    let i = if w.every { 2 } else { 3 };
    // Reads a whole rule from the words that begin at `i`.
    let read = |i: usize| -> Result<Rule, Error> {
        let to = w.need(i + 1, "website, address or any")?;
        let (to, ports) = typed::rule(to, w.words.get(i + 2).copied().unwrap_or(""))?;
        Ok(Rule {
            id: 0,
            action: action(w.need(i, "of allow and block")?)?,
            to,
            ports,
            note: w.note.clone().unwrap_or_default(),
            on: true,
        })
    };
    let work = |rules: &mut Vec<Rule>| -> Done {
        match what {
            "add" => {
                // Without a place it goes to the top, as in the app.
                let at = w.at.unwrap_or(1).saturating_sub(1).min(rules.len());
                rules.insert(at, read(i)?);
            }
            "set" => {
                let at = find(rules, w.need(i, "rule")?)?;
                let new = read(i + 1)?;
                rules[at] = Rule {
                    id: rules[at].id,
                    on: rules[at].on,
                    ..new
                };
            }
            "move" => {
                let at = find(rules, w.need(i, "rule")?)?;
                let to: usize = w.need(i + 1, "place")?.parse()?;
                let r = rules.remove(at);
                rules.insert(to.saturating_sub(1).min(rules.len()), r);
            }
            "on" | "off" => {
                let at = find(rules, w.need(i, "rule")?)?;
                rules[at].on = what == "on";
            }
            "delete" => {
                let at = find(rules, w.need(i, "rule")?)?;
                rules.remove(at);
            }
            other => return Err(format!("no command firewall rule {other}").into()),
        }
        Ok(())
    };
    match w.every {
        true => change_every(m, w, |e| work(&mut e.rules)),
        false => change_own(m, w, w.need(2, "Space")?, |o| work(&mut o.rules)),
    }
}

/// Reads where to try a connection to: a name or an address, and a port, which is 443 if none is
/// given.
fn destination(
    to: &str,
    port: Option<&&str>,
) -> Result<(Option<String>, Option<std::net::Ipv4Addr>, u16), Error> {
    let bad = |e: String| Ended { code: 2, says: e };
    let read = || {
        let (place, with) = typed::place(to)?;
        let port = match port {
            Some(p) => typed::one_port(p)?,
            None => with.unwrap_or(443),
        };
        Ok((place, port))
    };
    let (place, port) = read().map_err(|e: typed::Wrong| bad(e.to_string()))?;
    match place {
        Place::Name(n) => Ok((Some(n), None, port)),
        Place::Net { first, bits: 32 } => Ok((None, Some(first), port)),
        _ => Err(bad("try one name or one address".into()).into()),
    }
}

/// Returns what decided, in the words of the commands.
fn by(b: &ByView) -> String {
    let of = |n: &Option<String>| n.clone().unwrap_or_default();
    match (b.rule, b.what) {
        (Some(id), "every-rule") => format!("rule #{id} for every Space"),
        (Some(id), _) => format!("rule #{id}"),
        (_, "blocked") => format!("{}, which it blocks", of(&b.name)),
        (_, "allowed") => format!("{}, which it allows", of(&b.name)),
        (_, "every-site" | "every-kind") => format!("{}, blocked for every Space", of(&b.name)),
        _ => "its internet setting".into(),
    }
}

/// Prints the outcome of a try. Ends with 1 if the connection would be stopped.
fn answer(t: &TriedView, as_json: bool) -> Done {
    if as_json {
        json(t)?;
    } else {
        println!("{}", if t.allowed { "allowed" } else { "blocked" });
        match t.local {
            true => println!("  no Space reaches the local network or this Mac"),
            false => println!("  by {}", by(&t.by)),
        }
        for u in &t.unless {
            println!("  unless it leads to {}: rule #{}", u.to, u.rule);
        }
        if t.allowed && t.pihole {
            println!("  its Pi-hole may stop it all the same");
        }
    }
    if t.allowed {
        Ok(())
    } else {
        no()
    }
}

/// Says what would become of a connection of a Space: `try <space> <to> [port] [--json]`.
pub fn try_space(m: &mut SpaceManager, args: Args) -> Done {
    let w = Words::of(args.rest(1))?;
    let id = w.need(0, "Space")?;
    let (name, ip, port) = destination(w.need(1, "website or address")?, w.words.get(2))?;
    let to = To {
        name: name.as_deref(),
        ip,
        port,
    };
    let t = m.try_connection(id, to)?;
    answer(&m.tried_view(id, &t)?, w.json)
}

/// Returns a line of a capture as text.
fn said(l: &Line) -> String {
    let to = match (&l.name, l.ip) {
        (Some(n), Some(ip)) => format!("{n} ({ip})"),
        (Some(n), None) => n.clone(),
        (None, Some(ip)) => ip.to_string(),
        (None, None) => String::new(),
    };
    let what = match l.what {
        What::Lookup => "lookup",
        What::Connection => "tcp",
        What::Packet => "udp",
    };
    let port = l.port.map_or(String::new(), |p| format!(":{p}"));
    let end = match (l.outcome, &l.by) {
        (Outcome::Waiting, _) => "no answer".into(),
        (Outcome::LetOut, _) => format!("let out ↑{} ↓{}", l.up, l.down),
        (Outcome::NotFound, _) => "not found".into(),
        (Outcome::Stopped, None) => "stopped".into(),
        (Outcome::Stopped, Some(b)) => format!("stopped by {}", by(b)),
    };
    format!("{what:<6} {to}{port} {end}")
}

/// Opens a Space and captures what it sends and gets: `capture <space> [secs] [stopped] [headers]
/// [file.pcapng] [fetch=a.example,b.example]`.
///
/// The Space's agent asks for the websites after `fetch=`, so that there is something to see. With a
/// file, the capture is saved there; with `headers`, without the content of connections.
pub fn capture(m: &mut SpaceManager, args: Args) -> Done {
    let w = Words::of(args.rest(1))?;
    let id = w.need(0, "Space")?.to_string();
    let (mut secs, mut stopped, mut headers, mut file, mut fetch) =
        (30, false, false, None, vec![]);
    for word in &w.words[1..] {
        match *word {
            "stopped" => stopped = true,
            "headers" => headers = true,
            n if n.parse::<u32>().is_ok() => secs = n.parse()?,
            f if f.starts_with("fetch=") => {
                fetch = f["fetch=".len()..].split(',').map(String::from).collect()
            }
            path => file = Some(std::path::PathBuf::from(path)),
        }
    }
    m.start(&id)?;
    let st = follow_checks(m, &id, 300);
    if !matches!(st.state, NetState::On | NetState::Normal) {
        m.lock(&id)?;
        return Err("it has no way out".into());
    }
    m.start_capture(&id, secs, stopped)?;
    let mut agent = session(m, &id)?;
    let until = Instant::now() + Duration::from_secs(secs.into());
    std::thread::spawn(move || {
        for name in fetch {
            let _ = try_probe(&mut agent, Probe::Http { name, secs: 10 });
        }
    });
    while m.captured(&id) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(200));
    }
    let v = m.capture(&id, usize::MAX).ok_or("the capture is gone")?;
    match w.json {
        true => json(&v)?,
        false => {
            v.lines.iter().rev().for_each(|l| println!("{}", said(l)));
            println!("{} lines, {} bytes, {:?}", v.count, v.bytes, v.ended);
        }
    }
    if let Some(path) = file {
        m.save_capture(&id, &path, headers)?;
        println!("saved to {}", path.display());
    }
    Ok(m.lock(&id)?)
}

/// Tests on a real VM that what a try says is what happens: `firewall-verify <space> [wall]`.
///
/// The Space gets rules of its own for the test, and afterwards has those it had. It needs the
/// internet, for `example.com` and `example.org`. After each change of the rules the Space's agent
/// asks for both, and the answer has to be the one that `try` gives. The capture has to say the same,
/// and the time that a change takes is printed. With `wall`, a virtual machine enforces the rules;
/// without it, the process does, and is killed once to see that it comes back.
pub fn verify(m: &mut SpaceManager, args: Args) -> Done {
    let w = Words::of(args.rest(1))?;
    let id = w.need(0, "Space")?.to_string();
    let wall = w.words.get(1) == Some(&"wall");
    let (own, every) = (m.own_rules(&id)?, m.every().every.clone());
    let had_wall = m.space(&id).is_some_and(|r| r.wall);
    m.set_wall(&id, wall)?;
    let done = verify_with(m, &id, wall);
    // Whatever happened, the Space gets its own rules back.
    let _ = m.lock(&id);
    let back = Plan {
        every: Some(every),
        spaces: BTreeMap::from([(id.clone(), own)]),
    };
    let back = m.change_rules(None, back);
    m.set_wall(&id, had_wall)?;
    done?;
    back?;
    println!("firewall-verify: passed");
    Ok(())
}

/// Ends the network process that this program started, as a crash would.
fn kill_its_process() -> Done {
    let me = std::process::id().to_string();
    let killed = std::process::Command::new("/usr/bin/pkill")
        .args(["-9", "-P", &me, "-f", "sealedoff-net"])
        .status()?;
    match killed.success() {
        true => Ok(()),
        false => Err("no network process was running".into()),
    }
}

/// Does the work of [`verify`].
fn verify_with(m: &mut SpaceManager, id: &str, wall: bool) -> Done {
    const A: &str = "example.com";
    const B: &str = "example.org";
    let none = Own {
        allow: Vec::new(),
        block: Vec::new(),
        rules: Vec::new(),
        follow: true,
    };
    let of = |own: Own, block: &[&str]| Plan {
        every: Some(Every {
            block: block.iter().map(|b| b.to_string()).collect(),
            ..Every::default()
        }),
        spaces: BTreeMap::from([(id.to_string(), own)]),
    };
    m.change_rules(None, of(none.clone(), &[B]))?;
    let began = Instant::now();
    m.start(id)?;
    let st = follow_checks(m, id, 300);
    if !matches!(st.state, NetState::On | NetState::Normal) {
        return Err("the checks did not pass".into());
    }
    println!("on after {:.1}s", began.elapsed().as_secs_f64());
    m.start_capture(id, 600, false)?;
    let mut agent = session(m, id)?;
    // How often each website was to go out and to be stopped.
    let count = std::cell::RefCell::new([[0usize; 2]; 2]);
    // Asks for both websites, and compares what happened with what a try says.
    let mut both = |m: &mut SpaceManager, what: &str| -> Done {
        for (i, name) in [A, B].into_iter().enumerate() {
            let to = To {
                name: Some(name),
                ip: None,
                port: 80,
            };
            let says = m.try_connection(id, to)?.allowed;
            count.borrow_mut()[i][usize::from(says)] += 1;
            let probe = Probe::Http {
                name: name.into(),
                secs: 10,
            };
            let (got, detail) = try_probe(&mut agent, probe)?;
            println!(
                "{} {what}: {name} {} ({detail})",
                if got == says { "ok " } else { "BAD" },
                if says { "goes out" } else { "is stopped" },
            );
            if got != says {
                return Err(format!("{what}: {name}: a try says {says}").into());
            }
        }
        Ok(())
    };
    both(m, "one blocked for every Space")?;
    let site = |s: &str| vec![s.to_string()];
    let rule = |to: &str, on| Rule {
        id: 0,
        action: Action::Block,
        to: to.parse().expect("a name"),
        ports: Ports::one(80),
        note: String::new(),
        on,
    };
    // Each change is made while the Space runs.
    let changes = [
        (
            "an exception for it",
            Own {
                allow: site(B),
                ..none.clone()
            },
        ),
        (
            "leaves out those for every Space",
            Own {
                follow: false,
                block: site(A),
                ..none.clone()
            },
        ),
        (
            "port 80 of one blocked",
            Own {
                rules: vec![rule(A, true)],
                ..none.clone()
            },
        ),
        (
            "that rule off",
            Own {
                rules: vec![rule(A, false)],
                ..none.clone()
            },
        ),
    ];
    for (what, own) in changes {
        let asked = Instant::now();
        m.change_rules(None, of(own, &[B]))?;
        both(m, what)?;
        println!("    {} ms for both", asked.elapsed().as_millis());
    }
    if !wall {
        kill_its_process()?;
        let killed = Instant::now();
        // The link starts another one by itself. The first name may be asked for in between.
        std::thread::sleep(Duration::from_secs(2));
        both(m, "after its process was killed")?;
        println!("    {} ms with the wait", killed.elapsed().as_millis());
    }
    // What the capture says about each connection is what happened to it.
    let v = m.capture(id, usize::MAX).ok_or("the capture is gone")?;
    let of = |name: &str, outcome| {
        let about = |l: &&Line| l.name.as_deref() == Some(name) && l.outcome == outcome;
        v.lines.iter().filter(about).count()
    };
    println!(
        "captured: {A} {} let out, {} stopped; {B} {} let out, {} stopped",
        of(A, Outcome::LetOut),
        of(A, Outcome::Stopped),
        of(B, Outcome::LetOut),
        of(B, Outcome::Stopped)
    );
    // One that was stopped may have been asked for more than once.
    let right = [A, B]
        .into_iter()
        .zip(count.take())
        .all(|(name, [no, yes])| {
            of(name, Outcome::LetOut) == yes && of(name, Outcome::Stopped) >= no
        });
    if !right {
        v.lines.iter().rev().for_each(|l| println!("  {}", said(l)));
        return Err("the capture says something else than what happened".into());
    }
    drop(agent);
    rules_after_a_pause(m, id, [A, B])
}

/// Changes the rules while Space `id` is paused. As soon as it is back, the new ones must hold.
fn rules_after_a_pause(m: &mut SpaceManager, id: &str, names: [&str; 2]) -> Done {
    for blocked in names {
        crate::pause::aside(m, id)?;
        let every = Every {
            block: vec![blocked.to_string()],
            ..Every::default()
        };
        let own = Own {
            allow: Vec::new(),
            block: Vec::new(),
            rules: Vec::new(),
            follow: true,
        };
        let plan = Plan {
            every: Some(every),
            spaces: BTreeMap::from([(id.to_string(), own)]),
        };
        m.change_rules(None, plan)?;
        let began = Instant::now();
        crate::pause::back(m, id)?;
        let st = follow_checks(m, id, 300);
        if !matches!(st.state, NetState::On | NetState::Normal) {
            return Err("the checks did not pass after the pause".into());
        }
        let mut agent = session(m, id)?;
        for name in names {
            let probe = Probe::Http {
                name: name.into(),
                secs: 10,
            };
            let (got, detail) = try_probe(&mut agent, probe)?;
            let right = got == (name != blocked);
            println!(
                "{} {blocked} blocked while paused: {name} ({detail})",
                if right { "ok " } else { "BAD" }
            );
            if !right {
                return Err(format!("after a pause: {name}").into());
            }
        }
        println!("    {} ms from the resume", began.elapsed().as_millis());
    }
    Ok(())
}
