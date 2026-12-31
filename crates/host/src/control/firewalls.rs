// Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
// SPDX-License-Identifier: GPL-3.0-only

//! Says in words what a change of a firewall does, and whether the user must agree to it.
//!
//! Whether a change opens anything is worked out from the rules before and after it, for every Space
//! that goes through the firewall. So it does not matter who asks, or in which way: a rule that only
//! moves can open something, and a firewall that is taken out may have stopped nothing.
//!
//! Where it fits:
//! - `sure.rs` asks before a change of the app, and `acts/case.rs` works out one of an assistant,
//!   both with the lines made here.
//! - The comparison itself is `loosens` in `crates/firewall`.

use super::words::{line, Line, Val};
use sealedoff_engine::firewalls::{loosens, Firewall, Line as Judged, List, Place};
use sealedoff_engine::{SpaceManager, SpaceRecord};

/// How many rules one line of a question names. The others are counted.
const NAMED: usize = 12;

/// Returns whether changing firewall `id` to `new` lets out something that was stopped: for a Space
/// that goes through it, whatever its other firewalls do, or by itself while no Space uses it.
pub(crate) fn opens(m: &SpaceManager, id: &str, new: &Firewall) -> bool {
    m.firewall(id)
        .is_ok_and(|k| loosens(&[k.firewall.list()], &[new.list()]))
}

/// Returns whether an assistant's change of firewall `id` to `new` needs the user's yes: it lets out
/// something that was stopped, gives the firewall another name, or can cut off a Space that is
/// running now.
pub(super) fn needs_yes(m: &SpaceManager, id: &str, new: &Firewall) -> bool {
    let Ok(kept) = m.firewall(id) else {
        return true;
    };
    let runs = || m.uses_firewall(id).iter().any(|r| m.is_running(&r.id));
    *new != kept.firewall && (new.name != kept.firewall.name || runs() || opens(m, id, new))
}

/// Returns whether Space `r` could reach more with the firewalls `path` than with those it has.
pub(crate) fn path_opens(m: &SpaceManager, r: &SpaceRecord, path: &[String]) -> bool {
    let lists = |ids: &[String]| -> Vec<List> {
        // One that is gone keeps the Space offline, as if it let nothing out.
        let list = |id: &String| {
            m.firewall(id)
                .map_or(List::nothing(), |k| k.firewall.list())
        };
        ids.iter().map(list).collect()
    };
    loosens(&lists(&r.firewalls), &lists(path))
}

/// Returns one line of a firewall as the user reads it.
fn rule(l: &Judged) -> Line {
    let key = match (l.action.allows(), l.ports.is_any()) {
        (true, true) => "ask.fw.rule.allow",
        (true, false) => "ask.fw.rule.allowOn",
        (false, true) => "ask.fw.rule.block",
        (false, false) => "ask.fw.rule.blockOn",
    };
    let to = match &l.to {
        Place::Any => Val::Word("ask.fw.anywhere".into()),
        p => Val::Is(p.to_string()),
    };
    line(key).with("to", to).is("ports", l.ports.to_string())
}

/// Returns the lines that say what differs between two states of the firewall called `name`. Without
/// `was` it is new.
pub(super) fn differs(name: &str, was: Option<&Firewall>, new: &Firewall) -> Vec<Line> {
    let mut out = Vec::new();
    let about = |key| line(key).is("name", name);
    if let Some(w) = was.filter(|w| w.name != new.name) {
        out.push(
            about("ask.fw.rename")
                .is("to", &new.name)
                .is("name", &w.name),
        );
    }
    if was.is_none_or(|w| w.start != new.start) {
        out.push(about(match new.start.allows() {
            true => "ask.fw.start.allow",
            false => "ask.fw.start.block",
        }));
    }
    let (before, after) = (
        was.map(|w| w.list().lines).unwrap_or_default(),
        new.list().lines,
    );
    let only = |a: &[Judged], b: &[Judged]| -> Vec<Judged> {
        a.iter().filter(|l| !b.contains(l)).cloned().collect()
    };
    let (added, gone) = (only(&after, &before), only(&before, &after));
    for (key, rules) in [("ask.fw.adds", &added), ("ask.fw.drops", &gone)] {
        if rules.is_empty() {
            continue;
        }
        out.push(about(key));
        out.extend(rules.iter().take(NAMED).map(rule));
        let more = rules.len().saturating_sub(NAMED);
        if more > 0 {
            out.push(line("ask.fw.more").with("n", Val::Count(more as u64)));
        }
    }
    if added.is_empty() && gone.is_empty() && before != after {
        out.push(about("ask.fw.order"));
    }
    out
}

/// Returns the line that names the Spaces that go through firewall `id`, all of them, or `None` if
/// there are none.
pub(super) fn users(m: &SpaceManager, id: &str) -> Option<Line> {
    let names: Vec<String> = m
        .uses_firewall(id)
        .into_iter()
        .map(|r| r.name.clone())
        .collect();
    (!names.is_empty()).then(|| line("ask.fw.users").with("spaces", Val::List(names)))
}

