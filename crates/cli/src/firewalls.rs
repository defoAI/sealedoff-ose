// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Makes firewalls, sets which Spaces go through them, tries connections and captures traffic.
//!
//! Everything that the app's screens can do with a firewall is a command here, so it can be tested
//! and scripted without a screen. A firewall is named by its id and a rule by its own id, which stay
//! the same when a firewall is renamed or a rule moves.
//!
//! How it works:
//! - `--json` prints the same values that the app and an assistant get.
//! - `--if-version N` refuses a change if the firewall is not at that version any more.
//! - A try ends with 0 when the connection would go out, with 1 when it would be stopped, and with 2
//!   when it can't be read.
//!
//! Where it fits:
//! - `main.rs` calls [`firewall`], [`list`], [`try_space`], [`capture`] and [`verify`].
//! - The engine's side is in `crates/engine/src/firewalls` and `crates/engine/src/capture`.

use crate::file::Ended;
use crate::guest::{session, try_probe};
use crate::network::follow_checks;
use crate::{Args, Done, Error};
use sealedoff_engine::appliances::NetState;
use sealedoff_engine::capture::{Line, Outcome, What};
use sealedoff_engine::firewalls::view::{ByView, FirewallView, TriedView};
use sealedoff_engine::firewalls::{typed, Action, Firewall, Place, Rule, To, Traffic};
use sealedoff_engine::SpaceManager;
use sealedoff_protocol::Probe;
use std::path::Path;
use std::time::{Duration, Instant};