/// Returns the names of these firewalls, for a list in a sentence.
pub(super) fn names(m: &SpaceManager, ids: &[String]) -> Val {
    let name = |id: &String| {
        m.firewall(id)
            .map_or(id.clone(), |k| k.firewall.name.clone())
    };
    Val::List(ids.iter().map(name).collect())
}

// Tests may panic: that is how a test fails.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
#[cfg(test)]
mod tests {
    use super::*;
    use sealedoff_engine::firewalls::{Action, Traffic};

    fn said(was: Option<&Firewall>, new: &Firewall) -> Vec<String> {
        let t = super::super::english();
        differs("Home", was, new)
            .iter()
            .map(|l| l.say(&t))
            .collect()
    }

    /// Returns an engine with a Space called Work, and a firewall that lets out one website.
    fn with_one(dir: &std::path::Path) -> (SpaceManager, String) {
        let mut m = sealedoff_engine::testkit::manager(dir);
        m.create(sealedoff_engine::kinds::Kind::Work, Some("Work"))
            .unwrap();
        let mut f = Firewall::new("Home", Action::Block);
        f.set_site("bank.example".parse().unwrap(), Some(Action::Allow));
        let id = m.make_firewall(f).unwrap();
        (m, id)
    }

    /// The hole that must not be there: a firewall that no Space uses yet is opened without a word,
    /// and the user then puts a Space behind it.
    #[test]
    fn opening_a_firewall_needs_a_yes_also_while_no_space_uses_it() {
        let d = tempfile::tempdir().unwrap();
        let (mut m, id) = with_one(d.path());
        let now = m.firewall(&id).unwrap().firewall.clone();
        let changed = |f: fn(&mut Firewall)| {
            let mut n = now.clone();
            f(&mut n);
            n
        };
        let opened = changed(|f| f.set_traffic(Traffic::Web, true));
        let closed = changed(|f| f.set_site("bank.example".parse().unwrap(), None));
        let renamed = changed(|f| f.name = "Bank".into());
        assert!(needs_yes(&m, &id, &opened) && opens(&m, &id, &opened));
        assert!(!needs_yes(&m, &id, &closed) && !needs_yes(&m, &id, &now));
        assert!(needs_yes(&m, &id, &renamed) && !opens(&m, &id, &renamed));
        // Closing one that a running Space goes through can cut it off in the middle of something.
        m.set_firewalls("work", vec![id.clone()]).unwrap();
        assert!(!needs_yes(&m, &id, &closed));
        m.start("work").unwrap();
        assert!(needs_yes(&m, &id, &closed));
        assert!(needs_yes(&m, "gone", &closed));
    }

    #[test]
    fn a_space_reaches_more_only_without_a_firewall_that_stopped_something() {
        let d = tempfile::tempdir().unwrap();
        let (mut m, bank) = with_one(d.path());
        let open = m
            .make_firewall(Firewall::new("Open", Action::Allow))
            .unwrap();
        m.set_firewalls("work", vec![bank.clone(), open.clone()])
            .unwrap();
        let r = m.space("work").unwrap();
        assert!(!path_opens(&m, r, std::slice::from_ref(&bank)));
        assert!(path_opens(&m, r, std::slice::from_ref(&open)));
        assert!(path_opens(&m, r, &[]));
        // One that is gone keeps the Space offline, so taking it out opens something.
        let mut lost = r.clone();
        lost.firewalls = vec!["gone".into()];
        assert!(path_opens(&m, &lost, &[open]));
    }

    #[test]
    fn a_change_is_told_rule_by_rule() {
        let was = Firewall::new("Home", Action::Block);
        let mut new = was.clone();
        new.set_traffic(Traffic::Web, true);
        new.set_site("ads.example.net".parse().unwrap(), Some(Action::Block));
        let lines = said(Some(&was), &new);
        assert_eq!(lines.len(), 3, "{lines:?}");
        assert!(lines[1].contains("ads.example.net") && lines[2].contains("80, 443"));
        assert_eq!(said(Some(&new), &new), [""; 0]);
        new.name = "Travel".into();
        new.start = Action::Allow;
        let lines = said(Some(&was), &new);
        assert!(
            lines[0].contains("Home") && lines[0].contains("Travel"),
            "{lines:?}"
        );
        // Every gap in every line is filled.
        for l in said(None, &new).iter().chain(&lines) {
            assert!(!l.contains(['{', '}']) && !l.contains("ask."), "{l}");
        }
    }

    #[test]
    fn a_long_change_names_some_and_counts_the_rest() {
        let was = Firewall::new("Home", Action::Block);
        let mut new = was.clone();
        for n in 0..30 {
            new.set_site(
                format!("s{n}.example").parse().unwrap(),
                Some(Action::Allow),
            );
        }
        let lines = said(Some(&was), &new);
        assert_eq!(lines.len(), 1 + NAMED + 1);
        assert!(lines.last().unwrap().contains("18"), "{lines:?}");
    }
}