/// The words of a command after its options were taken out, and the options.
struct Words<'a> {
    words: Vec<&'a str>,
    json: bool,
    check: bool,
    only_if_unused: bool,
    if_version: Option<u64>,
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
            only_if_unused: false,
            if_version: None,
            at: None,
            note: None,
        };
        let mut it = all.iter();
        while let Some(w) = it.next() {
            let mut value = || it.next().ok_or(format!("{w} needs a value"));
            match w.as_str() {
                "--json" => out.json = true,
                "--check" => out.check = true,
                "--only-if-unused" => out.only_if_unused = true,
                "--if-version" => out.if_version = Some(value()?.parse()?),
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

/// Changes firewall `id` with `f`, and prints the version it has then.
fn change(
    m: &mut SpaceManager,
    id: &str,
    w: &Words<'_>,
    f: impl FnOnce(&mut Firewall) -> Done,
) -> Done {
    let kept = m.firewall(id)?;
    let (seen, mut new) = (w.if_version.or(Some(kept.version)), kept.firewall.clone());
    f(&mut new)?;
    let version = m.change_firewall(id, seen, new)?;
    println!("{id}: version {version}");
    Ok(())
}

/// Finds the place of the rule that is called `word`.
fn find(f: &Firewall, word: &str) -> Result<usize, Error> {
    let id: u32 = word
        .parse()
        .map_err(|_| "a rule is named by its number after #")?;
    let at = f.rules.iter().position(|r| r.id == id);
    at.ok_or_else(|| typed::Wrong::NoRule(id).to_string().into())
}

/// Lists every firewall: `firewalls [--json]`.
pub fn list(m: &mut SpaceManager, args: Args) -> Done {
    let w = Words::of(args.rest(1))?;
    let all = m.firewall_views();
    if w.json {
        return json(&all);
    }
    for f in all {
        let users: Vec<_> = f.used_by.iter().map(|u| u.id.as_str()).collect();
        let users = match users.is_empty() {
            true => "no Space".to_string(),
            false => users.join(", "),
        };
        println!("{:<20} {} · {} · used by {users}", f.id, f.name, f.start);
    }
    Ok(())
}

/// Prints a firewall with its rules in the order they are judged.
fn show(f: &FirewallView) {
    println!("{} ({}) version {}", f.name, f.id, f.version);
    println!("anything that fits no rule: {}", f.start);
    let traffic: Vec<_> = f
        .traffic
        .iter()
        .map(|(k, on)| format!("{k} {}", if *on { "on" } else { "off" }))
        .collect();
    println!("traffic: {}", traffic.join(", "));
    for r in &f.rules {
        let from = match (&r.id, &r.basic) {
            (Some(id), _) => format!("#{id}"),
            (_, Some(b)) => format!("({b})"),
            _ => String::new(),
        };
        let off = if r.on { "" } else { " · off" };
        let hidden = r
            .hidden_by
            .map_or(String::new(), |h| format!(" · does nothing: after #{h}"));
        let note = match r.note.as_str() {
            "" => String::new(),
            n => format!(" · {n}"),
        };
        println!(
            "{:>4} {:<6} {:<32} {:<14} {from}{off}{hidden}{note}",
            r.number, r.action, r.to, r.ports
        );
    }
    for a in &f.arounds {
        println!("mind: #{} goes around {}", a.rule, a.basic);
    }
    let users: Vec<_> = f.used_by.iter().map(|u| u.id.as_str()).collect();
    println!("used by: {}", users.join(", "));
}

/// Works on one firewall: `firewall <what> <id> …`.
pub fn firewall(m: &mut SpaceManager, args: Args) -> Done {
    let w = Words::of(args.rest(1))?;
    let what = w.need(0, "command: show, new, rule, use, …")?;
    if what == "rule" {
        return rule(m, &w);
    }
    if what == "new" {
        let start = w.words.get(2).map_or(Ok(Action::Block), |a| action(a))?;
        let id = m.make_firewall(Firewall::new(w.need(1, "name")?, start))?;
        println!("{id}");
        return Ok(());
    }
    if what == "import" {
        let id = m.make_firewall(read(Path::new(w.need(1, "file")?))?)?;
        println!("{id}");
        return Ok(());
    }
    let id = w.need(1, "firewall")?;
    match what {
        "show" => {
            let v = m.firewall_view(id)?;
            match w.json {
                true => return json(&v),
                false => show(&v),
            }
        }
        "rename" => {
            let name = w.need(2, "name")?.to_string();
            change(m, id, &w, |f| {
                f.name = name;
                Ok(())
            })?;
        }
        "copy" => {
            let mut f = m.firewall(id)?.firewall.clone();
            f.name = w.need(2, "name")?.into();
            println!("{}", m.make_firewall(f)?);
        }
        "delete" => m.delete_firewall(id, w.only_if_unused)?,
        "start" => {
            let to = action(w.need(2, "starting point: allow or block")?)?;
            change(m, id, &w, |f| {
                f.start = to;
                Ok(())
            })?;
        }
        "traffic" => {
            let kinds: Vec<Traffic> = w
                .need(2, "kinds of traffic")?
                .split(',')
                .map(|k| Traffic::parse(k).ok_or(format!("no kind of traffic {k}")))
                .collect::<Result<_, _>>()?;
            let on = on_off(w.need(3, "of on and off")?)?;
            change(m, id, &w, |f| {
                kinds.iter().for_each(|t| f.set_traffic(*t, on));
                Ok(())
            })?;
        }
        "site" => {
            let to = match w.need(2, "of allow, block and forget")? {
                "forget" => None,
                a => Some(action(a)?),
            };
            let place = typed::site(w.need(3, "website or address")?)?;
            change(m, id, &w, |f| {
                f.set_site(place, to);
                Ok(())
            })?;
        }
        "use" | "leave" => {
            m.firewall(id)?;
            let space = w.need(2, "Space")?;
            let now = m.space(space).ok_or(format!("no Space {space}"))?;
            let mut path = now.firewalls.clone();
            path.retain(|f| f != id);
            if what == "use" {
                path.push(id.into());
            }
            let applied = m.set_firewalls(space, path)?;
            println!(
                "{space}: {:?} ({applied:?})",
                m.space(space).map(|r| &r.firewalls)
            );
        }
        "try" => {
            let (name, ip, port) = destination(w.need(2, "website or address")?, w.words.get(3))?;
            let to = To {
                name: name.as_deref(),
                ip,
                port,
            };
            let t = m.tried_view(m.try_firewall(id, to)?);
            return answer(&t, w.json);
        }
        "export" => {
            let text = serde_json::to_string_pretty(&m.firewall(id)?.firewall)? + "\n";
            match w.words.get(2) {
                Some(file) => std::fs::write(file, text)?,
                None => print!("{text}"),
            }
        }
        "apply" => {
            let new = read(Path::new(w.need(2, "file")?))?;
            if w.check {
                return differs(&m.firewall(id)?.firewall, &new);
            }
            change(m, id, &w, |f| {
                *f = new;
                Ok(())
            })?;
        }
        other => return Err(format!("no command firewall {other}: `help` lists them").into()),
    }
    Ok(())
}

/// Reads a firewall that `export` wrote, or that somebody wrote by hand.
fn read(path: &Path) -> Result<Firewall, Error> {
    let text = std::fs::read_to_string(path)?;
    Ok(serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?)
}

/// Prints which lines `apply` would take away and add. Ends with 1 if there are any.
fn differs(now: &Firewall, new: &Firewall) -> Done {
    new.check().map_err(typed::Wrong::from)?;
    let lines = |f: &Firewall| -> Vec<String> {
        let list = f.list();
        let one = |l: &sealedoff_engine::firewalls::Line| {
            format!("{} {} {}", l.action.key(), l.to, l.ports)
        };
        let mut v: Vec<String> = list.lines.iter().map(one).collect();
        v.push(format!("anything else: {}", list.start.key()));
        v
    };
    let (a, b) = (lines(now), lines(new));
    a.iter()
        .filter(|l| !b.contains(l))
        .for_each(|l| println!("- {l}"));
    b.iter()
        .filter(|l| !a.contains(l))
        .for_each(|l| println!("+ {l}"));
    match a == b {
        true => Ok(()),
        false => Err(Box::new(Ended {
            code: 1,
            says: String::new(),
        })),
    }
}

/// Works on one rule: `firewall rule add|set|move|on|off|delete <id> …`.
fn rule(m: &mut SpaceManager, w: &Words<'_>) -> Done {
    let what = w.need(1, "of add, set, move, on, off and delete")?;
    let id = w.need(2, "firewall")?;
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
    match what {
        "add" => {
            let new = read(3)?;
            change(m, id, w, |f| {
                // Without a place it goes to the top, as in the app.
                let at = w.at.unwrap_or(1).saturating_sub(1).min(f.rules.len());
                f.rules.insert(at, new);
                Ok(())
            })?;
            let rules = &m.firewall(id)?.firewall.rules;
            let new = rules.iter().map(|r| r.id).max().unwrap_or_default();
            println!("rule {new}");
            effect(m, id, new)?;
        }
        "set" => {
            let word = w.need(3, "rule")?;
            let new = read(4)?;
            change(m, id, w, |f| {
                let at = find(f, word)?;
                let r = &mut f.rules[at];
                *r = Rule {
                    id: r.id,
                    on: r.on,
                    ..new
                };
                Ok(())
            })?;
            effect(m, id, word.parse()?)?;
        }
        "move" => {
            let to: usize = w.need(4, "place")?.parse()?;
            change(m, id, w, |f| {
                let at = find(f, w.need(3, "rule")?)?;
                let r = f.rules.remove(at);
                f.rules.insert(to.saturating_sub(1).min(f.rules.len()), r);
                Ok(())
            })?;
        }
        "on" | "off" => change(m, id, w, |f| {
            let at = find(f, w.need(3, "rule")?)?;
            f.rules[at].on = what == "on";
            Ok(())
        })?,
        "delete" => change(m, id, w, |f| {
            let at = find(f, w.need(3, "rule")?)?;
            f.rules.remove(at);
            Ok(())
        })?,
        other => return Err(format!("no command firewall rule {other}").into()),
    }
    Ok(())
}

/// Says when rule `rule` does nothing, or goes around something in Basic.
fn effect(m: &SpaceManager, id: &str, rule: u32) -> Done {
    let v = m.firewall_view(id)?;
    if let Some(h) = v
        .rules
        .iter()
        .find(|r| r.id == Some(rule))
        .and_then(|r| r.hidden_by)
    {
        println!("mind: it does nothing, because rule {h} comes before it");
    }
    for a in v.arounds.iter().filter(|a| a.rule == rule) {
        println!("mind: it goes around {}", a.basic);
    }
    Ok(())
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
    match (b.rule, &b.basic) {
        (Some(id), _) => format!("rule #{id}"),
        (_, Some(b)) => b.clone(),
        _ => String::new(),
    }
}

/// Prints the outcome of a try. Ends with 1 if the connection would be stopped.
fn answer(t: &TriedView, as_json: bool) -> Done {
    if as_json {
        json(t)?;
    } else {
        println!("{}", if t.allowed { "allowed" } else { "blocked" });
        if t.local {
            println!("  no Space reaches the local network or this Mac");
        }
        if t.own == Some(false) {
            println!("  the Space's own settings do not allow it");
        }
        for f in &t.firewalls {
            let says = if f.allows { "allows" } else { "blocks" };
            println!("  {} {says}: {}", f.id, by(&f.by));
            for u in &f.unless {
                println!("    unless it leads to {}: {}", u.to, by(&u.by));
            }
        }
    }
    match t.allowed {
        true => Ok(()),
        false => Err(Box::new(Ended {
            code: 1,
            says: String::new(),
        })),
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
    let t = m.tried_view(m.try_connection(id, to)?);
    answer(&t, w.json)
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
        (Outcome::Stopped, Some(b)) => match b.rule {
            Some(r) => format!("stopped by {} rule #{r}", b.firewall),
            None => format!("stopped by {}", b.firewall),
        },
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

/// Tests on a real VM that what a try says is what happens: `firewall-verify <space>`.
///
/// The Space is put behind firewalls of its own for the test, and afterwards has those it had. It
/// needs the internet, for `example.com` and `example.org`. After each change of the rules the
/// Space's agent asks for both, and the answer has to be the one that `try` gives. The capture has
/// to say the same, and the time that a change takes is printed.
pub fn verify(m: &mut SpaceManager, args: Args) -> Done {
    let id = args.space()?.to_string();
    let before = m.space(&id).ok_or("no such Space")?.firewalls.clone();
    let mut mine = Vec::new();
    let done = verify_with(m, &id, &mut mine);
    // Whatever happened, the Space gets its own firewalls back.
    let _ = m.lock(&id);
    let back = m.set_firewalls(&id, before);
    for f in mine {
        let _ = m.delete_firewall(&f, true);
    }
    done?;
    back?;
    println!("firewall-verify: passed");
    Ok(())
}

/// Does the work of [`verify`]. The firewalls it makes go into `mine`.
fn verify_with(m: &mut SpaceManager, id: &str, mine: &mut Vec<String>) -> Done {
    const A: &str = "example.com";
    const B: &str = "example.org";
    let mut first = Firewall::new("Verify one", Action::Block);
    first.set_site(A.parse().expect("a name"), Some(Action::Allow));
    mine.push(m.make_firewall(first)?);
    mine.push(m.make_firewall(Firewall::new("Verify two", Action::Allow))?);
    m.set_firewalls(id, mine.clone())?;
    let began = Instant::now();
    m.start(id)?;
    let st = follow_checks(m, id, 300);
    if st.state != NetState::On {
        return Err("the checks did not pass".into());
    }
    println!("on after {:.1}s", began.elapsed().as_secs_f64());
    m.start_capture(id, 600, false)?;
    let mut agent = session(m, id)?;
    // Asks for both websites, and compares what happened with what a try says.
    let mut both = |m: &mut SpaceManager, what: &str| -> Done {
        for name in [A, B] {
            let to = To {
                name: Some(name),
                ip: None,
                port: 80,
            };
            let says = m.try_connection(id, to)?.allowed;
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
    both(m, "only one website")?;
    // Each change is made while the Space runs.
    type Change = (&'static str, usize, fn(&mut Firewall));
    let changes: [Change; 5] = [
        ("everything but nothing", 0, |f| f.start = Action::Allow),
        ("the second blocks one", 1, |f| {
            f.set_site(B.parse().expect("a name"), Some(Action::Block))
        }),
        ("only port 443 of it", 1, |f| {
            f.rules.push(Rule {
                id: 0,
                action: Action::Block,
                to: A.parse().expect("a name"),
                ports: "80".parse().expect("a port"),
                note: String::new(),
                on: true,
            })
        }),
        ("that rule off", 1, |f| f.rules[0].on = false),
        ("nothing but what is allowed", 1, |f| {
            f.start = Action::Block
        }),
    ];
    for (what, which, change) in changes {
        let mut f = m.firewall(&mine[which])?.firewall.clone();
        change(&mut f);
        let asked = Instant::now();
        m.change_firewall(&mine[which], None, f)?;
        both(m, what)?;
        println!("    {} ms for both", asked.elapsed().as_millis());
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
    let right = of(A, Outcome::LetOut) >= 3
        && of(A, Outcome::Stopped) >= 1
        && of(B, Outcome::LetOut) == 1
        && of(B, Outcome::Stopped) >= 4;
    if !right {
        v.lines.iter().rev().for_each(|l| println!("  {}", said(l)));
        return Err("the capture says something else than what happened".into());
    }
    Ok(())
}
